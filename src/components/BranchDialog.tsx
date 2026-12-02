import { useEffect, useRef, useState, type FormEvent } from "react";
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
  /** rename / delete 的目标分支 */
  target: string | null;
  /** create 时的默认起点提示 */
  currentBranch: string | null;
  busy: boolean;
  error: IpcError | null;
  onCancel: () => void;
  onSubmit: (result: BranchDialogResult) => void;
}

const TITLES: Record<BranchDialogMode, string> = {
  create: "新建分支",
  rename: "重命名分支",
  delete: "删除分支",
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

  // 打开时聚焦输入框；delete 模式没有输入框，聚焦取消按钮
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
  const submitLabel = isDelete ? "删除" : mode === "rename" ? "重命名" : "创建";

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
        <h3>{TITLES[mode]}</h3>

        {isDelete ? (
          <p className="modal-lede">
            即将删除分支 <code>{target}</code>。未合入的分支默认拒绝删除，
            确认丢弃其提交时勾选强制删除。
          </p>
        ) : (
          <>
            <label className="field">
              <span>{mode === "rename" ? "新名称" : "分支名"}</span>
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
                    起点 <span className="field-hint">留空 = 当前 HEAD</span>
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
                  <span>创建后立即切换</span>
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
            <span>强制删除（丢弃未合入的提交）</span>
          </label>
        )}

        {error && (
          <p className="modal-error">
            <strong>{error.code}</strong>
            <span>{error.message}</span>
            {error.hint && <span className="hint">{error.hint}</span>}
          </p>
        )}

        <div className="modal-actions">
          <button
            type="button"
            className="btn"
            onClick={onCancel}
            disabled={busy}
          >
            取消
          </button>
          <button
            type="submit"
            className={`btn ${isDelete ? "btn-danger" : "btn-primary"}`}
            disabled={busy || (!isDelete && name.trim().length === 0)}
          >
            {busy ? "处理中…" : submitLabel}
          </button>
        </div>
      </form>
    </div>
  );
}
