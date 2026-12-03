import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { open } from "@tauri-apps/plugin-dialog";

/**
 * IPC error envelope, aligned with section 7.1 of the technical design.
 * The UI branches on `code` only; `message` is display-only and must never be
 * parsed. `errors.ts` turns a code into localized text.
 */
export interface IpcError {
  code: IpcErrorCode;
  message: string;
  hint?: string;
}

export type IpcErrorCode =
  | "internal"
  | "notFound"
  | "gitMissing"
  | "permissionDenied"
  | "conflict"
  | "cancelled"
  | "notARepo"
  | "emptyRepo"
  | "alreadyExists"
  | "branchNotFound"
  | "notMerged"
  | "dirtyWorktree"
  | "currentBranch"
  | "invalidName"
  | "outOfDate"
  | "nothingToCommit"
  | "emptyMessage"
  | "hookRejected"
  | "identityMissing"
  | "diverged"
  | "rejected"
  | "authFailed"
  | "detachedHead"
  | "busy"
  | "cloneFailed"
  | "stashEmpty"
  | "operationInProgress"
  | "nothingInProgress"
  | "nothingToRebase";

/** Runtime info returned by the backend, used to verify the IPC link. */
export interface AppInfo {
  name: string;
  version: string;
  buildProfile: string;
  rustTarget: string;
}

/** Whether we run inside the Tauri shell (false = plain browser dev, no invoke). */
export const isTauri = (): boolean =>
  typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;

export function appInfo(): Promise<AppInfo> {
  return invoke<AppInfo>("app_info");
}

/** Remote repository. */
export interface RemoteInfo {
  name: string;
  url: string;
}

/** Working tree counters (counts only; per-file detail belongs to the status module). */
export interface RepoStatusStat {
  staged: number;
  unstaged: number;
  untracked: number;
  conflicted: number;
}

/**
 * Read-only repository snapshot. The UI never holds Git truth (red line R1):
 * every state change is driven by a snapshot pushed back from the backend.
 */
export interface RepoInfo {
  path: string;
  gitDir: string;
  name: string;
  headBranch: string | null;
  headShort: string | null;
  headSummary: string | null;
  headTime: number | null;
  upstream: string | null;
  ahead: number;
  behind: number;
  isBare: boolean;
  isEmpty: boolean;
  status: RepoStatusStat;
  remotes: RemoteInfo[];
  branchCount: number;
  tagCount: number;
}

/** Local branch (one sidebar row). */
export interface BranchInfo {
  name: string;
  isHead: boolean;
  upstream: string | null;
  ahead: number;
  behind: number;
  tipShort: string | null;
  tipSummary: string | null;
  tipTime: number | null;
}

/** Branch list snapshot. */
export interface BranchList {
  local: BranchInfo[];
  head: string | null;
}

/**
 * git runtime.
 * When `meetsMinimum` is false read-only features still work, but every write
 * operation must stay disabled and the user is prompted to upgrade.
 */
export interface GitEnv {
  path: string;
  version: string;
  meetsMinimum: boolean;
}

/** Opens a repository; the backend uses Repository::discover, so subdirectories work. */
export function openRepo(path: string): Promise<RepoInfo> {
  return invoke<RepoInfo>("repo_open", { path });
}

/** Probes the local git (version + path + whether the write minimum is met). */
export function gitDetect(): Promise<GitEnv> {
  return invoke<GitEnv>("git_detect");
}

/** Local branch list. */
export function branchList(path: string): Promise<BranchList> {
  return invoke<BranchList>("branch_list", { path });
}

/** Creates a branch; when `checkout` is true it switches right away. */
export function branchCreate(
  path: string,
  name: string,
  startPoint: string | null,
  checkout: boolean,
): Promise<BranchList> {
  return invoke<BranchList>("branch_create", {
    path,
    name,
    startPoint,
    checkout,
  });
}

/** Switches branches. */
export function branchSwitch(
  path: string,
  name: string,
): Promise<BranchList> {
  return invoke<BranchList>("branch_switch", { path, name });
}

/** Deletes a branch; `force` discards unmerged commits (git branch -D). */
export function branchDelete(
  path: string,
  name: string,
  force: boolean,
): Promise<BranchList> {
  return invoke<BranchList>("branch_delete", { path, name, force });
}

/** Renames a branch. */
export function branchRename(
  path: string,
  oldName: string,
  newName: string,
): Promise<BranchList> {
  return invoke<BranchList>("branch_rename", { path, oldName, newName });
}

/** Kind of reference badge attached to a commit row. */
export type CommitRefKind = "branch" | "remote" | "tag";

/** One reference badge (branch / remote-tracking branch / tag). */
export interface CommitRef {
  name: string;
  kind: CommitRefKind;
}

/** One graph edge from a row down to the next row. */
export interface CommitGraphEdge {
  fromLane: number;
  toLane: number;
  /** Second or later parent of a merge */
  isMerge: boolean;
  /** Colour index of the target lane */
  colorIndex: number;
}

/** A lane that is still active below a row. */
export interface CommitLaneSlot {
  lane: number;
  colorIndex: number;
}

/**
 * One history row.
 * Graph geometry (lane / colour / edges) is computed by the backend: the UI must
 * not derive it, otherwise the layout would drift between backend and frontend.
 */
export interface CommitNode {
  oid: string;
  shortOid: string;
  summary: string;
  authorName: string;
  authorEmail: string;
  /** Author time, Unix seconds */
  authorTime: number;
  parents: string[];
  lane: number;
  colorIndex: number;
  below: CommitLaneSlot[];
  edges: CommitGraphEdge[];
  refs: CommitRef[];
  isHead: boolean;
}

/** One page of history, newest first. */
export interface CommitPage {
  commits: CommitNode[];
  hasMore: boolean;
  nextOffset: number;
  maxLanes: number;
  head: string | null;
}

/** One page of commit history; `offset` is a row index, not a commit count. */
export function historyPage(
  path: string,
  offset: number,
  limit: number,
): Promise<CommitPage> {
  return invoke<CommitPage>("history_page", { path, offset, limit });
}

/** Kind of change on one side (index or working tree) of a file. */
export type ChangeKind =
  | "added"
  | "modified"
  | "deleted"
  | "renamed"
  | "typeChanged"
  | "untracked"
  | "conflicted";

/**
 * One row of the changes list.
 * A file can be changed on both sides at once (staged edit plus a further
 * unstaged edit), which is why the two sides are reported separately.
 */
export interface FileStatus {
  /** Repository-relative path, forward slashes */
  path: string;
  /** Previous path of a staged rename */
  origPath?: string;
  /** Change between HEAD and the index */
  indexKind?: ChangeKind;
  /** Change between the index and the working tree */
  worktreeKind?: ChangeKind;
  isConflicted: boolean;
}

/** Working tree snapshot driving the changes panel. */
export interface WorktreeStatus {
  headBranch: string | null;
  upstream: string | null;
  ahead: number;
  behind: number;
  isEmpty: boolean;
  files: FileStatus[];
  staged: number;
  unstaged: number;
  untracked: number;
  conflicted: number;
}

export type DiffLineKind = "context" | "added" | "removed";

/** One rendered diff line; the missing side of an added/removed line has no number. */
export interface DiffLine {
  kind: DiffLineKind;
  oldNo?: number;
  newNo?: number;
  text: string;
}

/** One `@@` block. `index` is what `stageHunk` expects back. */
export interface DiffHunk {
  index: number;
  oldStart: number;
  oldLines: number;
  newStart: number;
  newLines: number;
  heading: string;
  lines: DiffLine[];
}

/** Structured diff of one file. */
export interface FileDiff {
  path: string;
  /** True when the diff compares HEAD with the index */
  staged: boolean;
  binary: boolean;
  /** Too large to render: only the counters are meaningful */
  truncated: boolean;
  isUntracked: boolean;
  /** Whether hunk-level staging is allowed (whole-file cases are not) */
  hunkStageable: boolean;
  additions: number;
  deletions: number;
  hunks: DiffHunk[];
}

/** File-level working tree status. */
export function statusRead(path: string): Promise<WorktreeStatus> {
  return invoke<WorktreeStatus>("status_read", { path });
}

/** Structured diff of one file; `staged` selects HEAD..index or index..worktree. */
export function diffFile(
  path: string,
  file: string,
  staged: boolean,
): Promise<FileDiff> {
  return invoke<FileDiff>("diff_file", { path, file, staged });
}

/** Stages whole files. */
export function stagePaths(
  path: string,
  files: string[],
): Promise<WorktreeStatus> {
  return invoke<WorktreeStatus>("stage_paths", { path, files });
}

/** Unstages whole files. */
export function unstagePaths(
  path: string,
  files: string[],
): Promise<WorktreeStatus> {
  return invoke<WorktreeStatus>("unstage_paths", { path, files });
}

/** Stages one hunk of the working tree diff. */
export function stageHunk(
  path: string,
  file: string,
  hunkIndex: number,
): Promise<WorktreeStatus> {
  return invoke<WorktreeStatus>("stage_hunk", { path, file, hunkIndex });
}

/** Unstages one hunk of the staged diff. */
export function unstageHunk(
  path: string,
  file: string,
  hunkIndex: number,
): Promise<WorktreeStatus> {
  return invoke<WorktreeStatus>("unstage_hunk", { path, file, hunkIndex });
}

/**
 * Opens the system folder picker.
 * A user cancel resolves to null (not an error), so callers must distinguish
 * "cancelled" from "failed". The dialog title is passed in by the caller so this
 * module stays free of UI text.
 */
export async function pickRepoDir(title: string): Promise<string | null> {
  const selected = await open({
    directory: true,
    multiple: false,
    title,
  });
  return typeof selected === "string" ? selected : null;
}

/**
 * Normalizes any rejection value into an IpcError.
 * Tauri serializes backend IpcErrors as-is, but transport/serialization failures
 * carry no `code`; the frontend has to absorb those or the UI would render
 * "[object Object]".
 */
export function toIpcError(err: unknown): IpcError {
  if (typeof err === "object" && err !== null && "message" in err) {
    const partial = err as Partial<IpcError>;
    return {
      code: partial.code ?? "internal",
      message: String(partial.message ?? ""),
      hint: partial.hint,
    };
  }
  if (err instanceof Error) {
    return { code: "internal", message: err.message };
  }
  return { code: "internal", message: String(err) };
}

/** Picks a git executable from the filesystem (settings page). */
export async function pickGitExecutable(title: string): Promise<string | null> {
  const selected = await open({
    directory: false,
    multiple: false,
    title,
  });
  return typeof selected === "string" ? selected : null;
}

/** Result of a successful commit. */
export interface CommitResult {
  oid: string;
  shortOid: string;
  summary: string;
  branch: string | null;
  /** True when the previous commit was rewritten instead of a new one added */
  amended: boolean;
}

/** Records the staged changes, or rewrites HEAD when `amend` is set. */
export function commitCreate(
  path: string,
  message: string,
  amend: boolean,
): Promise<CommitResult> {
  return invoke<CommitResult>("commit_create", { path, message, amend });
}

/** Full message of HEAD, used to prefill an amend. */
export function commitLastMessage(path: string): Promise<string | null> {
  return invoke<string | null>("commit_last_message", { path });
}

export type SyncKind = "fetch" | "pull" | "push";

/** Outcome of a fetch / pull / push. */
export interface SyncReport {
  kind: SyncKind;
  remote: string;
  branch: string | null;
  upstream: string | null;
  ahead: number;
  behind: number;
  /** Informational lines only; progress percentages are filtered out */
  lines: string[];
}

/** One streamed progress line, pushed while a sync runs. */
export interface ProgressEvent {
  taskId: string;
  line: string;
}

/** Downloads new objects and prunes deleted remote branches. */
export function remoteFetch(
  path: string,
  remote: string | null,
  taskId: string,
): Promise<SyncReport> {
  return invoke<SyncReport>("remote_fetch", { path, remote, taskId });
}

/** Fast-forward pull from the configured upstream. */
export function remotePull(
  path: string,
  remote: string | null,
  branch: string | null,
  taskId: string,
): Promise<SyncReport> {
  return invoke<SyncReport>("remote_pull", { path, remote, branch, taskId });
}

/** Pushes the current branch, wiring its upstream on first push. */
export function remotePush(
  path: string,
  remote: string,
  branch: string,
  setUpstream: boolean,
  forceWithLease: boolean,
  taskId: string,
): Promise<SyncReport> {
  return invoke<SyncReport>("remote_push", {
    path,
    remote,
    branch,
    setUpstream,
    forceWithLease,
    taskId,
  });
}

/** Asks a running sync task to stop; it kills the child process on the next tick. */
export function syncCancel(taskId: string): Promise<boolean> {
  return invoke<boolean>("sync_cancel", { taskId });
}

/**
 * Subscribes to streamed sync progress.
 * Returns the unlisten handle: call it when the component unmounts, otherwise the
 * listener leaks and a later task would see stale events.
 */
export function onSyncProgress(
  handler: (event: ProgressEvent) => void,
): Promise<UnlistenFn> {
  return listen<ProgressEvent>("sync:progress", (event) =>
    handler(event.payload),
  );
}

/** Persisted user settings. */
export interface Settings {
  /** Absolute path of the git executable; null means "search PATH" */
  gitPath: string | null;
}

/** A git executable found on this machine. */
export interface GitCandidate {
  path: string;
  version: string;
  meetsMinimum: boolean;
}

/** Reads the persisted settings (defaults when no file exists yet). */
export function settingsRead(): Promise<Settings> {
  return invoke<Settings>("settings_read");
}

/** Validates and persists the settings. */
export function settingsWrite(settings: Settings): Promise<Settings> {
  return invoke<Settings>("settings_write", { settings });
}

/** Every git executable found on this machine, best first. */
export function gitCandidates(): Promise<GitCandidate[]> {
  return invoke<GitCandidate[]>("git_candidates");
}

/** Result of a successful clone. */
export interface CloneReport {
  /** Absolute path of the new working tree */
  path: string;
  url: string;
  /** Branch checked out after the clone; null for an empty remote */
  branch: string | null;
  headShort: string | null;
  /** Informational lines only; progress percentages are filtered out */
  lines: string[];
}

/**
 * Clones a remote repository into `dest`.
 * Shares the sync task registry, so progress arrives on the same event channel
 * and `syncCancel` works on it too.
 */
export function repoClone(
  url: string,
  dest: string,
  branch: string | null,
  depth: number | null,
  taskId: string,
): Promise<CloneReport> {
  return invoke<CloneReport>("repo_clone", {
    url,
    dest,
    branch,
    depth,
    taskId,
  });
}

/** One stash entry. Its identity is a position (`stash@{index}`), not a name. */
export interface StashEntry {
  index: number;
  /** Reflog subject, e.g. `WIP on main: 1a2b3c4 message` */
  message: string;
  oid: string;
  shortOid: string;
  /** Commit time, Unix seconds */
  time: number | null;
}

/** Stash list snapshot, newest first. */
export interface StashList {
  entries: StashEntry[];
}

/** Outcome of a stash push. */
export interface StashPushOutcome {
  /** False when the working tree had nothing to save */
  saved: boolean;
  entries: StashEntry[];
}

export function stashList(path: string): Promise<StashList> {
  return invoke<StashList>("stash_list", { path });
}

/** Saves the working tree into a new stash entry. */
export function stashPush(
  path: string,
  message: string | null,
  includeUntracked: boolean,
): Promise<StashPushOutcome> {
  return invoke<StashPushOutcome>("stash_push", {
    path,
    message,
    includeUntracked,
  });
}

/** Applies `stash@{index}`; `drop = true` pops instead of keeping the entry. */
export function stashApply(
  path: string,
  index: number,
  drop: boolean,
): Promise<StashList> {
  return invoke<StashList>("stash_apply", { path, index, drop });
}

/** Drops `stash@{index}` without touching the working tree. */
export function stashDrop(path: string, index: number): Promise<StashList> {
  return invoke<StashList>("stash_drop", { path, index });
}

/** A contiguous run of lines owned by one commit. */
export interface BlameHunk {
  /** 1-based line number of the first line */
  startLine: number;
  oid: string;
  shortOid: string;
  author: string;
  /** Author time, Unix seconds */
  time: number;
  summary: string;
  lines: string[];
}

/** Result of blaming one file at one revision. */
export interface BlameReport {
  /** Repository-relative path, forward slashes */
  path: string;
  /** Revision as it was requested (`HEAD` when omitted) */
  rev: string;
  revShort: string;
  /** Binary or oversized: there are no lines to attribute */
  binary: boolean;
  /** Lines were cut off at the payload limit */
  truncated: boolean;
  totalLines: number;
  /** Distinct commits owning at least one returned line */
  commitCount: number;
  hunks: BlameHunk[];
}

/** Blames one file; `rev` defaults to HEAD and is read from that commit's tree. */
export function blameFile(
  path: string,
  file: string,
  rev: string | null,
): Promise<BlameReport> {
  return invoke<BlameReport>("file_blame", { path, file, rev });
}

/** One tag. */
export interface TagInfo {
  name: string;
  /** Short sha of the commit the tag resolves to */
  targetShort: string;
  /** Annotated tags carry their own message, tagger and date */
  annotated: boolean;
  /** Annotation subject; null for a lightweight tag */
  message: string | null;
  /** Tagger time for annotated tags, commit time otherwise */
  time: number | null;
  /** Whether the tag points at HEAD */
  atHead: boolean;
}

/** Tag list snapshot, newest first. */
export interface TagList {
  tags: TagInfo[];
}

export function tagList(path: string): Promise<TagList> {
  return invoke<TagList>("tag_list", { path });
}

/** Creates a tag; a message makes it annotated, no message makes it lightweight. */
export function tagCreate(
  path: string,
  name: string,
  message: string | null,
  target: string | null,
): Promise<TagList> {
  return invoke<TagList>("tag_create", { path, name, message, target });
}

export function tagDelete(path: string, name: string): Promise<TagList> {
  return invoke<TagList>("tag_delete", { path, name });
}

/** Pushes one tag to a remote; other tags are left alone. */
export function tagPush(
  path: string,
  remote: string,
  name: string,
): Promise<TagList> {
  return invoke<TagList>("tag_push", { path, remote, name });
}

/** State of the commit-graph file that speeds up history walks. */
export interface CommitGraphStatus {
  /** The single-file graph exists — the only layout libgit2 reads */
  present: boolean;
  /** A split chain exists (written by git gc); libgit2 cannot read it */
  splitChain: boolean;
  /** Commits covered by the single-file graph; 0 when there is none */
  commits: number;
  sizeBytes: number;
  /** File modification time, unix seconds */
  writtenAt: number | null;
  /** Why the file cannot be used, when it exists but does not parse */
  problem: string | null;
}

export function commitGraphStatus(path: string): Promise<CommitGraphStatus> {
  return invoke<CommitGraphStatus>("commit_graph_status", { path });
}

/** Writes a commit-graph covering every ref, then reports the result. */
export function commitGraphWrite(path: string): Promise<CommitGraphStatus> {
  return invoke<CommitGraphStatus>("commit_graph_write", { path });
}

/**
 * The four operations that can be left half-finished.
 *
 * They share one UI because they share one problem: git parks the repository,
 * refuses most writes, and needs an explicit continue / skip / abort.
 */
export type RepoOperationKind = "merge" | "rebase" | "cherryPick" | "revert";

/** How the two sides disagree on one path. */
export type ConflictKind =
  | "bothModified"
  | "bothAdded"
  | "deletedByUs"
  | "deletedByThem"
  | "bothDeleted"
  | "addedByUs"
  | "addedByThem";

/** One conflicted path. */
export interface ConflictEntry {
  /** Repository-relative path, forward slashes */
  path: string;
  kind: ConflictKind;
}

/** Everything the UI needs to explain "you are in the middle of something". */
export interface OperationState {
  inProgress: boolean;
  kind: RepoOperationKind | null;
  branch: string | null;
  /** What is being brought in: merged branch, rebase target, picked commit */
  target: string | null;
  summary: string | null;
  /** Step counter for rebase / cherry-pick sequences (1-based) */
  step: number | null;
  total: number | null;
  conflicts: ConflictEntry[];
}

/** The three versions of one conflicted file, read from the index. */
export interface ConflictSides {
  path: string;
  kind: ConflictKind;
  base: string | null;
  ours: string | null;
  theirs: string | null;
  binary: boolean;
  truncated: boolean;
  /** The working tree copy still contains `<<<<<<<` markers */
  markers: boolean;
}

/** A conflict is a normal outcome: the operation is still running. */
export interface OperationOutcome {
  conflicted: boolean;
  lines: string[];
  operation: OperationState;
}

/** What to do with one commit in an interactive rebase. */
export type RebaseAction = "pick" | "reword" | "squash" | "fixup" | "drop";

/**
 * One commit as the user arranged it.
 * `message` is only read for `reword`; every other action ignores it.
 */
export interface RebaseStep {
  oid: string;
  action: RebaseAction;
  message?: string | null;
}

/** One commit in the plan, oldest first. */
export interface RebaseCommit {
  oid: string;
  shortOid: string;
  summary: string;
  /** Full message, prefilled when the row is switched to reword */
  message: string;
  author: string;
  /** Author time, Unix seconds */
  time: number;
}

/** The commits an interactive rebase would replay, oldest first. */
export interface RebasePlan {
  /** Target the branch is replayed onto, as it was requested */
  upstream: string;
  upstreamShort: string;
  /** Branch being rewritten; null for a detached HEAD */
  branch: string | null;
  commits: RebaseCommit[];
}

/** Lists what an interactive rebase onto `upstream` would replay. */
export function rebasePlan(
  path: string,
  upstream: string,
): Promise<RebasePlan> {
  return invoke<RebasePlan>("rebase_plan", { path, upstream });
}

/**
 * Replays the branch following `steps`.
 * The list must cover the whole range: a missing commit is treated as a stale
 * plan and refused, so the dialog always sends every row.
 */
export function rebaseInteractive(
  path: string,
  upstream: string,
  steps: RebaseStep[],
): Promise<OperationOutcome> {
  return invoke<OperationOutcome>("rebase_interactive", {
    path,
    upstream,
    steps,
  });
}

/** What to do with one conflicted file. */
export type ConflictResolution = "ours" | "theirs" | "markResolved";

export function operationRead(path: string): Promise<OperationState> {
  return invoke<OperationState>("operation_read", { path });
}

/** Merges `target` into the current branch. */
export function mergeStart(
  path: string,
  target: string,
): Promise<OperationOutcome> {
  return invoke<OperationOutcome>("merge_start", { path, target });
}

/** Replays the current branch onto `upstream`. */
export function rebaseStart(
  path: string,
  upstream: string,
): Promise<OperationOutcome> {
  return invoke<OperationOutcome>("rebase_start", { path, upstream });
}

/** Cherry-picks commits onto the current branch, oldest first. */
export function cherryPick(
  path: string,
  commits: string[],
): Promise<OperationOutcome> {
  return invoke<OperationOutcome>("cherry_pick", { path, commits });
}

/** Continues whatever operation is in progress. */
export function operationContinue(path: string): Promise<OperationOutcome> {
  return invoke<OperationOutcome>("operation_continue", { path });
}

export function operationSkip(path: string): Promise<OperationOutcome> {
  return invoke<OperationOutcome>("operation_skip", { path });
}

export function operationAbort(path: string): Promise<OperationOutcome> {
  return invoke<OperationOutcome>("operation_abort", { path });
}

/** The three versions of one conflicted file. */
export function conflictSides(
  path: string,
  file: string,
): Promise<ConflictSides> {
  return invoke<ConflictSides>("conflict_sides", { path, file });
}

/** Applies a resolution to one conflicted file. */
export function conflictResolve(
  path: string,
  file: string,
  resolution: ConflictResolution,
): Promise<OperationState> {
  return invoke<OperationState>("conflict_resolve", {
    path,
    file,
    resolution,
  });
}
