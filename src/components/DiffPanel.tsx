import { useEffect, useState } from "react";

import { t } from "../i18n";
import { localizeError } from "../lib/errors";
import { diffFile, toIpcError, type FileDiff, type IpcError } from "../lib/ipc";

interface Props {
  repoPath: string;
  /** Repository-relative path */
  file: string;
  /** True when showing HEAD..index, false for index..worktree */
  staged: boolean;
  busy: boolean;
  /** Bumped by the parent after a write, to refetch the same selection */
  reloadToken: number;
  onClose: () => void;
  onStageHunk: (hunkIndex: number) => void;
  onUnstageHunk: (hunkIndex: number) => void;
  /** Opens the blame view for this file; omitted when blame does not apply. */
  onBlame?: () => void;
}

/**
 * Unified diff viewer.
 *
 * Deliberately dependency-free: rows are plain elements with line numbers and
 * an add/remove marker. Syntax highlighting is a later concern — staging a hunk
 * correctly matters far more than colouring keywords, and a hand-rolled view
 * keeps the bundle free of an editor runtime.
 *
 * The parent remounts this component whenever the selection changes, so no
 * state has to be reset for a different file here.
 */
export default function DiffPanel({
  repoPath,
  file,
  staged,
  busy,
  reloadToken,
  onClose,
  onStageHunk,
  onUnstageHunk,
  onBlame,
}: Props) {
  const [diff, setDiff] = useState<FileDiff | null>(null);
  const [error, setError] = useState<IpcError | null>(null);
  const [loading, setLoading] = useState(true);

  useEffect(() => {
    let alive = true;
    setLoading(true);
    setError(null);

    diffFile(repoPath, file, staged)
      .then((next) => {
        if (alive) setDiff(next);
      })
      .catch((err: unknown) => {
        if (alive) {
          setDiff(null);
          setError(toIpcError(err));
        }
      })
      .finally(() => {
        if (alive) setLoading(false);
      });

    return () => {
      alive = false;
    };
  }, [repoPath, file, staged, reloadToken]);

  const errorText = error ? localizeError(error) : null;
  const hunkAction = staged ? t("diff.unstageHunk") : t("diff.stageHunk");

  return (
    <section className="panel diff-panel">
      <div className="diff-head">
        <button type="button" className="btn btn-ghost btn-sm" onClick={onClose}>
          ← {t("diff.back")}
        </button>

        <div className="diff-title">
          <span className="diff-file" title={file}>
            {file}
          </span>
          <span className="diff-tags">
            <span className={`diff-tag${staged ? " is-staged" : ""}`}>
              {staged ? t("diff.stagedTag") : t("diff.unstagedTag")}
            </span>
            {diff?.isUntracked && (
              <span className="diff-tag">{t("diff.untrackedTag")}</span>
            )}
            {diff && !diff.binary && (
              <span className="diff-stat">
                <span className="plus">+{diff.additions}</span>
                <span className="minus">−{diff.deletions}</span>
              </span>
            )}
          </span>
        </div>

        {onBlame && diff && !diff.isUntracked && (
          <button type="button" className="btn btn-ghost btn-sm diff-blame" onClick={onBlame}>
            {t("diff.blame")}
          </button>
        )}
      </div>

      <div className={`diff-body${loading ? " is-loading" : ""}`}>
        {errorText && (
          <p className="alert">
            <strong>{errorText.message}</strong>
            {errorText.detail && errorText.detail !== errorText.message && (
              <span className="detail">{errorText.detail}</span>
            )}
            {errorText.hint && <span className="hint">{errorText.hint}</span>}
          </p>
        )}

        {!errorText && !diff && <p className="diff-empty">{t("diff.loading")}</p>}

        {diff?.binary && <p className="diff-empty">{t("diff.binary")}</p>}

        {diff?.truncated && <p className="diff-empty">{t("diff.truncated")}</p>}

        {diff && !diff.binary && !diff.truncated && diff.hunks.length === 0 && (
          <p className="diff-empty">{t("diff.empty")}</p>
        )}

        {diff?.hunks.map((hunk) => (
          <div className="diff-hunk" key={hunk.index}>
            <div className="diff-hunk-head">
              <span className="diff-range">
                {`@@ -${hunk.oldStart},${hunk.oldLines} +${hunk.newStart},${hunk.newLines} @@`}
              </span>
              {hunk.heading && (
                <span className="diff-heading">{hunk.heading}</span>
              )}
              {diff.hunkStageable && (
                <button
                  type="button"
                  className="hunk-action"
                  disabled={busy}
                  onClick={() =>
                    staged ? onUnstageHunk(hunk.index) : onStageHunk(hunk.index)
                  }
                >
                  {hunkAction}
                </button>
              )}
            </div>

            {hunk.lines.map((line, index) => (
              <div className={`diff-line ${line.kind}`} key={index}>
                <span className="diff-no">{line.oldNo ?? ""}</span>
                <span className="diff-no">{line.newNo ?? ""}</span>
                <span className="diff-mark" aria-hidden="true">
                  {line.kind === "added" ? "+" : line.kind === "removed" ? "-" : " "}
                </span>
                <span className="diff-text">{line.text}</span>
              </div>
            ))}
          </div>
        ))}
      </div>
    </section>
  );
}
