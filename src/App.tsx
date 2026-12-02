import { useCallback, useEffect, useState } from "react";
import BranchDialog, {
  type BranchDialogMode,
  type BranchDialogResult,
} from "./components/BranchDialog";
import BranchSidebar from "./components/BranchSidebar";
import LocaleSwitch from "./components/LocaleSwitch";
import { t, useLocale, type MessageKey } from "./i18n";
import { localizeError } from "./lib/errors";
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

/**
 * Toasts keep the message key instead of the rendered string, so switching the
 * locale re-renders a visible toast in the new language.
 */
interface Toast {
  kind: "ok" | "error";
  messageKey: MessageKey;
  params?: Record<string, string | number>;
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
    /* storage unavailable: never block the main flow for it */
  }
  return list;
}

/**
 * Relative timestamp for the latest commit.
 * Delegates to Intl.RelativeTimeFormat so plural rules and word order stay
 * correct in every locale instead of hand-built "N minutes ago" strings.
 */
function formatRelative(seconds: number, locale: string): string {
  const diff = Math.round(Date.now() / 1000 - seconds);
  const abs = Math.abs(diff);
  if (abs < 60) return t("time.justNow");

  const formatter = new Intl.RelativeTimeFormat(locale, { numeric: "auto" });
  if (abs < 3600) return formatter.format(-Math.floor(abs / 60), "minute");
  if (abs < 86400) return formatter.format(-Math.floor(abs / 3600), "hour");
  if (abs < 86400 * 30) return formatter.format(-Math.floor(abs / 86400), "day");
  return new Date(seconds * 1000).toLocaleDateString(locale);
}

function doneToast(
  dialog: DialogState,
  result: BranchDialogResult,
): Pick<Toast, "messageKey" | "params"> {
  switch (dialog.mode) {
    case "create":
      return {
        messageKey: result.checkout ? "toast.createdCheckedOut" : "toast.created",
        params: { name: result.name },
      };
    case "rename":
      return { messageKey: "toast.renamed", params: { name: result.name } };
    default:
      return {
        messageKey: "toast.deleted",
        params: { name: dialog.target ?? "" },
      };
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
  // Subscribing here re-renders the whole tree on a locale switch; every child
  // calls t() during render, so one subscription is enough.
  const locale = useLocale();

  // Probe the git runtime once at startup: it decides whether writes are enabled.
  useEffect(() => {
    if (!inTauri) return;
    let alive = true;
    gitDetect()
      .then((env) => {
        if (alive) setGitEnv(env);
      })
      .catch(() => {
        // No git found is a normal state: the sidebar shows "git not found"
        // instead of blocking startup.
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

      // A stale path or a non-repository: drop it from the recent list so the
      // user does not keep clicking the same broken entry.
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
      const dir = await pickRepoDir(t("welcome.pickerTitle"));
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
        // Switching changes HEAD and the working tree, so refetch the whole
        // snapshot instead of patching fields locally.
        setRepo(await openRepo(repo.path));
        setToast({ kind: "ok", messageKey: "toast.switched", params: { name } });
      } catch (err) {
        setToast({
          kind: "error",
          messageKey: "toast.switchFailed",
          error: toIpcError(err),
        });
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
        setToast({ kind: "ok", ...doneToast(dialog, result) });
      } catch (err) {
        // Keep the error in the dialog: an invalid name / duplicate / unmerged
        // branch is fixed by editing a field and retrying.
        setDialogError(toIpcError(err));
      } finally {
        setBusy(false);
      }
    },
    [repo, dialog, busy],
  );

  const openErrorText = openError ? localizeError(openError) : null;
  const toastErrorText = toast?.error ? localizeError(toast.error) : null;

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
            {repo ? repo.path : t("app.tagline")}
          </p>
        </div>

        {/* Right-hand cluster: keeps the open button, the runtime badge and the
            locale switcher aligned regardless of which of them is visible. */}
        <div className="brand-actions">
          {repo && (
            <button
              type="button"
              className="btn btn-ghost"
              onClick={pickAndOpen}
              disabled={busy}
            >
              {t("app.openAnotherRepo")}
            </button>
          )}

          <span className={`badge ${inTauri ? "badge-live" : "badge-idle"}`}>
            {inTauri ? t("app.badgeTauri") : t("app.badgeBrowser")}
          </span>

          <LocaleSwitch />
        </div>
      </header>

      {!inTauri && (
        <p className="note">
          {t("app.browserNotePrefix")} <code>npm run tauri dev</code>{" "}
          {t("app.browserNoteSuffix")}
        </p>
      )}

      {openErrorText && (
        <p className="alert">
          <strong>
            {t("error.openFailed")} · {openErrorText.message}
          </strong>
          {openErrorText.detail &&
            openErrorText.detail !== openErrorText.message && (
              <span className="detail">{openErrorText.detail}</span>
            )}
          {openErrorText.hint && (
            <span className="hint">{openErrorText.hint}</span>
          )}
        </p>
      )}

      {toast && (
        <p className={`alert ${toast.kind === "ok" ? "alert-ok" : ""}`}>
          <strong>
            {t(toast.messageKey, toast.params)}
            {toastErrorText && ` · ${toastErrorText.message}`}
          </strong>
          {toastErrorText?.detail &&
            toastErrorText.detail !== toastErrorText.message && (
              <span className="detail">{toastErrorText.detail}</span>
            )}
          {toastErrorText?.hint && (
            <span className="hint">{toastErrorText.hint}</span>
          )}
          <button
            type="button"
            className="alert-close"
            onClick={() => setToast(null)}
            aria-label={t("toast.close")}
          >
            ×
          </button>
        </p>
      )}

      {!repo ? (
        <section className="panel welcome">
          <h2>{t("welcome.title")}</h2>
          <p className="lede">
            {t("welcome.ledePrefix")} <code>.git</code>
            {t("welcome.ledeSuffix")}
          </p>
          <button
            type="button"
            className="btn btn-primary"
            onClick={pickAndOpen}
            disabled={busy || !inTauri}
          >
            {busy ? t("welcome.opening") : t("welcome.open")}
          </button>

          {recent.length > 0 && (
            <div className="recent">
              <h3>{t("welcome.recent")}</h3>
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
                  {repo.isBare ? t("repo.bare") : t("repo.worktree")}
                </span>
              </div>

              <dl className="meta">
                <div>
                  <dt>{t("repo.currentBranch")}</dt>
                  <dd>
                    {repo.headBranch ??
                      (repo.isEmpty ? t("repo.empty") : t("repo.detached"))}
                  </dd>
                </div>
                <div>
                  <dt>{t("repo.head")}</dt>
                  <dd>{repo.headShort ?? "—"}</dd>
                </div>
                <div>
                  <dt>{t("repo.upstream")}</dt>
                  <dd>
                    {repo.upstream ?? t("repo.upstreamUnset")}
                    {repo.upstream && (
                      <span className="track">
                        {repo.ahead > 0 && ` ↑${repo.ahead}`}
                        {repo.behind > 0 && ` ↓${repo.behind}`}
                        {repo.ahead === 0 &&
                          repo.behind === 0 &&
                          ` ${t("repo.synced")}`}
                      </span>
                    )}
                  </dd>
                </div>
                <div>
                  <dt>{t("repo.lastCommit")}</dt>
                  <dd>
                    {repo.headTime
                      ? formatRelative(repo.headTime, locale)
                      : "—"}
                  </dd>
                </div>
              </dl>

              {repo.headSummary && (
                <p className="commit-summary">{repo.headSummary}</p>
              )}
            </section>

            <section className="panel">
              <h2>{t("repo.worktreeSection")}</h2>
              <div className="stats">
                <div className={`stat ${repo.status.staged > 0 ? "on" : ""}`}>
                  <span className="stat-num">{repo.status.staged}</span>
                  <span className="stat-label">{t("repo.staged")}</span>
                </div>
                <div
                  className={`stat ${repo.status.unstaged > 0 ? "on warn" : ""}`}
                >
                  <span className="stat-num">{repo.status.unstaged}</span>
                  <span className="stat-label">{t("repo.unstaged")}</span>
                </div>
                <div
                  className={`stat ${repo.status.untracked > 0 ? "on warn" : ""}`}
                >
                  <span className="stat-num">{repo.status.untracked}</span>
                  <span className="stat-label">{t("repo.untracked")}</span>
                </div>
                <div
                  className={`stat ${repo.status.conflicted > 0 ? "on danger" : ""}`}
                >
                  <span className="stat-num">{repo.status.conflicted}</span>
                  <span className="stat-label">{t("repo.conflicted")}</span>
                </div>
              </div>

              <dl className="meta tight">
                <div>
                  <dt>{t("repo.localBranches")}</dt>
                  <dd>{repo.branchCount}</dd>
                </div>
                <div>
                  <dt>{t("repo.tags")}</dt>
                  <dd>{repo.tagCount}</dd>
                </div>
                <div>
                  <dt>{t("repo.remotes")}</dt>
                  <dd>{repo.remotes.length}</dd>
                </div>
                <div>
                  <dt>{t("repo.type")}</dt>
                  <dd>{repo.isBare ? t("repo.bare") : t("repo.worktree")}</dd>
                </div>
              </dl>

              {repo.remotes.length > 0 && (
                <ul className="remotes">
                  {repo.remotes.map((remote) => (
                    <li key={remote.name}>
                      <span className="remote-name">{remote.name}</span>
                      <span className="remote-url">
                        {remote.url || t("repo.noRemoteUrl")}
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
        <span>{t("app.footerStage")}</span>
        <span className="ver">{t("app.footerNext")}</span>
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
