import { t, useLocale, type MessageKey } from "../i18n";
import type { OperationState, RepoOperationKind } from "../lib/ipc";

/**
 * Persistent banner for a half-finished merge / rebase / cherry-pick / revert.
 *
 * It stays until the operation is finished or aborted, because everything else
 * in the window is misleading while one is running: the changes list shows a
 * tree that is not the user's, and most write buttons would be refused anyway.
 * The banner is therefore the only place that explains why.
 */
interface Props {
  operation: OperationState;
  busy: boolean;
  onContinue: () => void;
  onSkip: () => void;
  onAbort: () => void;
  /** Jumps to the resolver for one conflicted path */
  onResolve: (path: string) => void;
}

/** Localized title per operation kind. */
const TITLE_KEY: Record<RepoOperationKind, MessageKey> = {
  merge: "op.title.merge",
  rebase: "op.title.rebase",
  cherryPick: "op.title.cherryPick",
  revert: "op.title.revert",
};

export default function OperationBanner({
  operation,
  busy,
  onContinue,
  onSkip,
  onAbort,
  onResolve,
}: Props) {
  useLocale();

  const kind = operation.kind;
  if (!kind) return null;

  const conflicted = operation.conflicts.length;
  // A merge has a single combined result, so there is nothing to skip; git
  // refuses `merge --skip` and offering the button would only produce an error.
  const canSkip = kind !== "merge";
  const canContinue = conflicted === 0 && !busy;

  return (
    <section className="op-banner" role="status">
      <div className="op-head">
        <span className="op-dot" aria-hidden="true" />
        <h2 className="op-title">{t(TITLE_KEY[kind])}</h2>

        {operation.step !== null && operation.total !== null && (
          <span className="op-step">
            {t("op.step", { step: operation.step, total: operation.total })}
          </span>
        )}

        {operation.target && (
          <span className="op-target" title={operation.target}>
            {operation.target}
          </span>
        )}

        {operation.branch && (
          <span className="op-branch">→ {operation.branch}</span>
        )}
      </div>

      {operation.summary && (
        <p className="op-summary" title={operation.summary}>
          {operation.summary}
        </p>
      )}

      {conflicted > 0 ? (
        <div className="op-conflicts">
          <span className="op-conflicts-label">
            {t("op.conflicts", { count: conflicted })}
          </span>
          <ul className="op-conflict-list">
            {operation.conflicts.slice(0, 6).map((entry) => (
              <li key={entry.path}>
                <button
                  type="button"
                  className="op-conflict-item"
                  onClick={() => onResolve(entry.path)}
                  title={entry.path}
                >
                  {entry.path}
                </button>
              </li>
            ))}
            {conflicted > 6 && (
              <li className="op-conflict-more">
                {t("op.conflictsMore", { count: conflicted - 6 })}
              </li>
            )}
          </ul>
          <span className="op-hint">{t("op.resolveHint")}</span>
        </div>
      ) : (
        <p className="op-hint">{t("op.readyHint")}</p>
      )}

      <div className="op-actions">
        <button
          type="button"
          className="btn btn-primary"
          onClick={onContinue}
          disabled={!canContinue}
          title={conflicted > 0 ? t("op.stillConflicted") : undefined}
        >
          {t("op.continue")}
        </button>

        {canSkip && (
          <button
            type="button"
            className="btn"
            onClick={onSkip}
            disabled={busy}
          >
            {t("op.skip")}
          </button>
        )}

        <button
          type="button"
          className="btn btn-danger"
          onClick={onAbort}
          disabled={busy}
        >
          {t("op.abort")}
        </button>
      </div>
    </section>
  );
}
