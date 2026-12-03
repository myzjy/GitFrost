import { useCallback, useEffect, useRef, useState } from "react";
import BranchDialog, {
  type BranchDialogMode,
  type BranchDialogResult,
} from "./components/BranchDialog";
import BlamePanel from "./components/BlamePanel";
import BranchSidebar from "./components/BranchSidebar";
import ChangesPanel from "./components/ChangesPanel";
import CloneDialog from "./components/CloneDialog";
import CommitBox from "./components/CommitBox";
import CommitGraph from "./components/CommitGraph";
import ConflictPanel from "./components/ConflictPanel";
import DiffPanel from "./components/DiffPanel";
import LocaleSwitch from "./components/LocaleSwitch";
import OperationBanner from "./components/OperationBanner";
import RebaseDialog from "./components/RebaseDialog";
import SettingsDialog from "./components/SettingsDialog";
import StashPanel from "./components/StashPanel";
import SyncBar from "./components/SyncBar";
import TagPanel from "./components/TagPanel";
import { t, useLocale, type MessageKey } from "./i18n";
import { localizeError } from "./lib/errors";
import { formatRelative } from "./lib/time";
import {
  branchCreate,
  branchDelete,
  branchList,
  branchRename,
  branchSwitch,
  cherryPick,
  commitGraphStatus,
  commitGraphWrite,
  gitDetect,
  isTauri,
  mergeStart,
  onSyncProgress,
  openRepo,
  operationAbort,
  operationContinue,
  operationRead,
  operationSkip,
  pickRepoDir,
  rebaseInteractive,
  rebaseStart,
  remoteFetch,
  remotePull,
  remotePush,
  stageHunk,
  stagePaths,
  stashList,
  statusRead,
  syncCancel,
  tagList,
  toIpcError,
  unstageHunk,
  unstagePaths,
  type BranchList,
  type CommitGraphStatus,
  type CommitResult,
  type FileStatus,
  type GitEnv,
  type IpcError,
  type OperationOutcome,
  type OperationState,
  type RebaseStep,
  type RepoInfo,
  type StashList,
  type SyncKind,
  type SyncReport,
  type TagList,
  type WorktreeStatus,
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

/** Human-readable file size for the commit-graph line. */
function formatSize(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  const kb = bytes / 1024;
  if (kb < 1024) return `${kb.toFixed(1)} KB`;
  return `${(kb / 1024).toFixed(2)} MB`;
}

function saveRecent(list: RecentEntry[]): RecentEntry[] {
  try {
    localStorage.setItem(RECENT_KEY, JSON.stringify(list));
  } catch {
    /* storage unavailable: never block the main flow for it */
  }
  return list;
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

/** Success message for each remote operation. */
const SYNC_DONE: Record<SyncKind, MessageKey> = {
  fetch: "toast.fetched",
  pull: "toast.pulled",
  push: "toast.pushed",
};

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
  // Changes panel snapshot plus the row currently open in the diff panel.
  const [worktree, setWorktree] = useState<WorktreeStatus | null>(null);
  const [selection, setSelection] = useState<{
    path: string;
    staged: boolean;
  } | null>(null);
  // File open in the blame view. Blaming is a read, so it keeps its own slot
  // instead of replacing the selection: closing blame returns to the same diff.
  const [blame, setBlame] = useState<string | null>(null);
  // Bumped after a write so the diff panel refetches the same selection.
  const [diffToken, setDiffToken] = useState(0);
  // Bumped after a commit or a sync so the history graph refetches.
  const [graphToken, setGraphToken] = useState(0);
  const [settingsOpen, setSettingsOpen] = useState(false);
  const [cloneOpen, setCloneOpen] = useState(false);
  // Stashes and tags: secondary panels, loaded alongside the branches.
  const [stashes, setStashes] = useState<StashList | null>(null);
  const [tags, setTags] = useState<TagList | null>(null);
  // The commit-graph on disk, which decides how fast history paging is.
  const [commitGraph, setCommitGraph] = useState<CommitGraphStatus | null>(null);
  // The open repository, readable from async callbacks that outlive a switch.
  const repoPathRef = useRef<string | null>(null);
  const [graphBusy, setGraphBusy] = useState(false);
  // The half-finished operation, if any: drives the banner and the guards.
  const [operation, setOperation] = useState<OperationState | null>(null);
  // Interactive rebase: the commit the branch is replayed onto, plus the last
  // submit failure (kept in the dialog so the arranged rows survive a retry).
  const [rebaseFrom, setRebaseFrom] = useState<{
    oid: string;
    shortOid: string;
  } | null>(null);
  const [rebaseError, setRebaseError] = useState<IpcError | null>(null);
  // Remote sync: which operation runs, the latest streamed line, and the report
  // of the previous run (kept until the next one starts).
  const [runningKind, setRunningKind] = useState<SyncKind | null>(null);
  const [progress, setProgress] = useState<string | null>(null);
  const [syncReport, setSyncReport] = useState<SyncReport | null>(null);
  // The task id lives in a ref: the progress listener must see the current one
  // without resubscribing on every render.
  const syncTaskRef = useRef<string | null>(null);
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

  // Streamed sync progress. One listener for the whole app: every event carries
  // its task id, and only the task this window started is rendered.
  useEffect(() => {
    if (!inTauri) return;
    let alive = true;
    let unlisten: (() => void) | null = null;

    onSyncProgress((event) => {
      if (event.taskId === syncTaskRef.current) setProgress(event.line);
    })
      .then((fn) => {
        if (alive) unlisten = fn;
        else fn();
      })
      .catch(() => {
        // Progress is a nicety: a missing event bridge must not break syncing.
      });

    return () => {
      alive = false;
      unlisten?.();
    };
  }, [inTauri]);

  /**
   * Loads the working tree snapshot into its own state.
   *
   * Deliberately non-fatal: a bare repository has no working tree, and a status
   * failure must not stop the repository from opening.
   */
  useEffect(() => {
    repoPathRef.current = repo?.path ?? null;
  }, [repo]);

  const loadWorktree = useCallback(async (path: string) => {
    try {
      setWorktree(await statusRead(path));
    } catch {
      setWorktree(null);
    }
  }, []);

  /**
   * Loads stashes and tags.
   *
   * Settled rather than awaited one by one: a repository with a broken stash ref
   * should still show its tags, and neither panel is worth failing the open for.
   */
  const loadExtras = useCallback(async (path: string) => {
    const [stashResult, tagResult, graphResult] = await Promise.allSettled([
      stashList(path),
      tagList(path),
      commitGraphStatus(path),
    ]);
    setStashes(stashResult.status === "fulfilled" ? stashResult.value : null);
    setTags(tagResult.status === "fulfilled" ? tagResult.value : null);
    setCommitGraph(
      graphResult.status === "fulfilled" ? graphResult.value : null,
    );
  }, []);

  /**
   * Reads whether an operation is half-finished.
   *
   * Failure is not an error here: a repository that cannot report its state has
   * no banner, which is the same thing the user sees for a clean tree.
   */
  const loadOperation = useCallback(async (path: string) => {
    try {
      setOperation(await operationRead(path));
    } catch {
      setOperation(null);
    }
  }, []);

  const openPath = useCallback(async (path: string) => {
    setBusy(true);
    setOpenError(null);
    setToast(null);
    try {
      const [info, list] = await Promise.all([openRepo(path), branchList(path)]);
      setRepo(info);
      setBranches(list);
      setSelection(null);
      setBlame(null);
      await loadWorktree(info.path);
      await loadExtras(info.path);
      await loadOperation(info.path);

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
  }, [loadWorktree, loadExtras, loadOperation]);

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
        await loadWorktree(repo.path);
        setSelection(null);
        setBlame(null);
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
    [repo, busy, loadWorktree],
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
        // A create + checkout moves HEAD, and any branch operation can shift the
        // index; one snapshot refetch keeps the changes panel honest.
        setRepo(await openRepo(repo.path));
        await loadWorktree(repo.path);
        setSelection(null);
        setBlame(null);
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
    [repo, dialog, busy, loadWorktree],
  );

  /**
   * Replaces the worktree snapshot and mirrors its four counters into the repo
   * snapshot, so the stats panel and the changes list cannot disagree.
   */
  const applyStatus = useCallback((next: WorktreeStatus) => {
    setWorktree(next);
    setRepo((prev) =>
      prev
        ? {
            ...prev,
            status: {
              staged: next.staged,
              unstaged: next.unstaged,
              untracked: next.untracked,
              conflicted: next.conflicted,
            },
          }
        : prev,
    );
  }, []);

  const refreshWorktree = useCallback(async () => {
    if (!repo) return;
    try {
      applyStatus(await statusRead(repo.path));
    } catch (err) {
      setToast({
        kind: "error",
        messageKey: "toast.statusFailed",
        error: toIpcError(err),
      });
    }
  }, [repo, applyStatus]);

  /** Clicking the open row again closes the diff and returns to the graph. */
  const handleSelect = useCallback((file: FileStatus, staged: boolean) => {
    // Selecting a row is a step away from blame: the two views share the content
    // area, and keeping blame open would hide the diff the click asked for.
    setBlame(null);
    setSelection((prev) =>
      prev && prev.path === file.path && prev.staged === staged
        ? null
        : { path: file.path, staged },
    );
  }, []);

  const handleStage = useCallback(
    async (paths: string[]) => {
      if (!repo || paths.length === 0) return;
      setBusy(true);
      try {
        applyStatus(await stagePaths(repo.path, paths));
        setToast({
          kind: "ok",
          messageKey: "toast.staged",
          params: { count: paths.length },
        });
        // The content just moved to the staged side: follow it instead of
        // leaving the user on an empty diff.
        setSelection((prev) =>
          prev && paths.includes(prev.path) ? { ...prev, staged: true } : prev,
        );
        setDiffToken((token) => token + 1);
      } catch (err) {
        setToast({
          kind: "error",
          messageKey: "toast.stageFailed",
          error: toIpcError(err),
        });
      } finally {
        setBusy(false);
      }
    },
    [repo, applyStatus],
  );

  const handleUnstage = useCallback(
    async (paths: string[]) => {
      if (!repo || paths.length === 0) return;
      setBusy(true);
      try {
        applyStatus(await unstagePaths(repo.path, paths));
        setToast({
          kind: "ok",
          messageKey: "toast.unstaged",
          params: { count: paths.length },
        });
        setSelection((prev) =>
          prev && paths.includes(prev.path) ? { ...prev, staged: false } : prev,
        );
        setDiffToken((token) => token + 1);
      } catch (err) {
        setToast({
          kind: "error",
          messageKey: "toast.unstageFailed",
          error: toIpcError(err),
        });
      } finally {
        setBusy(false);
      }
    },
    [repo, applyStatus],
  );

  const handleStageHunk = useCallback(
    async (hunkIndex: number) => {
      if (!repo || !selection) return;
      setBusy(true);
      try {
        applyStatus(await stageHunk(repo.path, selection.path, hunkIndex));
        setToast({ kind: "ok", messageKey: "toast.hunkStaged" });
        setDiffToken((token) => token + 1);
      } catch (err) {
        setToast({
          kind: "error",
          messageKey: "toast.stageFailed",
          error: toIpcError(err),
        });
      } finally {
        setBusy(false);
      }
    },
    [repo, selection, applyStatus],
  );

  const handleUnstageHunk = useCallback(
    async (hunkIndex: number) => {
      if (!repo || !selection) return;
      setBusy(true);
      try {
        applyStatus(await unstageHunk(repo.path, selection.path, hunkIndex));
        setToast({ kind: "ok", messageKey: "toast.hunkUnstaged" });
        setDiffToken((token) => token + 1);
      } catch (err) {
        setToast({
          kind: "error",
          messageKey: "toast.unstageFailed",
          error: toIpcError(err),
        });
      } finally {
        setBusy(false);
      }
    },
    [repo, selection, applyStatus],
  );

  /**
   * Refreshes every snapshot a commit or a sync invalidates.
   *
   * Pulled out because both paths need exactly the same four updates, and a
   * partial refresh is how a UI starts lying about the repository state.
   */
  const afterHistoryChange = useCallback(
    async (path: string) => {
      setRepo(await openRepo(path));
      setBranches(await branchList(path));
      await loadWorktree(path);
      await loadExtras(path);
      await loadOperation(path);
      // The open diff describes content that just moved or disappeared.
      setSelection(null);
      setBlame(null);
      setGraphToken((token) => token + 1);
      setDiffToken((token) => token + 1);
    },
    [loadWorktree, loadExtras, loadOperation],
  );

  /**
   * Toast channel for the sidebar panels.
   *
   * Stash and tag panels report outcomes through this instead of owning a notice
   * area each: one place to render, and a visible toast survives the panel being
   * collapsed.
   */
  const handlePanelMessage = useCallback(
    (
      kind: "ok" | "error",
      messageKey: MessageKey,
      options?: {
        error?: IpcError;
        params?: Record<string, string | number>;
      },
    ) => {
      setToast({
        kind,
        messageKey,
        params: options?.params,
        error: options?.error,
      });
    },
    [],
  );

  /**
   * Runs one operation that brings other commits in.
   *
   * merge, rebase and cherry-pick share the same aftermath: refresh every
   * snapshot, keep the banner in sync, and turn "stopped on a conflict" into a
   * message that says what to do next rather than a generic failure. A conflict
   * is the expected outcome of a merge, not an error the user should retry.
   */
  const runBringIn = useCallback(
    async (
      start: () => Promise<OperationOutcome>,
      keys: { done: MessageKey; conflicted: MessageKey; failed: MessageKey },
      params?: Record<string, string | number>,
    ) => {
      if (!repo) return;
      setBusy(true);
      try {
        const outcome = await start();
        setOperation(outcome.operation);
        await afterHistoryChange(repo.path);

        if (outcome.conflicted) {
          setToast({
            kind: "error",
            messageKey: keys.conflicted,
            params: { count: outcome.operation.conflicts.length, ...params },
          });
        } else {
          setToast({ kind: "ok", messageKey: keys.done, params });
        }
      } catch (err) {
        setToast({ kind: "error", messageKey: keys.failed, error: toIpcError(err) });
      } finally {
        setBusy(false);
      }
    },
    [repo, afterHistoryChange],
  );

  const handleMerge = useCallback(
    (target: string) => {
      if (!repo) return;
      void runBringIn(
        () => mergeStart(repo.path, target),
        {
          done: "toast.merged",
          conflicted: "toast.mergeConflicted",
          failed: "toast.mergeFailed",
        },
        { name: target },
      );
    },
    [repo, runBringIn],
  );

  const handleRebase = useCallback(
    (upstream: string) => {
      if (!repo) return;
      void runBringIn(
        () => rebaseStart(repo.path, upstream),
        {
          done: "toast.rebased",
          conflicted: "toast.rebaseConflicted",
          failed: "toast.rebaseFailed",
        },
        { name: upstream },
      );
    },
    [repo, runBringIn],
  );

  const handleOpenRebase = useCallback((oid: string, shortOid: string) => {
    setRebaseError(null);
    setRebaseFrom({ oid, shortOid });
  }, []);

  /**
   * Runs an arranged interactive rebase.
   *
   * Failures stay in the dialog instead of becoming a toast: the user has a
   * hand-built todo list in front of them, and a rejected plan has to be fixable
   * without rebuilding it. A conflict is not a failure — the rebase is running and
   * the banner takes over.
   */
  const submitRebase = useCallback(
    async (steps: RebaseStep[]) => {
      if (!repo || !rebaseFrom) return;
      setBusy(true);
      setRebaseError(null);
      try {
        const outcome = await rebaseInteractive(repo.path, rebaseFrom.oid, steps);
        setOperation(outcome.operation);
        await afterHistoryChange(repo.path);

        if (outcome.conflicted) {
          setToast({
            kind: "error",
            messageKey: "toast.rebaseConflicted",
            params: { count: outcome.operation.conflicts.length },
          });
        } else {
          setToast({
            kind: "ok",
            messageKey: "toast.rebased",
            params: { name: rebaseFrom.shortOid },
          });
        }
        setRebaseFrom(null);
      } catch (err) {
        setRebaseError(toIpcError(err));
      } finally {
        setBusy(false);
      }
    },
    [repo, rebaseFrom, afterHistoryChange],
  );

  /**
   * Writes a commit-graph covering every ref.
   *
   * Separate from the global `busy` flag on purpose: it is a maintenance action on
   * a file, not a repository write, and locking the whole window behind it would
   * stop the user from doing anything else while a large history is indexed.
   */
  const buildCommitGraph = useCallback(async () => {
    if (!repo) return;
    const target = repo.path;
    setGraphBusy(true);
    try {
      const status = await commitGraphWrite(target);
      // A build can outlive the window it was started from: dropping the result on
      // a repository switch beats showing the old repository's status under the new
      // repository's name.
      if (repoPathRef.current !== target) return;
      setCommitGraph(status);
      setToast({
        kind: "ok",
        messageKey: "toast.commitGraphBuilt",
        params: { count: status.commits },
      });
    } catch (err) {
      setToast({
        kind: "error",
        messageKey: "toast.commitGraphFailed",
        error: toIpcError(err),
      });
    } finally {
      setGraphBusy(false);
    }
  }, [repo]);

  const handleCherryPick = useCallback(
    (oid: string, shortOid: string) => {
      if (!repo) return;
      void runBringIn(
        () => cherryPick(repo.path, [oid]),
        {
          done: "toast.picked",
          conflicted: "toast.pickConflicted",
          failed: "toast.pickFailed",
        },
        { short: shortOid },
      );
    },
    [repo, runBringIn],
  );

  /**
   * Continues, skips or aborts the running operation.
   *
   * One entry point for all three because the frontend never needs to know which
   * operation is in progress: the backend reads it from the repository state and
   * runs the matching git command.
   */
  const runAdvance = useCallback(
    async (action: "continue" | "skip" | "abort") => {
      if (!repo) return;
      setBusy(true);
      try {
        const outcome =
          action === "continue"
            ? await operationContinue(repo.path)
            : action === "skip"
              ? await operationSkip(repo.path)
              : await operationAbort(repo.path);

        setOperation(outcome.operation);
        await afterHistoryChange(repo.path);

        if (outcome.conflicted) {
          setToast({
            kind: "error",
            messageKey: "toast.stillConflicted",
            params: { count: outcome.operation.conflicts.length },
          });
        } else {
          const key: MessageKey =
            action === "continue"
              ? "toast.opContinued"
              : action === "skip"
                ? "toast.opSkipped"
                : "toast.opAborted";
          setToast({ kind: "ok", messageKey: key });
        }
      } catch (err) {
        setToast({ kind: "error", messageKey: "toast.opFailed", error: toIpcError(err) });
      } finally {
        setBusy(false);
      }
    },
    [repo, afterHistoryChange],
  );

  const handleCommitted = useCallback(
    async (result: CommitResult) => {
      if (!repo) return;
      setToast({
        kind: "ok",
        messageKey: result.amended ? "toast.amended" : "toast.committed",
        params: { short: result.shortOid },
      });
      try {
        await afterHistoryChange(repo.path);
      } catch {
        // The commit is recorded; a failed refresh must not be reported as a
        // failed commit.
      }
    },
    [repo, afterHistoryChange],
  );

  /**
   * Runs one remote operation.
   *
   * The task id is generated here and shared with the backend: it is both the
   * routing key for streamed progress and the handle the cancel button uses to
   * reach the child process.
   */
  const startSync = useCallback(
    async (kind: SyncKind) => {
      if (!repo || runningKind) return;

      const remote = repo.remotes[0]?.name ?? null;
      const branch = repo.headBranch;
      if (kind === "push" && (!remote || !branch)) {
        setToast({ kind: "error", messageKey: "toast.noRemote" });
        return;
      }

      const taskId = `${kind}-${Date.now().toString(36)}`;
      syncTaskRef.current = taskId;
      setRunningKind(kind);
      setProgress(null);
      setSyncReport(null);

      try {
        let next: SyncReport;
        if (kind === "fetch") {
          next = await remoteFetch(repo.path, null, taskId);
        } else if (kind === "pull") {
          next = await remotePull(repo.path, null, null, taskId);
        } else {
          next = await remotePush(
            repo.path,
            remote as string,
            branch as string,
            // A branch that was never pushed needs its upstream wired first.
            repo.upstream === null,
            false,
            taskId,
          );
        }

        setSyncReport(next);
        await afterHistoryChange(repo.path);
        setToast({ kind: "ok", messageKey: SYNC_DONE[kind] });
      } catch (err) {
        const ipcError = toIpcError(err);
        setToast({
          kind: "error",
          messageKey:
            ipcError.code === "cancelled"
              ? "toast.syncCancelled"
              : "toast.syncFailed",
          error: ipcError,
        });
      } finally {
        syncTaskRef.current = null;
        setRunningKind(null);
        setProgress(null);
      }
    },
    [repo, runningKind, afterHistoryChange],
  );

  const cancelSync = useCallback(async () => {
    const taskId = syncTaskRef.current;
    if (!taskId) return;
    try {
      await syncCancel(taskId);
    } catch {
      // The task can finish between the click and the call; nothing to report.
    }
  }, []);

  const openErrorText = openError ? localizeError(openError) : null;
  const toastErrorText = toast?.error ? localizeError(toast.error) : null;
  // Writes need a usable git and a working tree to write to.
  const writable = gitEnv?.meetsMinimum === true && !repo?.isBare;
  // A conflicted path gets the resolver instead of the read-only diff: the diff
  // would show the marker soup in the working tree, which is not a version of
  // anything the user wants to compare.
  const conflictedSelection =
    selection !== null &&
    (worktree?.files.some(
      (file) => file.path === selection.path && file.isConflicted,
    ) ??
      false);
  const stagedCount =
    worktree?.files.filter((file) => file.indexKind !== undefined).length ?? 0;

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

          <button
            type="button"
            className="icon-btn"
            onClick={() => setSettingsOpen(true)}
            title={t("settings.open")}
            aria-label={t("settings.open")}
          >
            ⚙
          </button>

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

      {repo && (
        <SyncBar
          repo={repo}
          running={runningKind}
          progress={progress}
          writable={writable}
          busy={busy}
          lastReport={syncReport}
          onFetch={() => void startSync("fetch")}
          onPull={() => void startSync("pull")}
          onPush={() => void startSync("push")}
          onCancel={() => void cancelSync()}
        />
      )}

      {repo && operation?.inProgress && (
        <OperationBanner
          operation={operation}
          busy={busy}
          onContinue={() => void runAdvance("continue")}
          onSkip={() => void runAdvance("skip")}
          onAbort={() => void runAdvance("abort")}
          onResolve={(path) => {
            setBlame(null);
            setSelection({ path, staged: false });
          }}
        />
      )}

      {!repo ? (
        <section className="panel welcome">
          <h2>{t("welcome.title")}</h2>
          <p className="lede">
            {t("welcome.ledePrefix")} <code>.git</code>
            {t("welcome.ledeSuffix")}
          </p>
          <div className="welcome-actions">
            <button
              type="button"
              className="btn btn-primary"
              onClick={pickAndOpen}
              disabled={busy || !inTauri}
            >
              {busy ? t("welcome.opening") : t("welcome.open")}
            </button>
            <button
              type="button"
              className="btn"
              onClick={() => setCloneOpen(true)}
              disabled={busy || !inTauri}
            >
              {t("welcome.clone")}
            </button>
          </div>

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
            onMerge={handleMerge}
            onRebase={handleRebase}
          >
            <StashPanel
              repoPath={repo.path}
              stashes={stashes}
              busy={busy}
              canWrite={writable}
              onChanged={setStashes}
              onWorktreeChanged={() => void afterHistoryChange(repo.path)}
              onMessage={handlePanelMessage}
            />
            <TagPanel
              repoPath={repo.path}
              tags={tags}
              remotes={repo.remotes.map((remote) => remote.name)}
              busy={busy}
              canWrite={writable}
              onChanged={setTags}
              onMessage={handlePanelMessage}
            />
          </BranchSidebar>

          <div className="content">
            {blame ? (
              /* Blame owns the content area while it is open: it describes the
                 committed file, not the pending change, so it cannot share the
                 pane with the diff. */
              <BlamePanel
                key={`${repo.path}:${blame}`}
                repoPath={repo.path}
                file={blame}
                rev={null}
                onClose={() => setBlame(null)}
              />
            ) : selection ? (
              conflictedSelection ? (
                /* Resolver: the three index versions plus the three ways out */
                <ConflictPanel
                  key={`${repo.path}:${selection.path}`}
                  repoPath={repo.path}
                  file={selection.path}
                  busy={busy}
                  reloadToken={diffToken}
                  onResolved={(state) => {
                    setOperation(state);
                    void afterHistoryChange(repo.path);
                  }}
                  onClose={() => setSelection(null)}
                  onMessage={handlePanelMessage}
                />
              ) : (
                /* Remounting per selection resets the loading state; `diffToken`
                   refetches the same file after a write. */
                <DiffPanel
                  key={`${repo.path}:${selection.path}:${selection.staged}`}
                  repoPath={repo.path}
                  file={selection.path}
                  staged={selection.staged}
                  busy={busy}
                  reloadToken={diffToken}
                  onClose={() => setSelection(null)}
                  onStageHunk={handleStageHunk}
                  onUnstageHunk={handleUnstageHunk}
                  onBlame={() => setBlame(selection.path)}
                />
              )
            ) : (
              /* Remounting on a branch switch resets the list and the scroll
                 offset, and refreshes the ref badges (they are per-HEAD). */
              <CommitGraph
                key={`${repo.path}:${repo.headBranch ?? repo.headShort ?? "detached"}:${graphToken}`}
                path={repo.path}
                headShort={repo.headShort}
                onCherryPick={writable ? handleCherryPick : undefined}
                onRebaseFrom={writable ? handleOpenRebase : undefined}
              />
            )}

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
                <div>
                  <dt title={t("repo.commitGraphHint")}>
                    {t("repo.commitGraph")}
                  </dt>
                  <dd>
                    {commitGraph
                      ? commitGraph.problem
                        ? t("repo.commitGraphBroken")
                        : commitGraph.present
                          ? t("repo.commitGraphReady", {
                              count: commitGraph.commits,
                              size: formatSize(commitGraph.sizeBytes),
                            })
                          : commitGraph.splitChain
                            ? t("repo.commitGraphSplit")
                            : t("repo.commitGraphMissing")
                      : "—"}
                    <button
                      type="button"
                      className="btn btn-sm meta-action"
                      onClick={() => void buildCommitGraph()}
                      disabled={graphBusy}
                      title={t("repo.commitGraphHint")}
                    >
                      {graphBusy
                        ? t("dialog.working")
                        : commitGraph?.present
                          ? t("repo.commitGraphRebuild")
                          : t("repo.commitGraphBuild")}
                    </button>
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

          <ChangesPanel
            status={worktree}
            selection={selection}
            busy={busy}
            onSelect={handleSelect}
            onStage={handleStage}
            onUnstage={handleUnstage}
            onRefresh={refreshWorktree}
            footer={
              <CommitBox
                key={repo.path}
                repoPath={repo.path}
                stagedCount={stagedCount}
                disabled={
                  !writable || busy || runningKind !== null || operation?.inProgress === true
                }
                onCommitted={(result) => void handleCommitted(result)}
              />
            }
          />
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

      {cloneOpen && (
        <CloneDialog
          onClose={() => setCloneOpen(false)}
          onCloned={(report) => {
            setToast({
              kind: "ok",
              messageKey: "toast.cloned",
              params: { name: report.path },
            });
            void openPath(report.path);
          }}
        />
      )}

      {repo && rebaseFrom && (
        <RebaseDialog
          repoPath={repo.path}
          upstream={rebaseFrom.oid}
          busy={busy}
          error={rebaseError}
          onClose={() => {
            if (!busy) {
              setRebaseFrom(null);
              setRebaseError(null);
            }
          }}
          onSubmit={(steps) => void submitRebase(steps)}
        />
      )}

      {settingsOpen && (
        <SettingsDialog
          gitEnv={gitEnv}
          onClose={() => setSettingsOpen(false)}
          onSaved={(env) => {
            setGitEnv(env);
            setSettingsOpen(false);
            setToast({ kind: "ok", messageKey: "toast.settingsSaved" });
          }}
        />
      )}
    </main>
  );
}
