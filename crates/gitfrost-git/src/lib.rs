//! Git engine adapter layer.
//!
//! Engine split (red line R2, see section 3 of the technical design):
//! - **Read**: status / log / refs / tags / config / blob / tree / blame -> `git2`
//!   (in-process, reuses the index stat cache; high-frequency calls must not pay
//!   the cost of spawning a child process)
//! - **Write**: commit / merge / rebase / reset / stash / fetch / push / clone -> `git` CLI
//!   (libgit2 does not run hooks, and LFS filters plus `commit.gpgsign` would all
//!   have to be reimplemented)
//!
//! CLI parsing hard constraint: always `-c core.quotepath=false` plus `-z`
//! (NUL-separated) so CJK / space / emoji / newline paths survive. This decision
//! has to be in place from the very first line of parsing code.
//!
//! Current state: git version probing, repository open (read-only snapshot),
//! branch listing and branch operations, paged commit history with graph
//! geometry, working tree status, single-file diffs, staging, commits,
//! fetch / pull / push with streamed progress, cloning, stashes, tags,
//! merge / rebase / cherry-pick with conflict detection and resolution,
//! per-line blame, interactive rebase through a self-re-entering editor helper,
//! and commit-graph maintenance.

use std::fmt;
use std::path::Path;

use git2::{BranchType, Oid, Repository, Status, StatusOptions};
use gitfrost_ipc::{ErrCode, IpcError, IpcResult, RemoteInfo, RepoInfo, RepoStatusStat};

mod blame;
mod branch;
mod cli;
mod clone;
mod commit;
mod commitgraph;
mod conflict;
mod diff;
pub mod editor;
mod history;
mod interactive;
mod merge;
mod operation;
mod stash;
mod status;
mod sync;
mod tag;

#[cfg(test)]
mod testutil;

pub use blame::blame_file;
pub use branch::{create_branch, delete_branch, list_branches, rename_branch, switch_branch};
pub use cli::{configured_git, detect_git, git_candidates, set_configured_git};
pub use clone::clone_repo;
pub use commit::{commit, last_commit_message};
pub use commitgraph::{commit_graph_status, write_commit_graph};
pub use conflict::{conflict_sides, resolve_conflict};
pub use diff::{file_diff, stage_hunk, stage_paths, unstage_hunk, unstage_paths};
pub use history::history_page;
pub use interactive::{rebase_interactive, rebase_plan};
pub use merge::{
    cherry_pick, merge_start, operation_abort, operation_continue, operation_skip, rebase_start,
};
pub use operation::read_operation;
pub use stash::{stash_apply, stash_drop, stash_list, stash_push};
pub use status::read_status;
pub use sync::{fetch, pull, push};
pub use tag::{tag_create, tag_delete, tag_list, tag_push};

/// Minimum usable git version: below this, write operations are disabled while
/// read-only features keep working (see risk R9).
pub const MINIMUM_GIT: GitVersion = GitVersion {
    major: 2,
    minor: 30,
    patch: 0,
};

/// Semantic git version.
///
/// `git --version` on Windows prints something like `git version 2.43.0.windows.1`;
/// the fourth segment is a distribution suffix and never takes part in comparisons.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct GitVersion {
    pub major: u32,
    pub minor: u32,
    pub patch: u32,
}

impl GitVersion {
    /// Extracts the version number from raw `git --version` output.
    ///
    /// Tolerates the prefix (`git version `), distribution suffixes
    /// (`.windows.1` / `.apple.1`) and a missing patch segment (`2.30` -> `2.30.0`).
    pub fn parse(raw: &str) -> Option<Self> {
        let token = raw
            .split_whitespace()
            .find(|part| part.starts_with(|c: char| c.is_ascii_digit()))?;

        let mut parts = token.split('.');
        let major = parts.next()?.parse().ok()?;
        let minor = parts.next().unwrap_or("0").parse().ok()?;
        let patch = parts
            .next()
            .map(|p| p.trim_end_matches(|c: char| !c.is_ascii_digit()))
            .unwrap_or("0")
            .parse()
            .unwrap_or(0);

        Some(Self {
            major,
            minor,
            patch,
        })
    }

    /// Whether this version satisfies the minimum required for write operations.
    pub fn meets_minimum(&self) -> bool {
        *self >= MINIMUM_GIT
    }
}

impl fmt::Display for GitVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

/// Index-side change bits (staged).
const INDEX_FLAGS: Status = Status::INDEX_NEW
    .union(Status::INDEX_MODIFIED)
    .union(Status::INDEX_DELETED)
    .union(Status::INDEX_RENAMED)
    .union(Status::INDEX_TYPECHANGE);

/// Working-tree-side change bits (unstaged). `WT_NEW` counts as untracked and is
/// excluded from this mask.
const WT_FLAGS: Status = Status::WT_MODIFIED
    .union(Status::WT_DELETED)
    .union(Status::WT_RENAMED)
    .union(Status::WT_TYPECHANGE);

/// Opens a repository and returns a read-only snapshot.
///
/// Uses `Repository::discover`, so passing any subdirectory inside the repository
/// also works — that is part of the "open repository" experience (users commonly
/// select something like `src/`).
///
/// Read-only: does not touch the index, does not write any file.
pub fn open_repo(path: &Path) -> IpcResult<RepoInfo> {
    let repo = discover(path)?;

    let git_dir = repo.path().to_path_buf();
    let workdir = repo.workdir().map(Path::to_path_buf);
    let is_bare = repo.is_bare();
    let is_empty = repo.is_empty().unwrap_or(false);

    // Display path: the git directory for bare repositories, the working tree otherwise
    let root = workdir.as_deref().unwrap_or(&git_dir);
    let display_path = normalize(root);
    let name = root
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| display_path.clone());

    let (head_branch, head_short, head_summary, head_time) = read_head(&repo);

    let (upstream, ahead, behind) = read_tracking(&repo, head_branch.as_deref());

    Ok(RepoInfo {
        path: display_path,
        git_dir: normalize(&git_dir),
        name,
        head_branch,
        head_short,
        head_summary,
        head_time,
        upstream,
        ahead,
        behind,
        is_bare,
        is_empty,
        status: read_status_stat(&repo),
        remotes: read_remotes(&repo),
        branch_count: repo
            .branches(Some(BranchType::Local))
            .map(|iter| iter.flatten().count())
            .unwrap_or(0),
        tag_count: repo
            .tag_names(None)
            .map(|names| names.iter().flatten().count())
            .unwrap_or(0),
    })
}

/// Discovers a repository by walking upwards, with unified error mapping.
///
/// `open_repo` and the branch module share this entry point so the error-code
/// mapping cannot drift between them.
pub(crate) fn discover(path: &Path) -> IpcResult<Repository> {
    if !path.exists() {
        return Err(IpcError::new(
            ErrCode::NotFound,
            format!("path does not exist: {}", path.display()),
        ));
    }

    Repository::discover(path).map_err(|err| match err.code() {
        git2::ErrorCode::NotFound => IpcError::new(
            ErrCode::NotARepo,
            format!("{} is not a Git repository", path.display()),
        )
        .with_hint(
            "pick the directory that contains .git, or any subdirectory inside the repository",
        ),
        _ => IpcError::new(ErrCode::Internal, err.message().to_string()),
    })
}

/// Reads HEAD's branch name, short sha, subject line and commit time.
///
/// For an empty repository HEAD points at a branch that does not exist yet and
/// `repo.head()` returns `UnbornBranch`; that is treated as "no HEAD" rather than
/// an error.
pub(crate) fn read_head(
    repo: &Repository,
) -> (Option<String>, Option<String>, Option<String>, Option<i64>) {
    let Ok(head) = repo.head() else {
        return (None, None, None, None);
    };

    let branch = if head.is_branch() {
        // git2 0.21: shorthand() changed from Option<&str> to Result<&str, Error>
        head.shorthand().ok().map(str::to_string)
    } else {
        None
    };

    let commit = head.peel_to_commit().ok();
    let short = commit.as_ref().map(|c| short_oid(c.id()));
    let summary = commit
        .as_ref()
        // git2 0.21: summary() -> Result<Option<&str>, Error>
        .and_then(|c| c.summary().ok().flatten())
        .map(str::to_string);
    let time = commit.as_ref().map(|c| c.time().seconds());

    (branch, short, summary, time)
}

/// Reads the upstream branch plus ahead / behind counters.
///
/// When there is no upstream (a new branch that was never pushed) this returns
/// `(None, 0, 0)` instead of an error.
pub(crate) fn read_tracking(
    repo: &Repository,
    branch: Option<&str>,
) -> (Option<String>, usize, usize) {
    let Some(branch_name) = branch else {
        return (None, 0, 0);
    };

    let Ok(local) = repo.find_branch(branch_name, BranchType::Local) else {
        return (None, 0, 0);
    };

    let Ok(upstream) = local.upstream() else {
        return (None, 0, 0);
    };

    let upstream_name = upstream.name().ok().flatten().map(str::to_string);

    let (ahead, behind) = match (local.get().target(), upstream.get().target()) {
        (Some(local_oid), Some(upstream_oid)) => repo
            .graph_ahead_behind(local_oid, upstream_oid)
            .unwrap_or((0, 0)),
        _ => (0, 0),
    };

    (upstream_name, ahead, behind)
}

/// Counts working tree status entries for the repository snapshot.
///
/// With file-level detail the snapshot only needs the four counters; the
/// changes panel asks `status::read_status` for the rows.
///
/// Classification rules:
/// - Conflicts are counted separately and excluded from staged / unstaged
///   (a conflicted file shows up in both views; counting it twice inflates the numbers)
/// - `WT_NEW` counts as untracked
/// - Everything else is split into index-side and working-tree-side counters
fn read_status_stat(repo: &Repository) -> RepoStatusStat {
    let mut opts = StatusOptions::new();
    opts.include_untracked(true)
        .recurse_untracked_dirs(true)
        .include_ignored(false)
        .exclude_submodules(true);

    let Ok(statuses) = repo.statuses(Some(&mut opts)) else {
        return RepoStatusStat::default();
    };

    let mut stat = RepoStatusStat::default();
    for entry in statuses.iter() {
        let s = entry.status();

        if s.is_conflicted() {
            stat.conflicted += 1;
            continue;
        }

        if s.contains(Status::WT_NEW) {
            stat.untracked += 1;
            continue;
        }

        if s.intersects(INDEX_FLAGS) {
            stat.staged += 1;
        }
        if s.intersects(WT_FLAGS) {
            stat.unstaged += 1;
        }
    }

    stat
}

/// Reads the remote list. Remotes without a readable URL are kept with an empty
/// URL so the UI can still show the name.
fn read_remotes(repo: &Repository) -> Vec<RemoteInfo> {
    let Ok(names) = repo.remotes() else {
        return Vec::new();
    };

    names
        .iter()
        // Item is Result<Option<&str>, Error>: skip non-UTF-8 names and read failures alike
        .filter_map(|item| item.ok().flatten())
        .map(|name| RemoteInfo {
            name: name.to_string(),
            url: repo
                .find_remote(name)
                .ok()
                // git2 0.21: url() -> Result<&str, Error> and it borrows the Remote,
                // so the conversion to String must happen inside the closure
                .and_then(|r| r.url().ok().map(str::to_string))
                .unwrap_or_default(),
        })
        .collect()
}

/// Short sha (7 characters).
pub(crate) fn short_oid(oid: Oid) -> String {
    let full = oid.to_string();
    full[..7.min(full.len())].to_string()
}

/// Converts a path into a display string.
///
/// Non-UTF-8 bytes (legacy GBK directories on Windows) become replacement
/// characters — a known trade-off at the IPC boundary; section 9.1 of the design
/// calls for a byte-array channel later. For now the only guarantee is "never panic".
pub(crate) fn normalize(path: &Path) -> String {
    let raw = path.to_string_lossy().into_owned();
    // git2's discover / repo.path() return mixed forward slashes (`C:/a/b`), which
    // clashes with native Windows backslashes and shows up as mixed separators.
    let text = if cfg!(windows) {
        raw.replace('/', "\\")
    } else {
        raw
    };
    // Strip trailing separators on Windows so the frontend can join paths; drive
    // roots (`D:\`) are preserved.
    if text.len() > 3 {
        text.trim_end_matches(['\\', '/']).to_string()
    } else {
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_windows_build_suffix() {
        let v = GitVersion::parse("git version 2.43.0.windows.1").unwrap();
        assert_eq!(
            v,
            GitVersion {
                major: 2,
                minor: 43,
                patch: 0
            }
        );
        assert!(v.meets_minimum());
    }

    #[test]
    fn parses_macos_suffix() {
        let v = GitVersion::parse("git version 2.39.3 (Apple Git-146)").unwrap();
        assert_eq!(v.major, 2);
        assert_eq!(v.minor, 39);
    }

    #[test]
    fn tolerates_missing_patch() {
        let v = GitVersion::parse("git version 2.30").unwrap();
        assert_eq!(
            v,
            GitVersion {
                major: 2,
                minor: 30,
                patch: 0
            }
        );
        assert!(v.meets_minimum());
    }

    #[test]
    fn rejects_too_old() {
        let v = GitVersion::parse("git version 2.17.1").unwrap();
        assert!(!v.meets_minimum());
    }

    #[test]
    fn rejects_garbage() {
        assert!(GitVersion::parse("fatal: not a git command").is_none());
    }
}

/// Integration tests for `open_repo`: they run against real temporary
/// repositories instead of mocks.
///
/// Every case creates its own directory and cleans it up; the `Repository` handle
/// must be dropped first, otherwise the directory cannot be removed on Windows
/// (open file handles).
#[cfg(test)]
mod repo_tests {
    use std::fs;
    use std::path::{Path, PathBuf};

    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let mut path = std::env::temp_dir();
        path.push(format!("gitfrost-test-{}-{}", tag, std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("failed to create temp dir");
        path
    }

    /// Creates a repository with a first commit and returns (dir, commit oid).
    fn init_repo_with_commit(tag: &str) -> (PathBuf, Oid) {
        let dir = temp_dir(tag);
        let repo = Repository::init(&dir).expect("init failed");

        fs::write(dir.join("a.txt"), "hello\n").expect("failed to write file");
        let mut index = repo.index().expect("index failed");
        index.add_path(Path::new("a.txt")).expect("add failed");
        index.write().expect("index write failed");
        let tree_id = index.write_tree().expect("write_tree failed");
        let tree = repo.find_tree(tree_id).expect("find_tree failed");
        let sig =
            git2::Signature::now("gitfrost", "test@gitfrost.local").expect("signature failed");
        let oid = repo
            .commit(Some("HEAD"), &sig, &sig, "first commit", &tree, &[])
            .expect("commit failed");

        drop(tree);
        drop(index);
        drop(repo);
        (dir, oid)
    }

    #[test]
    fn opens_empty_repo() {
        let dir = temp_dir("empty");
        Repository::init(&dir).expect("init failed");

        let info = open_repo(&dir).expect("open_repo should succeed");
        assert!(info.is_empty, "a freshly created repository is empty");
        assert!(
            info.head_short.is_none(),
            "an empty repository has no HEAD commit"
        );
        assert_eq!(info.status.untracked, 0);
        assert_eq!(info.branch_count, 0);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn reads_head_summary_and_short_sha() {
        let (dir, oid) = init_repo_with_commit("head");
        let expected = oid.to_string();

        let info = open_repo(&dir).expect("open_repo should succeed");
        assert!(!info.is_empty);
        assert_eq!(info.head_short.as_deref(), Some(&expected[..7]));
        assert_eq!(info.head_summary.as_deref(), Some("first commit"));
        assert!(info.head_time.is_some());
        assert_eq!(info.status.staged, 0);
        assert_eq!(info.status.unstaged, 0);
        assert_eq!(info.status.untracked, 0);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn distinguishes_staged_unstaged_untracked() {
        let (dir, _) = init_repo_with_commit("status");

        // Untracked
        fs::write(dir.join("new.txt"), "x").unwrap();
        let info = open_repo(&dir).unwrap();
        assert_eq!(info.status.untracked, 1);
        assert_eq!(info.status.staged, 0);
        assert_eq!(info.status.unstaged, 0);

        // Modify a tracked file without staging -> unstaged
        fs::write(dir.join("a.txt"), "changed\n").unwrap();
        let info = open_repo(&dir).unwrap();
        assert_eq!(
            info.status.unstaged, 1,
            "a tracked modification counts as unstaged"
        );
        assert_eq!(info.status.untracked, 1);

        // After add -> staged
        {
            let repo = Repository::open(&dir).unwrap();
            let mut index = repo.index().unwrap();
            index.add_path(Path::new("a.txt")).unwrap();
            index.write().unwrap();
        }
        let info = open_repo(&dir).unwrap();
        assert_eq!(info.status.staged, 1, "after add it counts as staged");
        assert_eq!(info.status.unstaged, 0);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn discovers_from_nested_subdir() {
        let dir = temp_dir("nested");
        Repository::init(&dir).expect("init failed");
        let nested = dir.join("src").join("deep");
        fs::create_dir_all(&nested).unwrap();

        let info = open_repo(&nested).expect("a subdirectory should discover the repository");
        assert_eq!(
            info.path,
            normalize(&dir),
            "should resolve to the repo root, not the subdir"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_plain_directory() {
        let dir = temp_dir("plain");
        let err = open_repo(&dir).expect_err("a plain directory should fail");
        assert!(matches!(err.code, ErrCode::NotARepo));
        assert!(err.hint.is_some(), "an actionable hint should be provided");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_missing_path() {
        let dir = temp_dir("missing");
        let gone = dir.join("does-not-exist");
        let err = open_repo(&gone).expect_err("a missing path should fail");
        assert!(matches!(err.code, ErrCode::NotFound));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn normalizes_trailing_separator() {
        assert_eq!(normalize(Path::new("D:\\work\\repo\\")), "D:\\work\\repo");
        assert_eq!(normalize(Path::new("D:\\work\\repo")), "D:\\work\\repo");
        // A drive root must not be trimmed down to "D:"
        assert_eq!(normalize(Path::new("D:\\")), "D:\\");
    }
}
