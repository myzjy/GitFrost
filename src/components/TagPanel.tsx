import { useState } from "react";

import { t, useLocale, type MessageKey } from "../i18n";
import {
  tagDelete,
  tagPush,
  toIpcError,
  type IpcError,
  type TagInfo,
  type TagList,
} from "../lib/ipc";
import { formatAbsolute, formatRelative } from "../lib/time";
import TagDialog from "./TagDialog";

interface Props {
  repoPath: string;
  tags: TagList | null;
  /** Remote names, best candidate first; empty when the repository has none */
  remotes: string[];
  busy: boolean;
  canWrite: boolean;
  onChanged: (next: TagList) => void;
  onMessage: (
    kind: "ok" | "error",
    key: MessageKey,
    options?: { error?: IpcError; params?: Record<string, string | number> },
  ) => void;
}

/**
 * Tags are shown next to branches because that is where people look for them, but
 * they are treated differently: a tag is a release marker, so pushing is an
 * explicit per-tag action and deletion never touches the remote.
 */
export default function TagPanel({
  repoPath,
  tags,
  remotes,
  busy,
  canWrite,
  onChanged,
  onMessage,
}: Props) {
  const locale = useLocale();

  const [creating, setCreating] = useState(false);
  const [pendingDelete, setPendingDelete] = useState<TagInfo | null>(null);
  const [working, setWorking] = useState(false);

  const list = tags?.tags ?? [];
  const remote = remotes[0] ?? null;
  const locked = busy || working || !canWrite;

  async function push(tag: TagInfo) {
    if (!remote) {
      onMessage("error", "tag.noRemote");
      return;
    }

    setWorking(true);
    try {
      const next = await tagPush(repoPath, remote, tag.name);
      onChanged(next);
      onMessage("ok", "tag.pushed", {
        params: { name: tag.name, remote },
      });
    } catch (err) {
      onMessage("error", "tag.pushFailed", { error: toIpcError(err) });
    } finally {
      setWorking(false);
    }
  }

  async function remove(tag: TagInfo) {
    setWorking(true);
    try {
      const next = await tagDelete(repoPath, tag.name);
      onChanged(next);
      setPendingDelete(null);
      onMessage("ok", "tag.deleted", { params: { name: tag.name } });
    } catch (err) {
      onMessage("error", "tag.failed", { error: toIpcError(err) });
    } finally {
      setWorking(false);
    }
  }

  return (
    <section className="sidebar-section">
      <div className="section-head">
        <h3>
          {t("tag.section")}
          {list.length > 0 && <span className="count">{list.length}</span>}
        </h3>
        <button
          type="button"
          className="icon-btn"
          onClick={() => setCreating(true)}
          disabled={busy || !canWrite}
          title={canWrite ? t("tag.create") : t("branch.writeDisabled")}
          aria-label={t("tag.create")}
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

      {list.length === 0 ? (
        <p className="sidebar-empty">
          {tags ? t("tag.empty") : t("tag.loading")}
        </p>
      ) : (
        <ul className="tag-list">
          {list.map((tag) => (
            <li key={tag.name} className="tag-item">
              <span className="tag-text" title={tag.message ?? tag.name}>
                <span className="tag-name">
                  {tag.name}
                  {tag.annotated && (
                    <span className="tag-badge" title={t("tag.annotatedHint")}>
                      {t("tag.annotated")}
                    </span>
                  )}
                  {tag.atHead && <span className="tag-head">HEAD</span>}
                </span>
                <span className="tag-meta">
                  {tag.targetShort}
                  {tag.message && <span className="tag-subject"> · {tag.message}</span>}
                  {tag.time !== null && (
                    <>
                      {" · "}
                      <span title={formatAbsolute(tag.time, locale)}>
                        {formatRelative(tag.time, locale)}
                      </span>
                    </>
                  )}
                </span>
              </span>
              <span className="tag-actions">
                <button
                  type="button"
                  className="mini-btn"
                  onClick={() => void push(tag)}
                  disabled={locked}
                  title={
                    remote
                      ? t("tag.pushHint", { name: tag.name, remote })
                      : t("tag.noRemote")
                  }
                >
                  {t("tag.push")}
                </button>
                <button
                  type="button"
                  className="mini-btn danger"
                  onClick={() => setPendingDelete(tag)}
                  disabled={locked}
                  title={t("tag.deleteHint", { name: tag.name })}
                >
                  {t("tag.delete")}
                </button>
              </span>
            </li>
          ))}
        </ul>
      )}

      {creating && (
        <TagDialog
          repoPath={repoPath}
          onClose={() => setCreating(false)}
          onCreated={(next) => onChanged(next)}
          onMessage={onMessage}
        />
      )}

      {pendingDelete && (
        <div className="modal-mask" role="dialog" aria-modal="true">
          <div className="modal">
            <h3>{t("tag.deleteTitle")}</h3>
            <p className="modal-lede">
              {t("tag.deleteConfirm", { name: pendingDelete.name })}
            </p>
            <div className="modal-actions">
              <button
                type="button"
                className="btn"
                onClick={() => setPendingDelete(null)}
                disabled={working}
              >
                {t("tag.cancel")}
              </button>
              <button
                type="button"
                className="btn btn-danger"
                onClick={() => void remove(pendingDelete)}
                disabled={working}
              >
                {t("tag.delete")}
              </button>
            </div>
          </div>
        </div>
      )}
    </section>
  );
}
