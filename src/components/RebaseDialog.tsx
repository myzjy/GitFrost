import { useEffect, useState } from "react";

import { t, useLocale, type MessageKey } from "../i18n";
import { localizeError } from "../lib/errors";
import {
  rebasePlan,
  toIpcError,
  type IpcError,
  type RebaseAction,
  type RebasePlan,
  type RebaseStep,
} from "../lib/ipc";

interface Props {
  repoPath: string;
  /** Commit the branch is replayed onto; the dialog's title names it */
  upstream: string;
  busy: boolean;
  onClose: () => void;
  onSubmit: (steps: RebaseStep[]) => void;
  /** Submit failure, kept in the dialog so the rows survive a retry */
  error: IpcError | null;
}

/** One editable row: the plan's commit plus what the user decided about it. */
interface Row {
  oid: string;
  shortOid: string;
  summary: string;
  /** Draft message, prefilled from the commit and kept while switching actions */
  message: string;
  original: string;
  action: RebaseAction;
}

const ACTIONS: RebaseAction[] = ["pick", "reword", "squash", "fixup", "drop"];

/** Action labels are a fixed set, so the keys are checked at compile time. */
const ACTION_LABELS: Record<RebaseAction, MessageKey> = {
  pick: "rebase.action.pick",
  reword: "rebase.action.reword",
  squash: "rebase.action.squash",
  fixup: "rebase.action.fixup",
  drop: "rebase.action.drop",
};

/**
 * Interactive rebase editor.
 *
 * Top to bottom is oldest to newest, which is git's own todo order — the order in
 * which `squash` and `fixup` fold a commit into the one above it. Reversing the
 * list for display (newest first, like a log) would make "fold into the previous
 * commit" read as "fold into the next one", which is how people squash the wrong
 * commit.
 *
 * The rows are never filtered: dropping is an action, not a removal, because the
 * backend treats a commit missing from the list as a stale plan and refuses the
 * whole rebase.
 */
export default function RebaseDialog({
  repoPath,
  upstream,
  busy,
  onClose,
  onSubmit,
  error,
}: Props) {
  useLocale();

  const [plan, setPlan] = useState<RebasePlan | null>(null);
  const [rows, setRows] = useState<Row[]>([]);
  const [loadError, setLoadError] = useState<IpcError | null>(null);
  const [loading, setLoading] = useState(true);

  useEffect(() => {
    let alive = true;
    setLoading(true);
    setLoadError(null);

    rebasePlan(repoPath, upstream)
      .then((next) => {
        if (!alive) return;
        setPlan(next);
        setRows(
          next.commits.map((commit) => ({
            oid: commit.oid,
            shortOid: commit.shortOid,
            summary: commit.summary,
            message: commit.message,
            original: commit.message,
            action: "pick",
          })),
        );
      })
      .catch((err: unknown) => {
        if (alive) setLoadError(toIpcError(err));
      })
      .finally(() => {
        if (alive) setLoading(false);
      });

    return () => {
      alive = false;
    };
  }, [repoPath, upstream]);

  function setAction(index: number, action: RebaseAction) {
    setRows((prev) =>
      prev.map((row, rowIndex) =>
        rowIndex === index ? { ...row, action } : row,
      ),
    );
  }

  function move(index: number, delta: number) {
    setRows((prev) => {
      const target = index + delta;
      if (target < 0 || target >= prev.length) return prev;
      const next = [...prev];
      [next[index], next[target]] = [next[target], next[index]];
      return next;
    });
  }

  function setMessage(index: number, message: string) {
    setRows((prev) =>
      prev.map((row, rowIndex) =>
        rowIndex === index ? { ...row, message } : row,
      ),
    );
  }

  function reset() {
    setRows((prev) =>
      prev.map((row) => ({ ...row, action: "pick", message: row.original })),
    );
  }

  const kept = rows.filter((row) => row.action !== "drop").length;
  // The first line of a todo has nothing above it, so it can neither squash nor
  // fixup. The backend enforces this too; flagging it here saves a round trip.
  const first = rows.find((row) => row.action !== "drop");
  const attachWithoutBase =
    first !== undefined && (first.action === "squash" || first.action === "fixup");
  const canSubmit =
    !loading && !busy && plan !== null && kept > 0 && !attachWithoutBase;

  const localized = loadError
    ? localizeError(loadError)
    : error
      ? localizeError(error)
      : null;

  function submit() {
    if (!canSubmit) return;
    onSubmit(
      rows.map((row) => ({
        oid: row.oid,
        action: row.action,
        // A reword that changes nothing is a pick; the backend folds it that way.
        message: row.action === "reword" ? row.message : null,
      })),
    );
  }

  return (
    <div className="modal-mask" role="dialog" aria-modal="true">
      <div className="modal modal-wide">
        <h3>{t("rebase.title")}</h3>
        <p className="modal-lede">
          {plan
            ? t("rebase.lede", {
                count: plan.commits.length,
                branch: plan.branch ?? t("rebase.detached"),
                upstream: plan.upstreamShort,
              })
            : t("rebase.loading")}
        </p>

        {localized && (
          <p className="modal-error">
            <strong>{localized.message}</strong>
            {localized.detail && localized.detail !== localized.message && (
              <span className="detail">{localized.detail}</span>
            )}
            {localized.hint && <span className="hint">{localized.hint}</span>}
          </p>
        )}

        <div className={`rebase-list${loading ? " is-loading" : ""}`}>
          {rows.map((row, index) => (
            <div
              className={`rebase-row is-${row.action}`}
              key={row.oid}
            >
              <span className="rebase-order">{index + 1}</span>
              <span className="rebase-sha" title={row.oid}>
                {row.shortOid}
              </span>

              <select
                className="rebase-action"
                value={row.action}
                disabled={busy}
                onChange={(event) =>
                  setAction(index, event.target.value as RebaseAction)
                }
                aria-label={t("rebase.actionFor", { short: row.shortOid })}
              >
                {ACTIONS.map((action) => (
                  <option key={action} value={action}>
                    {t(ACTION_LABELS[action])}
                  </option>
                ))}
              </select>

              <span className="rebase-subject" title={row.summary}>
                {row.summary || t("graph.noSubject")}
              </span>

              <span className="rebase-move">
                <button
                  type="button"
                  className="icon-btn"
                  onClick={() => move(index, -1)}
                  disabled={busy || index === 0}
                  title={t("rebase.moveUp")}
                  aria-label={t("rebase.moveUp")}
                >
                  ↑
                </button>
                <button
                  type="button"
                  className="icon-btn"
                  onClick={() => move(index, 1)}
                  disabled={busy || index === rows.length - 1}
                  title={t("rebase.moveDown")}
                  aria-label={t("rebase.moveDown")}
                >
                  ↓
                </button>
              </span>

              {row.action === "reword" && (
                <textarea
                  className="rebase-message"
                  value={row.message}
                  disabled={busy}
                  rows={3}
                  onChange={(event) => setMessage(index, event.target.value)}
                  aria-label={t("rebase.messageFor", { short: row.shortOid })}
                />
              )}
            </div>
          ))}
        </div>

        {attachWithoutBase && (
          <p className="rebase-warning">{t("rebase.needsBase")}</p>
        )}
        {!attachWithoutBase && rows.length > 0 && kept === 0 && (
          <p className="rebase-warning">{t("rebase.dropsAll")}</p>
        )}

        <div className="modal-actions">
          <button
            type="button"
            className="btn btn-ghost"
            onClick={reset}
            disabled={busy || rows.length === 0}
          >
            {t("rebase.reset")}
          </button>
          <button
            type="button"
            className="btn"
            onClick={onClose}
            disabled={busy}
          >
            {t("rebase.cancel")}
          </button>
          <button
            type="button"
            className="btn btn-primary"
            onClick={submit}
            disabled={!canSubmit}
          >
            {busy ? t("rebase.applying") : t("rebase.apply")}
          </button>
        </div>
      </div>
    </div>
  );
}
