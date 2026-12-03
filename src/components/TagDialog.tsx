import { useState } from "react";

import { t, useLocale, type MessageKey } from "../i18n";
import { tagCreate, toIpcError, type IpcError, type TagList } from "../lib/ipc";
import { localizeError } from "../lib/errors";

interface Props {
  repoPath: string;
  onClose: () => void;
  onCreated: (next: TagList, name: string) => void;
  onMessage: (
    kind: "ok" | "error",
    key: MessageKey,
    options?: { error?: IpcError; params?: Record<string, string | number> },
  ) => void;
}

/**
 * Create-tag dialog.
 *
 * Annotated versus lightweight is decided by the message field rather than by a
 * separate switch: that is exactly how `git tag` behaves, and two controls for one
 * decision is how a UI ends up creating the wrong kind of tag.
 */
export default function TagDialog({
  repoPath,
  onClose,
  onCreated,
  onMessage,
}: Props) {
  useLocale();

  const [name, setName] = useState("");
  const [message, setMessage] = useState("");
  const [target, setTarget] = useState("");
  const [working, setWorking] = useState(false);
  const [error, setError] = useState<IpcError | null>(null);

  const trimmedName = name.trim();
  const canSubmit = trimmedName.length > 0 && !working;

  async function submit() {
    if (!canSubmit) return;
    setWorking(true);
    setError(null);
    try {
      const trimmedMessage = message.trim();
      const trimmedTarget = target.trim();
      const next = await tagCreate(
        repoPath,
        trimmedName,
        trimmedMessage.length > 0 ? trimmedMessage : null,
        trimmedTarget.length > 0 ? trimmedTarget : null,
      );
      onCreated(next, trimmedName);
      onMessage("ok", "tag.created", { params: { name: trimmedName } });
      onClose();
    } catch (err) {
      const ipcError = toIpcError(err);
      setError(ipcError);
      onMessage("error", "tag.failed", { error: ipcError });
    } finally {
      setWorking(false);
    }
  }

  const localized = error ? localizeError(error) : null;

  return (
    <div className="modal-mask" role="dialog" aria-modal="true">
      <div className="modal">
        <h3>{t("tag.createTitle")}</h3>
        <p className="modal-lede">{t("tag.createLede")}</p>

        <label className="field">
          <span>{t("tag.name")}</span>
          <input
            value={name}
            onChange={(event) => setName(event.target.value)}
            placeholder={t("tag.namePlaceholder")}
            autoFocus
            disabled={working}
          />
        </label>

        <label className="field">
          <span>{t("tag.message")}</span>
          <input
            value={message}
            onChange={(event) => setMessage(event.target.value)}
            placeholder={t("tag.messagePlaceholder")}
            disabled={working}
          />
          <span className="field-hint">{t("tag.messageHint")}</span>
        </label>

        <label className="field">
          <span>{t("tag.target")}</span>
          <input
            value={target}
            onChange={(event) => setTarget(event.target.value)}
            placeholder={t("tag.targetPlaceholder")}
            disabled={working}
          />
        </label>

        {localized && (
          <p className="modal-error">
            <strong>{localized.message}</strong>
            {localized.detail && localized.detail !== localized.message && (
              <span className="detail">{localized.detail}</span>
            )}
            {localized.hint && <span className="hint">{localized.hint}</span>}
          </p>
        )}

        <div className="modal-actions">
          <button type="button" className="btn" onClick={onClose} disabled={working}>
            {t("tag.cancel")}
          </button>
          <button
            type="button"
            className="btn btn-primary"
            onClick={() => void submit()}
            disabled={!canSubmit}
          >
            {working ? t("tag.creating") : t("tag.createAction")}
          </button>
        </div>
      </div>
    </div>
  );
}
