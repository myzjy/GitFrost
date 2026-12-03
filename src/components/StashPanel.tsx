import { useState } from "react";

import { t, useLocale, type MessageKey } from "../i18n";
import {
  stashApply,
  stashDrop,
  stashPush,
  toIpcError,
  type IpcError,
  type StashEntry,
  type StashList,
} from "../lib/ipc";
import { formatAbsolute, formatRelative } from "../lib/time";

interface Props {
  repoPath: string;
  stashes: StashList | null;
  busy: boolean;
  canWrite: boolean;
  onChanged: (next: StashList) => void;
  /** Re-reads the working tree and the history after an apply / pop */
  onWorktreeChanged: () => void;
  onMessage: (
    kind: "ok" | "error",
    key: MessageKey,
    options?: { error?: IpcError; params?: Record<string, string | number> },
  ) => void;
}

/**
 * Stash list plus the two operations people actually use.
 *
 * The save form is inline instead of a modal: a stash message is one optional
 * line, and covering the window for that would cost more than it explains.
 */
export default function StashPanel({
  repoPath,
  stashes,
  busy,
  canWrite,
  onChanged,
  onWorktreeChanged,
  onMessage,
}: Props) {
  // Subscribes to locale changes and returns the active locale code, which the
  // timestamp formatters need as well.
  const locale = useLocale();

  const [composing, setComposing] = useState(false);
  const [message, setMessage] = useState("");
  const [includeUntracked, setIncludeUntracked] = useState(true);
  const [working, setWorking] = useState(false);
  const [pendingDrop, setPendingDrop] = useState<StashEntry | null>(null);

  const entries = stashes?.entries ?? [];
  const locked = busy || working || !canWrite;

  /** Wraps one operation: one spinner flag, one error channel. */
  async function run(action: () => Promise<void>) {
    setWorking(true);
    try {
      await action();
    } catch (err) {
      onMessage("error", "stash.failed", { error: toIpcError(err) });
    } finally {
      setWorking(false);
    }
  }

  async function save() {
    await run(async () => {
      const trimmed = message.trim();
      const outcome = await stashPush(
        repoPath,
        trimmed.length > 0 ? trimmed : null,
        includeUntracked,
      );
      onChanged({ entries: outcome.entries });

      if (!outcome.saved) {
        // Not an error: git simply had nothing to save.
        onMessage("ok", "stash.nothing");
        return;
      }

      setMessage("");
      setComposing(false);
      onMessage("ok", "stash.saved");
      onWorktreeChanged();
    });
  }

  async function apply(entry: StashEntry, drop: boolean) {
    await run(async () => {
      const next = await stashApply(repoPath, entry.index, drop);
      onChanged(next);
      onMessage("ok", drop ? "stash.appliedDropped" : "stash.applied");
      onWorktreeChanged();
    });
  }

  async function drop(entry: StashEntry) {
    await run(async () => {
      const next = await stashDrop(repoPath, entry.index);
      onChanged(next);
      setPendingDrop(null);
      onMessage("ok", "stash.dropped");
    });
  }

  return (
    <section className="sidebar-section">
      <div className="section-head">
        <h3>
          {t("stash.section")}
          {entries.length > 0 && <span className="count">{entries.length}</span>}
        </h3>
        <button
          type="button"
          className="icon-btn"
          onClick={() => setComposing((open) => !open)}
          disabled={busy || !canWrite}
          title={canWrite ? t("stash.save") : t("branch.writeDisabled")}
          aria-label={t("stash.save")}
        >
          <svg viewBox="0 0 16 16" width="14" height="14" aria-hidden="true">
            <path
              d="M8 3.4v9.2M3.4 8h9.2"
              stroke="currentColor"
              strokeWidth="1.5"
              strokeLinecap="round"
            />
          </svg>
        </button>
      </div>

      {composing && (
        <form
          className="inline-form"
          onSubmit={(event) => {
            event.preventDefault();
            void save();
          }}
        >
          <input
            value={message}
            onChange={(event) => setMessage(event.target.value)}
            placeholder={t("stash.message")}
            aria-label={t("stash.message")}
            disabled={locked}
          />
          <label className="check">
            <input
              type="checkbox"
              checked={includeUntracked}
              onChange={(event) => setIncludeUntracked(event.target.checked)}
              disabled={locked}
            />
            {t("stash.includeUntracked")}
          </label>
          <div className="inline-actions">
            <button type="submit" className="btn btn-primary btn-sm" disabled={locked}>
              {working ? t("stash.saving") : t("stash.saveAction")}
            </button>
            <button
              type="button"
              className="btn btn-sm"
              onClick={() => setComposing(false)}
              disabled={locked}
            >
              {t("stash.cancel")}
            </button>
          </div>
        </form>
      )}

      {entries.length === 0 ? (
        <p className="sidebar-empty">
          {stashes ? t("stash.empty") : t("stash.loading")}
        </p>
      ) : (
        <ul className="stash-list">
          {entries.map((entry) => (
            <li key={`${entry.index}:${entry.oid}`} className="stash-item">
              <span className="stash-text" title={entry.message}>
                <span className="stash-message">{entry.message}</span>
                <span className="stash-meta">
                  {entry.shortOid}
                  {entry.time !== null && (
                    <>
                      {" · "}
                      <span title={formatAbsolute(entry.time, locale)}>
                        {formatRelative(entry.time, locale)}
                      </span>
                    </>
                  )}
                </span>
              </span>
              <span className="stash-actions">
                <button
                  type="button"
                  className="mini-btn"
                  onClick={() => void apply(entry, false)}
                  disabled={locked}
                  title={t("stash.applyHint")}
                >
                  {t("stash.apply")}
                </button>
                <button
                  type="button"
                  className="mini-btn"
                  onClick={() => void apply(entry, true)}
                  disabled={locked}
                  title={t("stash.popHint")}
                >
                  {t("stash.pop")}
                </button>
                <button
                  type="button"
                  className="mini-btn danger"
                  onClick={() => setPendingDrop(entry)}
                  disabled={locked}
                  title={t("stash.dropHint")}
                >
                  {t("stash.drop")}
                </button>
              </span>
            </li>
          ))}
        </ul>
      )}

      {pendingDrop && (
        <div className="modal-mask" role="dialog" aria-modal="true">
          <div className="modal">
            <h3>{t("stash.dropTitle")}</h3>
            <p className="modal-lede">
              {t("stash.dropConfirm", { message: pendingDrop.message })}
            </p>
            <div className="modal-actions">
              <button
                type="button"
                className="btn"
                onClick={() => setPendingDrop(null)}
                disabled={working}
              >
                {t("stash.cancel")}
              </button>
              <button
                type="button"
                className="btn btn-danger"
                onClick={() => void drop(pendingDrop)}
                disabled={working}
              >
                {t("stash.drop")}
              </button>
            </div>
          </div>
        </div>
      )}
    </section>
  );
}
