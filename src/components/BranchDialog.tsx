import { useEffect, useRef, useState, type FormEvent } from "react";
import { t, useLocale, type MessageKey } from "../i18n";
import { localizeError } from "../lib/errors";
import type { IpcError } from "../lib/ipc";

export type BranchDialogMode = "create" | "rename" | "delete";

export interface BranchDialogResult {
  name: string;
  startPoint: string | null;
  checkout: boolean;
  force: boolean;
}

interface Props {
  mode: BranchDialogMode;
  /** Branch targeted by rename / delete */
  target: string | null;
  /** Default start point hint for create */
  currentBranch: string | null;
  busy: boolean;
  error: IpcError | null;
  onCancel: () => void;
  onSubmit: (result: BranchDialogResult) => void;
}

const TITLE_KEYS: Record<BranchDialogMode, MessageKey> = {
  create: "dialog.createTitle",
  rename: "dialog.renameTitle",
  delete: "dialog.deleteTitle",
};

const SUBMIT_KEYS: Record<BranchDialogMode, MessageKey> = {
  create: "dialog.create",
  rename: "dialog.rename",
  delete: "dialog.delete",
};

export default function BranchDialog({
  mode,
  target,
  currentBranch,
  busy,
  error,
  onCancel,
  onSubmit,
}: Props) {
  const [name, setName] = useState(mode === "rename" ? (target ?? "") : "");
  const [startPoint, setStartPoint] = useState("");
  const [checkout, setCheckout] = useState(true);
  const [force, setForce] = useState(false);
  const inputRef = useRef<HTMLInputElement>(null);
  // Re-render labels when the locale changes while the dialog is open.
  useLocale();

  // Focus the input on open; delete mode has no input, so focus stays on cancel.
  useEffect(() => {
    inputRef.current?.focus();
    if (mode === "rename" && inputRef.current) {
      inputRef.current.select();
    }
  }, [mode]);

  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape" && !busy) onCancel();
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [busy, onCancel]);

  const isDelete = mode === "delete";
  const errorText = error ? localizeError(error) : null;

  const submit = (event: FormEvent) => {
    event.preventDefault();
    if (busy) return;
    onSubmit({
      name: name.trim(),
      startPoint: startPoint.trim() ? startPoint.trim() : null,
      checkout,
      force,
    });
  };

  return (
    <div
      className="modal-mask"
      onMouseDown={(event) => {
        if (event.target === event.currentTarget && !busy) onCancel();
      }}
    >
      <form className="modal" onSubmit={submit}>
        <h3>{t(TITLE_KEYS[mode])}</h3>

        {isDelete ? (
          <p className="modal-lede">
            {t("dialog.deleteLedePrefix")} <code>{target}</code>
            {t("dialog.deleteLedeSuffix")}
          </p>
        ) : (
          <>
            <label className="field">
              <span>
                {mode === "rename"
                  ? t("dialog.newName")
                  : t("dialog.branchName")}
              </span>
              <input
                ref={inputRef}
                value={name}
                onChange={(event) => setName(event.target.value)}
                placeholder="feat/branch-sidebar"
                spellCheck={false}
                autoComplete="off"
                disabled={busy}
              />
            </label>

            {mode === "create" && (
              <>
                <label className="field">
                  <span>
                    {t("dialog.startPoint")}{" "}
                    <span className="field-hint">
                      {t("dialog.startPointHint")}
                    </span>
                  </span>
                  <input
                    value={startPoint}
                    onChange={(event) => setStartPoint(event.target.value)}
                    placeholder={currentBranch ?? "HEAD"}
                    spellCheck={false}
                    autoComplete="off"
                    disabled={busy}
                  />
                </label>

                <label className="check">
                  <input
                    type="checkbox"
                    checked={checkout}
                    onChange={(event) => setCheckout(event.target.checked)}
                    disabled={busy}
                  />
                  <span>{t("dialog.checkoutNow")}</span>
                </label>
              </>
            )}
          </>
        )}

        {isDelete && (
          <label className="check">
            <input
              type="checkbox"
              checked={force}
              onChange={(event) => setForce(event.target.checked)}
              disabled={busy}
            />
            <span>{t("dialog.forceDelete")}</span>
          </label>
        )}

        {errorText && (
          <p className="modal-error">
            <strong>{errorText.message}</strong>
            {errorText.detail && errorText.detail !== errorText.message && (
              <span className="detail">{errorText.detail}</span>
            )}
            {errorText.hint && <span className="hint">{errorText.hint}</span>}
          </p>
        )}

        <div className="modal-actions">
          <button
            type="button"
            className="btn"
            onClick={onCancel}
            disabled={busy}
          >
            {t("dialog.cancel")}
          </button>
          <button
            type="submit"
            className={`btn ${isDelete ? "btn-danger" : "btn-primary"}`}
            disabled={busy || (!isDelete && name.trim().length === 0)}
          >
            {busy ? t("dialog.working") : t(SUBMIT_KEYS[mode])}
          </button>
        </div>
      </form>
    </div>
  );
}
