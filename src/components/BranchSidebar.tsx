import type { BranchList, GitEnv } from "../lib/ipc";

interface Props {
  branches: BranchList | null;
  gitEnv: GitEnv | null;
  busy: boolean;
  onCreate: () => void;
  onSwitch: (name: string) => void;
  onRename: (name: string) => void;
  onDelete: (name: string) => void;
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

function trackingLabel(ahead: number, behind: number): string {
  if (ahead === 0 && behind === 0) return "已同步";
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
  onRename,
  onDelete,
}: Props) {
  const canWrite = gitEnv?.meetsMinimum ?? false;
  const list = branches?.local ?? [];

  return (
    <aside className="sidebar">
      <div className="sidebar-head">
        <h2>
          分支
          {list.length > 0 && <span className="count">{list.length}</span>}
        </h2>
        <button
          type="button"
          className="icon-btn"
          onClick={onCreate}
          disabled={busy || !canWrite}
          title={canWrite ? "新建分支" : "git 不可用或版本过低"}
          aria-label="新建分支"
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
          {branches ? "没有本地分支（空仓库）" : "读取中…"}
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
                      ? "当前分支"
                      : canWrite
                        ? `切换到 ${branch.name}`
                        : "git 不可用或版本过低"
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
                    onClick={() => onRename(branch.name)}
                    disabled={busy || !canWrite}
                    title={`重命名 ${branch.name}`}
                    aria-label={`重命名 ${branch.name}`}
                  >
                    <Pencil />
                  </button>
                  <button
                    type="button"
                    className="icon-btn danger"
                    onClick={() => onDelete(branch.name)}
                    disabled={busy || isHead || !canWrite}
                    title={
                      isHead ? "不能删除当前分支" : `删除 ${branch.name}`
                    }
                    aria-label={`删除 ${branch.name}`}
                  >
                    <Trash />
                  </button>
                </span>
              </li>
            );
          })}
        </ul>
      )}

      <div className="sidebar-foot">
        {gitEnv ? (
          <span
            className={gitEnv.meetsMinimum ? "git-env" : "git-env git-env-warn"}
            title={`${gitEnv.path}${gitEnv.meetsMinimum ? "" : "（低于 2.30，写操作已禁用）"}`}
          >
            git {gitEnv.version}
            {!gitEnv.meetsMinimum && " · 只读"}
          </span>
        ) : (
          <span className="git-env git-env-warn">未检测到 git</span>
        )}
      </div>
    </aside>
  );
}
