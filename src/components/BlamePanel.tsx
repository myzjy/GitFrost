import { useEffect, useState } from "react";

import { t, useLocale } from "../i18n";
import { localizeError } from "../lib/errors";
import {
  blameFile,
  toIpcError,
  type BlameReport,
  type IpcError,
} from "../lib/ipc";
import { formatRelative } from "../lib/time";

interface Props {
  repoPath: string;
  /** Repository-relative path */
  file: string;
  /** Revision to blame; null means HEAD */
  rev: string | null;
  onClose: () => void;
}

/**
 * Per-line blame view.
 *
 * The backend answers in hunks (a contiguous run of lines owned by one commit),
 * so the commit header is rendered once per run instead of once per line — the
 * same shape `git blame` prints, and the reason a 20k-line file still fits in one
 * payload.
 *
 * The accent colour is derived from the commit oid rather than the row index: a
 * file edited by two commits in alternating blocks then keeps one colour per
 * author instead of flickering.
 */
const ACCENTS = ["#7dd3fc", "#a78bfa", "#4ade80", "#fbbf24", "#f472b6", "#2dd4bf"];

function accentOf(oid: string): string {
  let hash = 0;
  for (let index = 0; index < oid.length; index += 1) {
    hash = (hash * 31 + oid.charCodeAt(index)) >>> 0;
  }
  return ACCENTS[hash % ACCENTS.length];
}

export default function BlamePanel({ repoPath, file, rev, onClose }: Props) {
  const [report, setReport] = useState<BlameReport | null>(null);
  const [error, setError] = useState<IpcError | null>(null);
  const [loading, setLoading] = useState(true);
  // Blame dates are author dates; a locale switch must re-render them.
  const locale = useLocale();

  useEffect(() => {
    let alive = true;
    setLoading(true);
    setError(null);

    blameFile(repoPath, file, rev)
      .then((next) => {
        if (alive) setReport(next);
      })
      .catch((err: unknown) => {
        if (alive) {
          setReport(null);
          setError(toIpcError(err));
        }
      })
      .finally(() => {
        if (alive) setLoading(false);
      });

    return () => {
      alive = false;
    };
  }, [repoPath, file, rev]);

  const errorText = error ? localizeError(error) : null;
  const shown = report?.hunks.reduce((sum, hunk) => sum + hunk.lines.length, 0) ?? 0;

  return (
    <section className="panel blame-panel">
      <div className="diff-head">
        <button type="button" className="btn btn-ghost btn-sm" onClick={onClose}>
          ← {t("blame.back")}
        </button>

        <div className="diff-title">
          <span className="diff-file" title={file}>
            {file}
          </span>
          <span className="diff-tags">
            <span className="diff-tag is-staged">
              {t("blame.revTag", { rev: report?.revShort ?? rev ?? "HEAD" })}
            </span>
            {report && !report.binary && (
              <span className="diff-stat">
                <span>{t("blame.lineCount", { count: report.totalLines })}</span>
                <span>{t("blame.commitCount", { count: report.commitCount })}</span>
              </span>
            )}
          </span>
        </div>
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

        {!errorText && loading && <p className="diff-empty">{t("blame.loading")}</p>}

        {report?.binary && <p className="diff-empty">{t("blame.binary")}</p>}

        {report && !report.binary && report.hunks.length === 0 && (
          <p className="diff-empty">{t("blame.empty")}</p>
        )}

        {report?.truncated && (
          <p className="blame-note">
            {t("blame.truncated", {
              shown,
              total: report.totalLines,
            })}
          </p>
        )}

        {report?.hunks.map((hunk, hunkIndex) => (
          <div
            className="blame-hunk"
            key={`${hunk.oid}:${hunk.startLine}`}
            style={{ borderLeftColor: accentOf(hunk.oid) }}
          >
            <div className="blame-commit" title={`${hunk.oid}\n${hunk.summary}`}>
              <span className="blame-sha" style={{ color: accentOf(hunk.oid) }}>
                {hunk.shortOid}
              </span>
              <span className="blame-author">{hunk.author || t("blame.unknownAuthor")}</span>
              <span className="blame-when">
                {hunk.time ? formatRelative(hunk.time, locale) : ""}
              </span>
              <span className="blame-summary">{hunk.summary}</span>
            </div>

            {hunk.lines.map((line, lineIndex) => (
              <div className="blame-line" key={`${hunkIndex}:${lineIndex}`}>
                <span className="blame-no">{hunk.startLine + lineIndex}</span>
                <span className="blame-text">{line}</span>
              </div>
            ))}
          </div>
        ))}
      </div>
    </section>
  );
}
