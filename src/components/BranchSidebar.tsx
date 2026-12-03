import type { ReactNode } from "react";

import { t, useLocale } from "../i18n";
import type { BranchList, GitEnv } from "../lib/ipc";

interface Props {
  branches: BranchList | null;
  gitEnv: GitEnv | null;
  busy: boolean;
  onCreate: () => void;
  onSwitch: (name: string) => void;
  /** Merges the named branch into the current one */
  onMerge: (name: string) => void;
  /** Replays the current branch onto the named one */
  onRebase: (name: string) => void;
  onRename: (name: string) => void;
  onDelete: (name: string) => void;
  /** Extra sections (stashes, tags) rendered below the branch list */
  children?: ReactNode;
}

function BranchGlyph({ head }: { head: boolean }) {
  return (
    <svg viewBox="0 0 16 16" width="14" height="14" aria-hidden="true">
      <circle
        cx="4.5"
        cy="3.6"
        r="1.8"
        fill="none"
        stroke="currentColor"
        strokeWidth="1.3"
      />
      <circle
        cx="4.5"
        cy="12.4"
        r="1.8"
        fill={head ? "currentColor" : "none"}
        stroke="currentColor"
        strokeWidth="1.3"
      />
      <circle
        cx="11.5"
        cy="6.4"
        r="1.8"
        fill="none"
        stroke="currentColor"
        strokeWidth="1.3"
      />
      <path
        d="M4.5 5.4v5.2M11.5 8.2c0 2-1.6 2.6-3.4 3.2"
        fill="none"
        stroke="currentColor"
        strokeWidth="1.3"
        strokeLinecap="round"
      />
    </svg>
  );
}

function Pencil() {
  return (
    <svg viewBox="0 0 16 16" width="13" height="13" aria-hidden="true">
      <path
        d="M10.8 2.6 13.4 5.2 6 12.6l-3.2.6.6-3.2z"
        fill="none"
        stroke="currentColor"
        strokeWidth="1.3"
        strokeLinejoin="round"
      />
    </svg>
  );
}

function Trash() {
  return (
    <svg viewBox="0 0 16 16" width="13" height="13" aria-hidden="true">
      <path
        d="M3 4.6h10M6.2 4.6V3.2h3.6v1.4M4.4 4.6l.6 8.2h6l.6-8.2"
        fill="none"
        stroke="currentColor"
        strokeWidth="1.3"
        strokeLinejoin="round"
      />
    </svg>
  );
}

function MergeGlyph() {
  return (
    <svg viewBox="0 0 16 16" width="13" height="13" aria-hidden="true">
      <path
        d="M4 3.2v5.4a3.6 3.6 0 0 0 3.6 3.6h3.8"
        fill="none"
        stroke="currentColor"
        strokeWidth="1.3"
        strokeLinecap="round"
      />
      <path
        d="M9.6 10 12 12.2l-2.4 2.1"
        fill="none"
        stroke="currentColor"
        strokeWidth="1.3"
        strokeLinecap="round"
        strokeLinejoin="round"
      />
      <circle cx="4" cy="2.4" r="1.5" fill="currentColor" />
    </svg>
  );
}

function RebaseGlyph() {
  return (
    <svg viewBox="0 0 16 16" width="13" height="13" aria-hidden="true">
      <path
        d="M4 13V7.6A3.6 3.6 0 0 1 7.6 4h3.8"
        fill="none"
        stroke="currentColor"
        strokeWidth="1.3"
        strokeLinecap="round"
      />
      <path
        d="M9.6 1.9 12 4.1 9.6 6.2"
        fill="none"
        stroke="currentColor"
        strokeWidth="1.3"
        strokeLinecap="round"
        strokeLinejoin="round"
      />
      <circle cx="4" cy="14" r="1.5" fill="currentColor" />
    </svg>
  );
}

function trackingLabel(ahead: number, behind: number): string {
  if (ahead === 0 && behind === 0) return t("branch.synced");
  const parts: string[] = [];
  if (ahead > 0) parts.push(`↑${ahead}`);
  if (behind > 0) parts.push(`↓${behind}`);
  return parts.join(" ");
}

export default function BranchSidebar({
  branches,
  gitEnv,
  busy,
  onCreate,
  onSwitch,
  onMerge,
  onRebase,
  onRename,
  onDelete,
  children,
}: Props) {
  // Subscribe to locale changes so titles and aria-labels re-render.
  useLocale();

  const canWrite = gitEnv?.meetsMinimum ?? false;
  const list = branches?.local ?? [];

  return (
    <aside className="sidebar">
      <div className="sidebar-head">
        <h2>
          {t("branch.section")}
          {list.length > 0 && <span className="count">{list.length}</span>}
        </h2>
        <button
          type="button"
          className="icon-btn"
          onClick={onCreate}
          disabled={busy || !canWrite}
          title={canWrite ? t("branch.create") : t("branch.writeDisabled")}
          aria-label={t("branch.create")}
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

      <div className="sidebar-scroll">
        {list.length === 0 ? (
          <p className="sidebar-empty">
            {branches ? t("branch.empty") : t("branch.loading")}
          </p>
        ) : (
          <ul className="branch-list">
          {list.map((branch) => {
            const isHead = branch.isHead;
            const meta = branch.upstream
              ? trackingLabel(branch.ahead, branch.behind)
              : (branch.tipShort ?? "—");

            return (
              <li key={branch.name} className={`branch${isHead ? " is-head" : ""}`}>
                <button
                  type="button"
                  className="branch-main"
                  onClick={() => onSwitch(branch.name)}
                  disabled={busy || isHead || !canWrite}
                  title={
                    isHead
                      ? t("branch.current")
                      : canWrite
                        ? t("branch.switchTo", { name: branch.name })
                        : t("branch.writeDisabled")
                  }
                >
                  <span className="branch-icon">
                    <BranchGlyph head={isHead} />
                  </span>
                  <span className="branch-text">
                    <span className="branch-name">{branch.name}</span>
                    <span className="branch-meta">
                      {meta}
                      {branch.tipSummary && (
                        <span className="branch-tip"> · {branch.tipSummary}</span>
                      )}
                    </span>
                  </span>
                </button>

                <span className="branch-actions">
                  <button
                    type="button"
                    className="icon-btn"
                    onClick={() => onMerge(branch.name)}
                    disabled={busy || isHead || !canWrite}
                    title={
                      isHead
                        ? t("branch.cannotMergeSelf")
                        : t("branch.merge", { name: branch.name })
                    }
                    aria-label={t("branch.merge", { name: branch.name })}
                  >
                    <MergeGlyph />
                  </button>
                  <button
                    type="button"
                    className="icon-btn"
                    onClick={() => onRebase(branch.name)}
                    disabled={busy || isHead || !canWrite}
                    title={
                      isHead
                        ? t("branch.cannotRebaseSelf")
                        : t("branch.rebaseOnto", { name: branch.name })
                    }
                    aria-label={t("branch.rebaseOnto", { name: branch.name })}
                  >
                    <RebaseGlyph />
                  </button>
                  <button
                    type="button"
                    className="icon-btn"
                    onClick={() => onRename(branch.name)}
                    disabled={busy || !canWrite}
                    title={t("branch.rename", { name: branch.name })}
                    aria-label={t("branch.rename", { name: branch.name })}
                  >
                    <Pencil />
                  </button>
                  <button
                    type="button"
                    className="icon-btn danger"
                    onClick={() => onDelete(branch.name)}
                    disabled={busy || isHead || !canWrite}
                    title={
                      isHead
                        ? t("branch.cannotDeleteCurrent")
                        : t("branch.delete", { name: branch.name })
                    }
                    aria-label={t("branch.delete", { name: branch.name })}
                  >
                    <Trash />
                  </button>
                </span>
              </li>
            );
          })}
        </ul>
        )}

        {children}
      </div>

      <div className="sidebar-foot">
        {gitEnv ? (
          <span
            className={gitEnv.meetsMinimum ? "git-env" : "git-env git-env-warn"}
            title={`${gitEnv.path}${
              gitEnv.meetsMinimum ? "" : ` (${t("git.belowMinimum")})`
            }`}
          >
            git {gitEnv.version}
            {!gitEnv.meetsMinimum && ` · ${t("git.readonly")}`}
          </span>
        ) : (
          <span className="git-env git-env-warn">{t("git.undetected")}</span>
        )}
      </div>
    </aside>
  );
}
