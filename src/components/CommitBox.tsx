import { useCallback, useState } from "react";

import { t } from "../i18n";
import { localizeError } from "../lib/errors";
import {
  commitCreate,
  commitLastMessage,
  toIpcError,
  type CommitResult,
  type IpcError,
} from "../lib/ipc";

interface Props {
  repoPath: string;
  /** Files in the index; a plain commit needs at least one */
  stagedCount: number;
  /** Writes are unavailable (bare repository, git too old, another write running) */
  disabled: boolean;
  onCommitted: (result: CommitResult) => void;
}

/**
 * Commit composer at the bottom of the changes panel.
 *
 * The box owns its draft text only: what is staged, what the hooks say and
 * whether the commit succeeded all come from the backend. Amend is offered
 * because it is the one operation where a wrong click is recoverable — the
 * previous message is loaded so the user does not have to retype it.
 */
export default function CommitBox({
  repoPath,
  stagedCount,
  disabled,
  onCommitted,
}: Props) {
  const [message, setMessage] = useState("");
  const [amend, setAmend] = useState(false);
  const [submitting, setSubmitting] = useState(false);
  const [error, setError] = useState<IpcError | null>(null);

  const canSubmit =
    !disabled && !submitting && message.trim().length > 0 && (amend || stagedCount > 0);

  const toggleAmend = useCallback(
    async (next: boolean) => {
      setAmend(next);
      setError(null);
      // Prefill from HEAD only when the draft is empty: never overwrite typing.
      if (!next || message.trim().length > 0) return;
      try {
        const previous = await commitLastMessage(repoPath);
        if (previous) setMessage(previous);
      } catch (err) {
        // A missing message is not worth a toast; the user can still type one.
        setError(toIpcError(err));
      }
    },
    [message, repoPath],
  );

  const submit = useCallback(async () => {
    if (!canSubmit) return;
    setSubmitting(true);
    setError(null);
    try {
      const result = await commitCreate(repoPath, message, amend);
      setMessage("");
      setAmend(false);
      onCommitted(result);
    } catch (err) {
      // A rejected hook or a missing identity is fixed by editing here, so the
      // error stays in the box instead of becoming a floating toast.
      setError(toIpcError(err));
    } finally {
      setSubmitting(false);
    }
  }, [amend, canSubmit, message, onCommitted, repoPath]);

  const errorText = error ? localizeError(error) : null;

  return (
    <div className="commit">
      <textarea
        className="commit-input"
        value={message}
        onChange={(event) => setMessage(event.target.value)}
        onKeyDown={(event) => {
          // Ctrl/Cmd+Enter commits: the shortcut every Git client trains users on.
          if ((event.ctrlKey || event.metaKey) && event.key === "Enter") {
            event.preventDefault();
            void submit();
          }
        }}
        placeholder={t("commit.placeholder")}
        spellCheck={false}
        rows={3}
        disabled={disabled || submitting}
      />

      {errorText && (
        <p className="modal-error">
          <strong>{errorText.message}</strong>
          {errorText.detail && errorText.detail !== errorText.message && (
            <span className="detail">{errorText.detail}</span>
          )}
          {errorText.hint && <span className="hint">{errorText.hint}</span>}
        </p>
      )}

      <div className="commit-bar">
        <label className="check commit-amend">
          <input
            type="checkbox"
            checked={amend}
            onChange={(event) => void toggleAmend(event.target.checked)}
            disabled={disabled || submitting}
          />
          <span>{t("commit.amend")}</span>
        </label>

        <span className="commit-hint">
          {amend
            ? t("commit.amendHint")
            : stagedCount > 0
              ? t("commit.stagedCount", { count: stagedCount })
              : t("commit.nothingStaged")}
        </span>

        <button
          type="button"
          className="btn btn-primary btn-sm"
          onClick={() => void submit()}
          disabled={!canSubmit}
          title={t("commit.shortcut")}
        >
          {submitting
            ? t("commit.working")
            : amend
              ? t("commit.amendAction")
              : t("commit.action")}
        </button>
      </div>
    </div>
  );
}
