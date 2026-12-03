import { useCallback, useEffect, useState } from "react";

import { t, useLocale, type MessageKey } from "../i18n";
import {
  conflictResolve,
  conflictSides,
  toIpcError,
  type ConflictKind,
  type ConflictResolution,
  type ConflictSides,
  type IpcError,
  type OperationState,
} from "../lib/ipc";

/**
 * Resolver for one conflicted path.
 *
 * The three versions come from the index, not the working tree: the working tree
 * copy at this point is git's marker soup, which is the one version nobody wants
 * to compare against. Showing all three side by side is what makes "take ours"
 * an informed decision instead of a guess.
 *
 * There is no inline editor in P1: a real merge needs syntax highlighting,
 * per-hunk choices and undo, and half of that is worse than sending the user to
 * the editor they already trust. "Mark resolved" is the bridge — edit anywhere,
 * then stage it here.
 */
interface Props {
  repoPath: string;
  file: string;
  busy: boolean;
  /** Bumped after a write so the same file is refetched */
  reloadToken: number;
  onResolved: (state: OperationState) => void;
  onClose: () => void;
  onMessage: (
    kind: "ok" | "error",
    key: MessageKey,
    options?: { error?: IpcError; params?: Record<string, string | number> },
  ) => void;
}

/** Localized label for a conflict kind. */
const KIND_KEY: Record<ConflictKind, MessageKey> = {
  bothModified: "conflict.kind.bothModified",
  bothAdded: "conflict.kind.bothAdded",
  deletedByUs: "conflict.kind.deletedByUs",
  deletedByThem: "conflict.kind.deletedByThem",
  bothDeleted: "conflict.kind.bothDeleted",
  addedByUs: "conflict.kind.addedByUs",
  addedByThem: "conflict.kind.addedByThem",
};

export default function ConflictPanel({
  repoPath,
  file,
  busy,
  reloadToken,
  onResolved,
  onClose,
  onMessage,
}: Props) {
  const [sides, setSides] = useState<ConflictSides | null>(null);
  const [error, setError] = useState<IpcError | null>(null);
  const [loading, setLoading] = useState(false);
  const [resolving, setResolving] = useState<ConflictResolution | null>(null);

  useLocale();

  useEffect(() => {
    let alive = true;
    setLoading(true);
    setError(null);

    conflictSides(repoPath, file)
      .then((next) => {
        if (alive) setSides(next);
      })
      .catch((err: unknown) => {
        if (alive) setError(toIpcError(err));
      })
      .finally(() => {
        if (alive) setLoading(false);
      });

    return () => {
      alive = false;
    };
  }, [repoPath, file, reloadToken]);

  const resolve = useCallback(
    async (resolution: ConflictResolution) => {
      setResolving(resolution);
      try {
        const state = await conflictResolve(repoPath, file, resolution);
        onResolved(state);
        onMessage("ok", "conflict.resolved", { params: { path: file } });
      } catch (err) {
        const ipcError = toIpcError(err);
        setError(ipcError);
        onMessage("error", "conflict.resolveFailed", { error: ipcError });
      } finally {
        setResolving(null);
      }
    },
    [repoPath, file, onResolved, onMessage],
  );

  const errorText = error ? toIpcError(error) : null;

  return (
    <section className="panel conflict-panel">
      <div className="conflict-head">
        <div className="conflict-title">
          <h2>{t("conflict.title")}</h2>
          <p className="conflict-path" title={file}>
            {file}
          </p>
        </div>
        {sides && (
          <span className="conflict-kind">{t(KIND_KEY[sides.kind])}</span>
        )}
        <button
          type="button"
          className="icon-btn"
          onClick={onClose}
          title={t("diff.back")}
          aria-label={t("diff.back")}
        >
          ×
        </button>
      </div>

      {errorText && !sides && (
        <p className="alert">
          <strong>{errorText.message}</strong>
          {errorText.hint && <span className="hint">{errorText.hint}</span>}
        </p>
      )}

      {loading && !sides && <p className="conflict-note">{t("conflict.loading")}</p>}

      {sides && (
        <>
          {sides.binary && (
            <p className="conflict-warn">{t("conflict.binary")}</p>
          )}
          {sides.truncated && (
            <p className="conflict-warn">{t("conflict.truncated")}</p>
          )}
          {sides.markers && (
            <p className="conflict-warn">{t("conflict.markers")}</p>
          )}

          <div className="conflict-columns">
            <SideColumn label={t("conflict.base")} text={sides.base} muted />
            <SideColumn label={t("conflict.ours")} text={sides.ours} />
            <SideColumn label={t("conflict.theirs")} text={sides.theirs} />
          </div>

          <div className="conflict-actions">
            <button
              type="button"
              className="btn"
              onClick={() => void resolve("ours")}
              disabled={busy || resolving !== null}
              title={t("conflict.takeOursHint")}
            >
              {resolving === "ours" ? t("conflict.working") : t("conflict.takeOurs")}
            </button>
            <button
              type="button"
              className="btn"
              onClick={() => void resolve("theirs")}
              disabled={busy || resolving !== null}
              title={t("conflict.takeTheirsHint")}
            >
              {resolving === "theirs"
                ? t("conflict.working")
                : t("conflict.takeTheirs")}
            </button>
            <button
              type="button"
              className="btn btn-primary"
              onClick={() => void resolve("markResolved")}
              disabled={busy || resolving !== null}
              title={t("conflict.markResolvedHint")}
            >
              {resolving === "markResolved"
                ? t("conflict.working")
                : t("conflict.markResolved")}
            </button>
          </div>

          {errorText && (
            <p className="alert conflict-error">
              <strong>{errorText.message}</strong>
              {errorText.hint && <span className="hint">{errorText.hint}</span>}
            </p>
          )}
        </>
      )}
    </section>
  );
}

/** One of the three panes. */
function SideColumn({
  label,
  text,
  muted,
}: {
  label: string;
  text: string | null;
  muted?: boolean;
}) {
  return (
    <div className={`conflict-column${muted ? " is-muted" : ""}`}>
      <div className="conflict-column-head">{label}</div>
      {text === null ? (
        <p className="conflict-absent">{t("conflict.absent")}</p>
      ) : (
        <pre className="conflict-text">{text}</pre>
      )}
    </div>
  );
}
