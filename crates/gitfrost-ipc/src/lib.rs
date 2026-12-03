//! GitFrost cross-language contract layer.
//!
//! Naming boundary (decision D1): Rust internals follow the official style
//! (`snake_case` / `CamelCase`), but **everything crossing IPC is camelCase** so
//! the TypeScript side stays uniformly camelCase.

use serde::{Deserialize, Serialize};

/// Error codes. The frontend branches on the code only and must never parse the
/// message text.
#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ErrCode {
    /// Catch-all for unexpected failures
    Internal,
    /// Target does not exist (repository, branch, commit)
    NotFound,
    /// git is not installed or not on PATH
    GitMissing,
    /// Permission denied (filesystem / credentials)
    PermissionDenied,
    /// The working tree is in a conflicted state
    Conflict,
    /// Cancelled by the user
    Cancelled,
    /// Path is not a Git repository (nor a subdirectory of one)
    NotARepo,
    /// The repository is empty (no commits at all)
    EmptyRepo,
    /// Target already exists (branch, tag, file)
    AlreadyExists,
    /// Branch does not exist
    BranchNotFound,
    /// Branch is not merged, so `-d` refuses to delete it
    NotMerged,
    /// Uncommitted changes would be overwritten by the operation
    DirtyWorktree,
    /// Target is the current branch and cannot be deleted or renamed
    CurrentBranch,
    /// Invalid name (empty, illegal characters, leading `-`)
    InvalidName,
    /// The file changed between reading and writing (a patch no longer applies)
    OutOfDate,
    /// Nothing is staged, so there is nothing to commit
    NothingToCommit,
    /// The commit message is empty
    EmptyMessage,
    /// A commit hook rejected the commit (pre-commit / commit-msg / pre-push)
    HookRejected,
    /// git has no `user.name` / `user.email` configured
    IdentityMissing,
    /// The branch moved away from upstream and cannot be fast-forwarded
    Diverged,
    /// The remote refused the push (non-fast-forward or protected branch)
    Rejected,
    /// The remote rejected the credentials
    AuthFailed,
    /// HEAD is detached, so an operation that needs a branch cannot run
    DetachedHead,
    /// Another long-running task owns the repository
    Busy,
    /// Cloning failed: unreachable host, bad URL, or a transfer that died
    CloneFailed,
    /// There is no stash entry to apply or drop
    StashEmpty,
    /// A merge / rebase / cherry-pick is still in progress and must be finished
    /// or aborted first
    OperationInProgress,
    /// There is nothing to act on: a finished rebase, an empty cherry-pick queue
    NothingInProgress,
    /// The revision range is empty, so a rebase would replay nothing
    NothingToRebase,
}

/// IPC error envelope, aligned with section 7.1 of the technical design.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IpcError {
    pub code: ErrCode,
    /// English fallback text. The UI localizes by `code` and shows this only as
    /// a technical detail.
    pub message: String,
    /// Optional remediation hint, rendered with muted styling by the UI.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
}

impl IpcError {
    pub fn new(code: ErrCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            hint: None,
        }
    }

    pub fn with_hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = Some(hint.into());
        self
    }
}

/// Unified return type for Tauri commands.
///
/// Equivalent to the `IpcResult<T>` envelope from section 7.1: `Ok` serializes
/// normally, `Err` becomes the reject value of the frontend `invoke` call
/// (carrying `code` / `message` / `hint`).
pub type IpcResult<T> = Result<T, IpcError>;

/// Runtime info, used to verify the frontend/backend link.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppInfo {
    pub name: String,
    pub version: String,
    /// dev / release
    pub build_profile: String,
    /// e.g. windows-x86_64
    pub rust_target: String,
}

/// Remote repository.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteInfo {
    pub name: String,
    /// Fetch URL; may be empty when the remote has none configured.
    pub url: String,
}

/// Working tree status counters.
///
/// Counters only, no per-file detail: the P0 "repository open" stage just needs
/// to tell the user whether the tree is dirty. File-level detail belongs to the
/// status module.
#[derive(Debug, Clone, Copy, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RepoStatusStat {
    /// Staged (index differs from HEAD)
    pub staged: usize,
    /// Unstaged (working tree differs from index)
    pub unstaged: usize,
    /// Untracked
    pub untracked: usize,
    /// Conflicted
    pub conflicted: usize,
}

/// Read-only snapshot returned after opening a repository (red line R1: the UI
/// never holds Git truth).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RepoInfo {
    /// Absolute working tree path (the repository directory itself when bare)
    pub path: String,
    /// Absolute path of the `.git` directory
    pub git_dir: String,
    /// Repository name, taken from the directory name
    pub name: String,
    /// Current branch name; None when HEAD is detached
    pub head_branch: Option<String>,
    /// Short sha of the HEAD commit
    pub head_short: Option<String>,
    /// Subject line of the HEAD commit
    pub head_summary: Option<String>,
    /// HEAD commit time (Unix seconds)
    pub head_time: Option<i64>,
    /// Upstream branch (e.g. `origin/main`)
    pub upstream: Option<String>,
    /// Commits ahead of upstream
    pub ahead: usize,
    /// Commits behind upstream
    pub behind: usize,
    pub is_bare: bool,
    /// Empty repository (no commits yet); every `head_*` field is None
    pub is_empty: bool,
    pub status: RepoStatusStat,
    pub remotes: Vec<RemoteInfo>,
    /// Number of local branches
    pub branch_count: usize,
    /// Number of tags
    pub tag_count: usize,
}

/// Local branch info (one sidebar row).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BranchInfo {
    /// Short branch name without the `refs/heads/` prefix
    pub name: String,
    /// Whether this is the checked-out branch
    pub is_head: bool,
    /// Upstream branch (e.g. `origin/main`); None when not set
    pub upstream: Option<String>,
    /// Commits ahead of upstream
    pub ahead: usize,
    /// Commits behind upstream
    pub behind: usize,
    /// Short sha of the branch tip
    pub tip_short: Option<String>,
    /// Subject line of the branch tip commit
    pub tip_summary: Option<String>,
    /// Branch tip commit time (Unix seconds)
    pub tip_time: Option<i64>,
}

/// Branch list snapshot.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BranchList {
    pub local: Vec<BranchInfo>,
    /// Current branch; None for detached HEAD or an empty repository
    pub head: Option<String>,
}

/// Result of probing the git runtime.
///
/// When `meets_minimum = false` read-only features still work (git2 does not
/// depend on the CLI), but every write path must check this flag first.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GitEnv {
    /// Path to the git executable
    pub path: String,
    /// Raw version string, e.g. `2.43.0`
    pub version: String,
    /// Whether the 2.30 minimum is met
    pub meets_minimum: bool,
}

/// Kind of reference decorating a commit row.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum CommitRefKind {
    /// Local branch (`refs/heads/`)
    Branch,
    /// Remote-tracking branch (`refs/remotes/`)
    Remote,
    /// Tag (`refs/tags/`), peeled to the commit it points at
    Tag,
}

/// One reference badge shown next to a commit subject.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CommitRef {
    /// Short name without the `refs/...` prefix
    pub name: String,
    pub kind: CommitRefKind,
}

/// One graph edge from a row down to the next row.
///
/// `PartialEq` is part of the contract, not a convenience: the history cache
/// compares rows it recomputed against rows it kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CommitGraphEdge {
    /// Lane the edge leaves from
    pub from_lane: u16,
    /// Lane the edge arrives at
    pub to_lane: u16,
    /// Second or later parent of a merge
    pub is_merge: bool,
    /// Colour index of the target lane
    pub color_index: u32,
}

/// A lane that is still active below a row.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CommitLaneSlot {
    pub lane: u16,
    pub color_index: u32,
}

/// One history row: commit metadata plus its pre-computed graph geometry.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CommitNode {
    /// Full hex oid
    pub oid: String,
    /// Abbreviated oid for display
    pub short_oid: String,
    /// First line of the commit message
    pub summary: String,
    pub author_name: String,
    pub author_email: String,
    /// Author time, Unix seconds
    pub author_time: i64,
    /// Parent oids, first parent first
    pub parents: Vec<String>,
    /// Lane occupied by this row
    pub lane: u16,
    /// Colour index of the branch in this lane
    pub color_index: u32,
    /// Lanes still active below this row
    pub below: Vec<CommitLaneSlot>,
    /// Edges running downwards from this row
    pub edges: Vec<CommitGraphEdge>,
    /// Branch / remote / tag badges, already capped by the backend
    pub refs: Vec<CommitRef>,
    /// Whether this commit is the current HEAD
    pub is_head: bool,
}

/// One page of history.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CommitPage {
    pub commits: Vec<CommitNode>,
    /// Whether older commits exist beyond this page
    pub has_more: bool,
    /// Offset to request for the next page
    pub next_offset: usize,
    /// Widest lane count seen while laying out this page (drives the gutter width)
    pub max_lanes: u16,
    /// Resolved HEAD oid; None for an empty repository or an unborn branch
    pub head: Option<String>,
}

/// Kind of change on one side (index or working tree) of a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ChangeKind {
    Added,
    Modified,
    Deleted,
    Renamed,
    TypeChanged,
    Untracked,
    Conflicted,
}

/// One row of the changes list.
///
/// A file can be changed on both sides at once (staged edit plus a further
/// unstaged edit), which is why the two kinds are reported separately instead
/// of collapsing into a single status letter.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FileStatus {
    /// Repository-relative path, forward slashes
    pub path: String,
    /// Previous path for a staged rename
    #[serde(skip_serializing_if = "Option::is_none")]
    pub orig_path: Option<String>,
    /// Change between HEAD and the index
    #[serde(skip_serializing_if = "Option::is_none")]
    pub index_kind: Option<ChangeKind>,
    /// Change between the index and the working tree
    #[serde(skip_serializing_if = "Option::is_none")]
    pub worktree_kind: Option<ChangeKind>,
    pub is_conflicted: bool,
}

/// Working tree snapshot driving the changes panel.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorktreeStatus {
    pub head_branch: Option<String>,
    pub upstream: Option<String>,
    pub ahead: usize,
    pub behind: usize,
    /// No commits yet: unstaging falls back to `git rm --cached`
    pub is_empty: bool,
    /// Sorted by path
    pub files: Vec<FileStatus>,
    pub staged: usize,
    pub unstaged: usize,
    pub untracked: usize,
    pub conflicted: usize,
}

/// Role of one diff line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum DiffLineKind {
    Context,
    Added,
    Removed,
}

/// One rendered diff line.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DiffLine {
    pub kind: DiffLineKind,
    /// 1-based old-side number; None for added lines
    #[serde(skip_serializing_if = "Option::is_none")]
    pub old_no: Option<u32>,
    /// 1-based new-side number; None for removed lines
    #[serde(skip_serializing_if = "Option::is_none")]
    pub new_no: Option<u32>,
    pub text: String,
}

/// One `@@` block. `index` is the position inside `FileDiff::hunks` and is what
/// the frontend sends back to stage a single hunk.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DiffHunk {
    pub index: u32,
    pub old_start: u32,
    pub old_lines: u32,
    pub new_start: u32,
    pub new_lines: u32,
    /// Enclosing function / class context printed after the `@@`
    pub heading: String,
    pub lines: Vec<DiffLine>,
}

/// Structured diff of a single file.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FileDiff {
    /// Repository-relative path, forward slashes
    pub path: String,
    /// True when the diff compares HEAD with the index
    pub staged: bool,
    pub binary: bool,
    /// Too large to render: only the counters below are meaningful
    pub truncated: bool,
    pub is_untracked: bool,
    /// Whether the UI may offer hunk-level staging (whole-file cases cannot)
    pub hunk_stageable: bool,
    pub additions: u32,
    pub deletions: u32,
    pub hunks: Vec<DiffHunk>,
}

/// Result of a successful commit.
///
/// The shell refreshes its snapshot afterwards; these fields exist so the UI can
/// show "committed abc1234" without a second round trip.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CommitResult {
    /// Full hex oid of the new commit
    pub oid: String,
    /// Abbreviated oid for display
    pub short_oid: String,
    /// First line of the message that was just recorded
    pub summary: String,
    /// Branch HEAD points at; None for a detached HEAD
    pub branch: Option<String>,
    /// True when the previous commit was rewritten instead of a new one added
    pub amended: bool,
}

/// Which sync operation produced a report.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum SyncKind {
    Fetch,
    Pull,
    Push,
}

/// Outcome of a fetch / pull / push.
///
/// `lines` holds the informational lines only (progress percentages are
/// filtered out on the backend), newest last.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncReport {
    pub kind: SyncKind,
    /// Remote the operation targeted
    pub remote: String,
    /// Branch checked out when the operation finished
    pub branch: Option<String>,
    /// Upstream of that branch, read back after the operation
    pub upstream: Option<String>,
    pub ahead: usize,
    pub behind: usize,
    pub lines: Vec<String>,
}

/// One line of streamed progress, pushed to the UI while a sync runs.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProgressEvent {
    /// Matches the `taskId` the caller passed to the command
    pub task_id: String,
    pub line: String,
}

/// Result of a successful clone.
///
/// The shell opens the returned path as the current repository; the counters
/// exist so it does not need a second round trip just to label the window.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CloneReport {
    /// Absolute path of the new working tree
    pub path: String,
    /// URL that was cloned
    pub url: String,
    /// Branch checked out after the clone; None for an empty remote
    pub branch: Option<String>,
    /// Short sha of HEAD; None for an empty remote
    pub head_short: Option<String>,
    /// Informational stderr lines, progress filtered out
    pub lines: Vec<String>,
}

/// One stash entry.
///
/// A stash lives in the ref log of `refs/stash` rather than in a list of refs,
/// which is why `index` — not a name — is its identity.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StashEntry {
    /// Index inside `stash@{n}`
    pub index: usize,
    /// Reflog subject, e.g. `WIP on main: 1a2b3c4 message`
    pub message: String,
    /// Full oid of the stash commit
    pub oid: String,
    /// Abbreviated oid
    pub short_oid: String,
    /// Commit time, Unix seconds
    pub time: Option<i64>,
}

/// Stash list snapshot, newest first (git's own order).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StashList {
    pub entries: Vec<StashEntry>,
}

/// Outcome of a stash push.
///
/// Saving an unchanged working tree is not an error — git exits 0 and says so —
/// but the UI should not claim a stash was created, hence `saved`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StashPushOutcome {
    /// False when there was nothing to save
    pub saved: bool,
    pub entries: Vec<StashEntry>,
}

/// State of the commit-graph file that lets a history walk skip inflating every
/// commit object.
///
/// The distinction that matters: libgit2 reads `<objects>/info/commit-graph` and
/// nothing else, while `git gc` writes the split layout under
/// `info/commit-graphs/`. A repository can therefore have a commit-graph and
/// still walk slowly, which is what `present` and `split_chain` together say.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CommitGraphStatus {
    /// The single-file graph libgit2 actually reads exists.
    pub present: bool,
    /// A split chain exists; written by `git gc`, invisible to libgit2.
    pub split_chain: bool,
    /// Commits covered by the single-file graph; 0 when there is none.
    pub commits: u64,
    pub size_bytes: u64,
    /// File modification time, unix seconds.
    pub written_at: Option<i64>,
    /// Why the file cannot be used, when it exists but does not parse.
    pub problem: Option<String>,
}

/// One tag.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TagInfo {
    pub name: String,
    /// Short sha of the commit the tag resolves to
    pub target_short: String,
    /// Annotated tags carry their own message, tagger and date
    pub annotated: bool,
    /// Annotation subject; None for a lightweight tag
    pub message: Option<String>,
    /// Tagger time for annotated tags, commit time otherwise
    pub time: Option<i64>,
    /// Whether the tag points at HEAD
    pub at_head: bool,
}

/// Tag list snapshot, newest first.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TagList {
    pub tags: Vec<TagInfo>,
}

/// A contiguous run of lines that one commit owns.
///
/// Hunks rather than per-line rows: the author and the subject are identical for
/// every line of a run, and repeating them a thousand times is what turns a
/// 5000-line file into a megabyte of IPC payload.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BlameHunk {
    /// 1-based line number of the first line in the blamed revision
    pub start_line: u32,
    /// Commit the lines are attributed to
    pub oid: String,
    pub short_oid: String,
    pub author: String,
    /// Author time, Unix seconds
    pub time: i64,
    /// Subject of the blaming commit
    pub summary: String,
    /// Line text, in order
    pub lines: Vec<String>,
}

/// Result of blaming one file at one revision.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BlameReport {
    /// Repository-relative path, forward slashes
    pub path: String,
    /// Revision as the caller named it (`HEAD` when it was omitted)
    pub rev: String,
    /// Abbreviated oid of the commit that was blamed
    pub rev_short: String,
    /// The file is binary or too large to decode, so there are no lines
    pub binary: bool,
    /// Lines were cut off at the payload limit
    pub truncated: bool,
    /// Line count of the whole file, even when the payload was cut
    pub total_lines: usize,
    /// Distinct commits owning at least one returned line
    pub commit_count: usize,
    pub hunks: Vec<BlameHunk>,
}

/// What to do with one commit in an interactive rebase.
///
/// `Squash` folds a commit into the previous one and keeps both messages;
/// `Fixup` folds it in and discards its message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RebaseAction {
    Pick,
    Reword,
    Squash,
    Fixup,
    Drop,
}

/// One commit as the user arranged it in the rebase dialog.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RebaseStep {
    /// Full hex oid of the commit being replayed
    pub oid: String,
    pub action: RebaseAction,
    /// New message for `Reword`; ignored for every other action
    #[serde(default)]
    pub message: Option<String>,
}

/// One commit in the plan, oldest first.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RebaseCommit {
    pub oid: String,
    pub short_oid: String,
    /// First line of the message
    pub summary: String,
    /// Full message, prefilled when the row is switched to reword
    pub message: String,
    pub author: String,
    /// Author time, Unix seconds
    pub time: i64,
}

/// The commits an interactive rebase would replay, oldest first.
///
/// Oldest first is git's own todo order and the only order in which squash and
/// fixup mean anything, so the dialog never has to reverse it.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RebasePlan {
    /// Target the branch is replayed onto, as the caller named it
    pub upstream: String,
    pub upstream_short: String,
    /// Branch being rewritten; None for a detached HEAD
    pub branch: Option<String>,
    pub commits: Vec<RebaseCommit>,
}

/// A multi-step operation that can be left half-finished.
///
/// These four share one trait that matters to the UI: git parks the repository
/// in a special state, refuses most other writes, and needs an explicit
/// continue / skip / abort. Treating them as one concept keeps the banner, the
/// conflict list and the guards in one place instead of four.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum RepoOperationKind {
    Merge,
    Rebase,
    CherryPick,
    Revert,
}

/// How the two sides disagree on one path.
///
/// Derived from which of the three index stages exist, which is also how git
/// itself decides what to print: a missing stage is the whole difference
/// between "both modified" and "we deleted it".
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ConflictKind {
    /// All three stages present: both sides changed the file
    BothModified,
    /// No common ancestor: both sides added a file with the same name
    BothAdded,
    /// We deleted it, they changed it
    DeletedByUs,
    /// They deleted it, we changed it
    DeletedByThem,
    /// Both sides deleted it (left in the index by some tools)
    BothDeleted,
    /// Added on our side only, already present on theirs
    AddedByUs,
    /// Added on their side only, already present on ours
    AddedByThem,
}

/// One conflicted path.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConflictEntry {
    /// Repository-relative path, forward slashes
    pub path: String,
    pub kind: ConflictKind,
}

/// Everything the UI needs to explain "you are in the middle of something".
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OperationState {
    /// False when the repository is clean; every other field is then empty
    pub in_progress: bool,
    pub kind: Option<RepoOperationKind>,
    /// Branch HEAD points at while the operation runs
    pub branch: Option<String>,
    /// What is being brought in: the merged branch, the rebase target, the
    /// cherry-picked commit
    pub target: Option<String>,
    /// One line describing the operation, taken from git's own message file
    pub summary: Option<String>,
    /// Step counter for rebase / cherry-pick sequences (1-based)
    pub step: Option<u32>,
    pub total: Option<u32>,
    /// Conflicted paths, sorted; empty means only "continue" is left
    pub conflicts: Vec<ConflictEntry>,
}

/// The three versions of a conflicted file.
///
/// `ours` / `theirs` are the *index* blobs, not the working tree copy: the
/// working tree is where git wrote its conflict markers, and re-reading that
/// would show the markers instead of either side.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConflictSides {
    pub path: String,
    pub kind: ConflictKind,
    /// Common ancestor; None for an add/add conflict
    pub base: Option<String>,
    pub ours: Option<String>,
    pub theirs: Option<String>,
    /// At least one side is binary, so text sides are omitted
    pub binary: bool,
    /// A side was too large to send and was cut off
    pub truncated: bool,
    /// The working tree copy still contains `<<<<<<<` markers
    pub markers: bool,
}

/// Result of starting or advancing an operation.
///
/// A conflict is a normal outcome, not an error: the operation is still running
/// and the user has work to do. Only a genuine failure (dirty tree, unknown
/// revision) becomes an `Err`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OperationOutcome {
    /// True when git stopped on a conflict
    pub conflicted: bool,
    /// Informational git output lines, progress filtered out
    pub lines: Vec<String>,
    /// Snapshot read back after the run
    pub operation: OperationState,
}

/// What to do with one conflicted file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ConflictResolution {
    /// Keep our version, discard theirs
    Ours,
    /// Keep their version, discard ours
    Theirs,
    /// The user edited the file by hand: only stage it
    MarkResolved,
}

/// Persisted user settings.
///
/// Only the git executable is configurable in P0: everything else is derived from
/// the repository itself. Unknown fields written by a newer version are ignored
/// on read, and a missing file means "all defaults".
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    /// Absolute path of the git executable; None means "search PATH"
    pub git_path: Option<String>,
}

/// A git executable found on this machine.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GitCandidate {
    pub path: String,
    pub version: String,
    /// Whether the 2.30 write minimum is met
    pub meets_minimum: bool,
}
