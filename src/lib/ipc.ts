import { invoke } from "@tauri-apps/api/core";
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
  | "invalidName";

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
