//! GitFrost cross-language contract layer.
//!
//! Naming boundary (decision D1): Rust internals follow the official style
//! (`snake_case` / `CamelCase`), but **everything crossing IPC is camelCase** so
//! the TypeScript side stays uniformly camelCase.

use serde::Serialize;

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
