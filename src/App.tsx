import { useCallback, useEffect, useState } from "react";
import BranchDialog, {
  type BranchDialogMode,
  type BranchDialogResult,
} from "./components/BranchDialog";
import BranchSidebar from "./components/BranchSidebar";
import {
  branchCreate,
  branchDelete,
  branchList,
  branchRename,
  branchSwitch,
  gitDetect,
  isTauri,
  openRepo,
  pickRepoDir,
  toIpcError,
  type BranchList,
  type GitEnv,
  type IpcError,
  type RepoInfo,
} from "./lib/ipc";

const RECENT_KEY = "gitfrost.recentRepos";
const RECENT_LIMIT = 8;

interface RecentEntry {
  path: string;
  name: string;
  openedAt: number;
}

interface Toast {
  kind: "ok" | "error";
  text: string;
  error?: IpcError;
}

interface DialogState {
  mode: BranchDialogMode;
  target: string | null;
}

function loadRecent(): RecentEntry[] {
  try {
    const raw = localStorage.getItem(RECENT_KEY);
    if (!raw) return [];
    const parsed: unknown = JSON.parse(raw);
    if (!Array.isArray(parsed)) return [];
    return parsed.slice(0, RECENT_LIMIT) as RecentEntry[];
  } catch {
    return [];
  }
}

function saveRecent(list: RecentEntry[]): RecentEntry[] {
  try {
    localStorage.setItem(RECENT_KEY, JSON.stringify(list));
  } catch {
    /* 存储不可用时不阻断主流程 */
  }
  return list;
}

function formatRelative(seconds: number): string {
  const diff = Date.now() / 1000 - seconds;
  if (diff < 60) return "刚刚";
  if (diff < 3600) return `${Math.floor(diff / 60)} 分钟前`;
  if (diff < 86400) return `${Math.floor(diff / 3600)} 小时前`;
  if (diff < 86400 * 30) return `${Math.floor(diff / 86400)} 天前`;
  return new Date(seconds * 1000).toLocaleDateString("zh-CN");
}

function doneText(dialog: DialogState, result: BranchDialogResult): string {
  switch (dialog.mode) {
    case "create":
      return `已创建分支 ${result.name}${result.checkout ? " 并切换" : ""}`;
    case "rename":
      return `已重命名为 ${result.name}`;
    default:
      return `已删除分支 ${dialog.target ?? ""}`;
  }
}

export default function App() {
  const [repo, setRepo] = useState<RepoInfo | null>(null);
  const [branches, setBranches] = useState<BranchList | null>(null);
  const [gitEnv, setGitEnv] = useState<GitEnv | null>(null);
  const [recent, setRecent] = useState<RecentEntry[]>(loadRecent);
  const [busy, setBusy] = useState(false);
  const [toast, setToast] = useState<Toast | null>(null);
  const [openError, setOpenError] = useState<IpcError | null>(null);
  const [dialog, setDialog] = useState<DialogState | null>(null);
  const [dialogError, setDialogError] = useState<IpcError | null>(null);
  const inTauri = isTauri();

  // git 环境只在启动时探测一次：写操作禁用与否由它决定
  useEffect(() => {
    if (!inTauri) return;
    let alive = true;
    gitDetect()
      .then((env) => {
        if (alive) setGitEnv(env);
      })
      .catch(() => {
        // 探不到就是探不到，侧栏会显示「未检测到 git」，不打断启动
        if (alive) setGitEnv(null);
      });
    return () => {
      alive = false;
    };
  }, [inTauri]);

  const openPath = useCallback(async (path: string) => {
    setBusy(true);
    setOpenError(null);
    setToast(null);
    try {
      const [info, list] = await Promise.all([openRepo(path), branchList(path)]);
      setRepo(info);
      setBranches(list);

      const entry: RecentEntry = {
        path: info.path,
        name: info.name,
        openedAt: Date.now(),
      };
      setRecent((prev) =>
        saveRecent(
          [entry, ...prev.filter((item) => item.path !== entry.path)].slice(
            0,
            RECENT_LIMIT,
          ),
        ),
      );
    } catch (err) {
      const ipcError = toIpcError(err);
      setOpenError(ipcError);

      // 路径已失效或不是仓库：从最近列表剔除，别让用户反复点同一个坏项
      if (ipcError.code === "notFound" || ipcError.code === "notARepo") {
        setRecent((prev) =>
          saveRecent(prev.filter((item) => item.path !== path)),
        );
      }
    } finally {
      setBusy(false);
    }
  }, []);

  const pickAndOpen = useCallback(async () => {
    try {
      const dir = await pickRepoDir();
      if (dir) await openPath(dir);
    } catch (err) {
      setOpenError(toIpcError(err));
    }
  }, [openPath]);

  const handleSwitch = useCallback(
    async (name: string) => {
      if (!repo || busy) return;
      setBusy(true);
      setToast(null);
      try {
        const list = await branchSwitch(repo.path, name);
        setBranches(list);
        // 切分支会改变 HEAD 与工作区，重新取整份快照而不是局部改
        setRepo(await openRepo(repo.path));
        setToast({ kind: "ok", text: `已切换到 ${name}` });
      } catch (err) {
        setToast({ kind: "error", text: "切换分支失败", error: toIpcError(err) });
      } finally {
        setBusy(false);
      }
    },
    [repo, busy],
  );

  const openDialog = useCallback((mode: BranchDialogMode, target?: string) => {
    setDialogError(null);
    setDialog({ mode, target: target ?? null });
  }, []);

  const submitDialog = useCallback(
    async (result: BranchDialogResult) => {
      if (!repo || !dialog || busy) return;
      setBusy(true);
      setDialogError(null);
      try {
        let list: BranchList;
        if (dialog.mode === "create") {
          list = await branchCreate(
            repo.path,
            result.name,
            result.startPoint,
            result.checkout,
          );
        } else if (dialog.mode === "rename") {
          list = await branchRename(repo.path, dialog.target ?? "", result.name);
        } else {
          list = await branchDelete(repo.path, dialog.target ?? "", result.force);
        }

        setBranches(list);
        setRepo(await openRepo(repo.path));
        setDialog(null);
        setToast({ kind: "ok", text: doneText(dialog, result) });
      } catch (err) {
        // 错误留在弹窗里：分支名非法 / 重名 / 未合入，用户改一下就能重试
        setDialogError(toIpcError(err));
      } finally {
        setBusy(false);
      }
    },
    [repo, dialog, busy],
  );

  return (
    <main className={`shell${repo ? " shell-repo" : ""}`}>
      <div className="glow" aria-hidden="true" />

      <header className="brand">
        <div className="mark" aria-hidden="true">
          <svg viewBox="0 0 32 32" width="30" height="30">
            <path
              d="M16 2.5 27.7 9v14L16 29.5 4.3 23V9z"
              fill="none"
              stroke="currentColor"
              strokeWidth="1.6"
              strokeLinejoin="round"
            />
            <path
              d="M16 9.5v13M10.5 12.8 16 16l5.5-3.2"
              fill="none"
              stroke="currentColor"
              strokeWidth="1.6"
              strokeLinecap="round"
            />
          </svg>
        </div>
        <div className="brand-text">
          <h1>GitFrost</h1>
          <p className="tagline" title={repo?.path}>
            {repo ? repo.path : "跨平台 Git 桌面客户端"}
          </p>
        </div>

        {repo && (
          <button
            type="button"
            className="btn btn-ghost"
            onClick={pickAndOpen}
            disabled={busy}
          >
            打开其它仓库
          </button>
        )}

        <span className={`badge ${inTauri ? "badge-live" : "badge-idle"}`}>
          {inTauri ? "Tauri 容器" : "浏览器模式"}
        </span>
      </header>

      {!inTauri && (
        <p className="note">
          当前是纯浏览器预览，文件选择器与 Rust 命令不可用。请用{" "}
          <code>npm run tauri dev</code> 启动桌面程序。
        </p>
      )}

      {openError && (
        <p className="alert">
          <strong>打开失败 · {openError.code}</strong>
          <span>{openError.message}</span>
          {openError.hint && <span className="hint">{openError.hint}</span>}
        </p>
      )}

      {toast && (
        <p className={`alert ${toast.kind === "ok" ? "alert-ok" : ""}`}>
          <strong>
            {toast.text}
            {toast.error && ` · ${toast.error.code}`}
          </strong>
          {toast.error && <span>{toast.error.message}</span>}
          {toast.error?.hint && (
            <span className="hint">{toast.error.hint}</span>
          )}
          <button
            type="button"
            className="alert-close"
            onClick={() => setToast(null)}
            aria-label="关闭提示"
          >
            ×
          </button>
        </p>
      )}

      {!repo ? (
        <section className="panel welcome">
          <h2>打开仓库</h2>
          <p className="lede">
            选择一个 Git 仓库目录，或仓库内的任意子目录 —— GitFrost 会自动向上定位{" "}
            <code>.git</code>。
          </p>
          <button
            type="button"
            className="btn btn-primary"
            onClick={pickAndOpen}
            disabled={busy || !inTauri}
          >
            {busy ? "读取中…" : "打开仓库目录"}
          </button>

          {recent.length > 0 && (
            <div className="recent">
              <h3>最近打开</h3>
              <ul>
                {recent.map((item) => (
                  <li key={item.path}>
                    <button
                      type="button"
                      className="recent-item"
                      onClick={() => openPath(item.path)}
                      disabled={busy}
                      title={item.path}
                    >
                      <span className="recent-name">{item.name}</span>
                      <span className="recent-path">{item.path}</span>
                    </button>
                  </li>
                ))}
              </ul>
            </div>
          )}
        </section>
      ) : (
        <div className="workspace">
          <BranchSidebar
            branches={branches}
            gitEnv={gitEnv}
            busy={busy}
            onCreate={() => openDialog("create")}
            onSwitch={handleSwitch}
            onRename={(name) => openDialog("rename", name)}
            onDelete={(name) => openDialog("delete", name)}
          />

          <div className="content">
            <section className="panel">
              <div className="repo-head">
                <div>
                  <h2 className="repo-name">{repo.name}</h2>
                  <p className="repo-path">{repo.path}</p>
                </div>
                <span className="pill">
                  {repo.isBare ? "裸仓库" : "工作区"}
                </span>
              </div>

              <dl className="meta">
                <div>
                  <dt>当前分支</dt>
                  <dd>
                    {repo.headBranch ?? (repo.isEmpty ? "空仓库" : "游离 HEAD")}
                  </dd>
                </div>
                <div>
                  <dt>HEAD</dt>
                  <dd>{repo.headShort ?? "—"}</dd>
                </div>
                <div>
                  <dt>上游</dt>
                  <dd>
                    {repo.upstream ?? "未设置"}
                    {repo.upstream && (
                      <span className="track">
                        {repo.ahead > 0 && ` ↑${repo.ahead}`}
                        {repo.behind > 0 && ` ↓${repo.behind}`}
                        {repo.ahead === 0 && repo.behind === 0 && " 已同步"}
                      </span>
                    )}
                  </dd>
                </div>
                <div>
                  <dt>最近提交</dt>
                  <dd>{repo.headTime ? formatRelative(repo.headTime) : "—"}</dd>
                </div>
              </dl>

              {repo.headSummary && (
                <p className="commit-summary">{repo.headSummary}</p>
              )}
            </section>

            <section className="panel">
              <h2>工作区状态</h2>
              <div className="stats">
                <div className={`stat ${repo.status.staged > 0 ? "on" : ""}`}>
                  <span className="stat-num">{repo.status.staged}</span>
                  <span className="stat-label">已暂存</span>
                </div>
                <div
                  className={`stat ${repo.status.unstaged > 0 ? "on warn" : ""}`}
                >
                  <span className="stat-num">{repo.status.unstaged}</span>
                  <span className="stat-label">未暂存</span>
                </div>
                <div
                  className={`stat ${repo.status.untracked > 0 ? "on warn" : ""}`}
                >
                  <span className="stat-num">{repo.status.untracked}</span>
                  <span className="stat-label">未跟踪</span>
                </div>
                <div
                  className={`stat ${repo.status.conflicted > 0 ? "on danger" : ""}`}
                >
                  <span className="stat-num">{repo.status.conflicted}</span>
                  <span className="stat-label">冲突</span>
                </div>
              </div>

              <dl className="meta tight">
                <div>
                  <dt>本地分支</dt>
                  <dd>{repo.branchCount}</dd>
                </div>
                <div>
                  <dt>标签</dt>
                  <dd>{repo.tagCount}</dd>
                </div>
                <div>
                  <dt>远端</dt>
                  <dd>{repo.remotes.length}</dd>
                </div>
                <div>
                  <dt>类型</dt>
                  <dd>{repo.isBare ? "裸仓库" : "工作区"}</dd>
                </div>
              </dl>

              {repo.remotes.length > 0 && (
                <ul className="remotes">
                  {repo.remotes.map((remote) => (
                    <li key={remote.name}>
                      <span className="remote-name">{remote.name}</span>
                      <span className="remote-url">
                        {remote.url || "（无 URL）"}
                      </span>
                    </li>
                  ))}
                </ul>
              )}
            </section>
          </div>
        </div>
      )}

      <footer className="foot">
        <span>P0 · 已实现：仓库打开 · 分支侧栏（切换 / 新建 / 重命名 / 删除）</span>
        <span className="ver">下一步：commit 图</span>
      </footer>

      {dialog && (
        <BranchDialog
          mode={dialog.mode}
          target={dialog.target}
          currentBranch={repo?.headBranch ?? null}
          busy={busy}
          error={dialogError}
          onCancel={() => {
            if (!busy) {
              setDialog(null);
              setDialogError(null);
            }
          }}
          onSubmit={submitDialog}
        />
      )}
    </main>
  );
}
