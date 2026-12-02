//! Branches: **reads go through git2, writes go through the git CLI**.
//!
//! Reads (listing): `repo.branches(Local)` runs in-process together with upstream
//! ahead/behind counters, so sidebar scrolling and refreshes never pay for a child
//! process.
//!
//! Writes (create / switch / delete / rename): all delegated to the git CLI —
//! switching branches fires the `post-checkout` hook and libgit2 does not.

use std::path::{Path, PathBuf};

use git2::{BranchType, Oid, Repository};
use gitfrost_ipc::{BranchInfo, BranchList, ErrCode, IpcError, IpcResult};

use crate::cli;

/// Lists local branches.
pub fn list_branches(path: &Path) -> IpcResult<BranchList> {
    let repo = crate::discover(path)?;
    let head = current_branch(&repo);

    let branches = repo
        .branches(Some(BranchType::Local))
        .map_err(|err| IpcError::new(ErrCode::Internal, err.message().to_string()))?;

    let mut local = Vec::new();
    for item in branches {
        let Ok((branch, _)) = item else {
            // A single unreadable branch must not break the whole sidebar; skip it.
            continue;
        };

        // git2 0.21: name() -> Result<Option<&str>, Error>; non-UTF-8 names yield None
        let Some(name) = branch.name().ok().flatten().map(str::to_string) else {
            continue;
        };

        let is_head = branch.is_head();
        let (upstream, ahead, behind) = read_tracking(&repo, &branch);
        let (tip_short, tip_summary, tip_time) = read_tip(&repo, branch.get().target());

        local.push(BranchInfo {
            name,
            is_head,
            upstream,
            ahead,
            behind,
            tip_short,
            tip_summary,
            tip_time,
        });
    }

    // Sort by name, case-insensitive. The current branch is highlighted by the
    // frontend without changing the order — ordering that follows HEAD would make
    // the whole sidebar jump after every switch.
    local.sort_by_key(|b| b.name.to_lowercase());

    Ok(BranchList { local, head })
}

/// Creates a branch. With `checkout = true` it switches to the new branch right
/// away (`git switch -c`).
///
/// An empty `start_point` means "from the current HEAD"; a remote reference such
/// as `origin/main` is also accepted, in which case git sets up upstream tracking.
pub fn create_branch(
    path: &Path,
    name: &str,
    start_point: Option<&str>,
    checkout: bool,
) -> IpcResult<BranchList> {
    cli::ensure_write_ready()?;
    let name = validate_name(name)?;
    let start = match start_point.map(str::trim).filter(|s| !s.is_empty()) {
        Some(point) if point.starts_with('-') => {
            return Err(IpcError::new(
                ErrCode::InvalidName,
                format!("start point cannot begin with -: {point}"),
            ));
        }
        other => other,
    };

    let root = repo_root(path)?;
    let mut args = vec![if checkout { "switch" } else { "branch" }];
    if checkout {
        args.push("-c");
    }
    args.push(&name);
    if let Some(point) = start {
        args.push(point);
    }

    cli::run_git(&root, &args)?;
    list_branches(path)
}

/// Switches branches (`git switch`).
pub fn switch_branch(path: &Path, name: &str) -> IpcResult<BranchList> {
    cli::ensure_write_ready()?;
    let name = validate_name(name)?;
    let root = repo_root(path)?;

    cli::run_git(&root, &["switch", &name])?;
    list_branches(path)
}

/// Deletes a branch. With `force = false` git refuses to delete unmerged branches.
pub fn delete_branch(path: &Path, name: &str, force: bool) -> IpcResult<BranchList> {
    cli::ensure_write_ready()?;
    let name = validate_name(name)?;
    let root = repo_root(path)?;

    cli::run_git(&root, &["branch", if force { "-D" } else { "-d" }, &name])?;
    list_branches(path)
}

/// Renames a branch (`git branch -m`; the current checkout is unaffected).
pub fn rename_branch(path: &Path, old_name: &str, new_name: &str) -> IpcResult<BranchList> {
    cli::ensure_write_ready()?;
    let old_name = validate_name(old_name)?;
    let new_name = validate_name(new_name)?;
    let root = repo_root(path)?;

    cli::run_git(&root, &["branch", "-m", &old_name, &new_name])?;
    list_branches(path)
}

/// Branch name validation.
///
/// Rejects obviously bad input first, then delegates to
/// `git_branch_name_is_valid` (equivalent to `git check-ref-format --branch`)
/// instead of reimplementing the ref rules.
fn validate_name(name: &str) -> IpcResult<String> {
    let trimmed = name.trim();

    if trimmed.is_empty() {
        return Err(
            IpcError::new(ErrCode::InvalidName, "branch name cannot be empty")
                .with_hint("for example feat/branch-sidebar"),
        );
    }
    if trimmed.starts_with('-') {
        return Err(IpcError::new(
            ErrCode::InvalidName,
            format!("branch name cannot begin with -: {trimmed}"),
        ));
    }

    match git2::Branch::name_is_valid(trimmed) {
        Ok(true) => Ok(trimmed.to_string()),
        Ok(false) => Err(IpcError::new(
            ErrCode::InvalidName,
            format!("{trimmed} is not a valid branch name"),
        )
        .with_hint("cannot contain spaces, `..`, `~`, `^`, `:`, `?`, `*`, `[`, `\\`, and cannot end with `/` or `.`")),
        Err(err) => Err(IpcError::new(ErrCode::Internal, err.message().to_string())),
    }
}

/// Resolves the working directory for CLI calls: the working tree for a normal
/// repository, the `.git` directory itself for a bare one.
///
/// Shared with the status / diff modules so every CLI call runs from the same
/// place.
pub(crate) fn repo_root(path: &Path) -> IpcResult<PathBuf> {
    let repo = crate::discover(path)?;
    Ok(repo
        .workdir()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| repo.path().to_path_buf()))
}

fn current_branch(repo: &Repository) -> Option<String> {
    let head = repo.head().ok()?;
    if !head.is_branch() {
        return None;
    }
    head.shorthand().ok().map(str::to_string)
}

fn read_tracking(repo: &Repository, branch: &git2::Branch<'_>) -> (Option<String>, usize, usize) {
    let Ok(upstream) = branch.upstream() else {
        return (None, 0, 0);
    };
    let name = upstream.name().ok().flatten().map(str::to_string);

    let (ahead, behind) = match (branch.get().target(), upstream.get().target()) {
        (Some(local), Some(up)) => repo.graph_ahead_behind(local, up).unwrap_or((0, 0)),
        _ => (0, 0),
    };

    (name, ahead, behind)
}

fn read_tip(repo: &Repository, oid: Option<Oid>) -> (Option<String>, Option<String>, Option<i64>) {
    let Some(oid) = oid else {
        return (None, None, None);
    };
    let Ok(commit) = repo.find_commit(oid) else {
        return (Some(crate::short_oid(oid)), None, None);
    };

    (
        Some(crate::short_oid(oid)),
        commit.summary().ok().flatten().map(str::to_string),
        Some(commit.time().seconds()),
    )
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::{Path, PathBuf};

    use super::*;

    fn temp_repo(tag: &str) -> PathBuf {
        let mut path = std::env::temp_dir();
        path.push(format!("gitfrost-branch-{}-{}", tag, std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("failed to create temp dir");
        Repository::init(&path).expect("init failed");
        path
    }

    /// Writes a file and commits it to HEAD, returning the commit oid. Every git2
    /// handle is released when the function returns, otherwise the directory stays
    /// occupied on Windows and both CLI calls and cleanup fail.
    fn commit_file(dir: &Path, file: &str, content: &str, message: &str) -> Oid {
        let repo = Repository::open(dir).expect("open failed");
        fs::write(dir.join(file), content).expect("failed to write file");

        let mut index = repo.index().expect("index failed");
        index.add_path(Path::new(file)).expect("add failed");
        index.write().expect("index write failed");
        let tree_id = index.write_tree().expect("write_tree failed");
        let tree = repo.find_tree(tree_id).expect("find_tree failed");

        let sig =
            git2::Signature::now("gitfrost", "test@gitfrost.local").expect("signature failed");
        let parents: Vec<git2::Commit> = repo
            .head()
            .ok()
            .and_then(|h| h.peel_to_commit().ok())
            .into_iter()
            .collect();
        let parent_refs: Vec<&git2::Commit> = parents.iter().collect();

        repo.commit(Some("HEAD"), &sig, &sig, message, &tree, &parent_refs)
            .expect("commit failed")
    }

    fn head_name(path: &Path) -> String {
        list_branches(path)
            .expect("list failed")
            .head
            .expect("there should be a current branch")
    }

    /// Skips write-path cases when no usable git is installed (reads stay testable).
    fn git_ready() -> bool {
        match cli::detect_git(None) {
            Ok(env) => env.meets_minimum,
            Err(_) => false,
        }
    }

    #[test]
    fn lists_branches_with_tip_info() {
        let dir = temp_repo("list");
        commit_file(&dir, "a.txt", "hello\n", "first commit");
        let base = head_name(&dir);

        if git_ready() {
            create_branch(&dir, "feat/x", None, false).expect("failed to create branch");
        }

        let list = list_branches(&dir).expect("list failed");
        assert_eq!(list.head.as_deref(), Some(base.as_str()));
        assert!(!list.local.is_empty());

        let current = list
            .local
            .iter()
            .find(|b| b.name == base)
            .expect("the current branch should be in the list");
        assert!(
            current.is_head,
            "the current branch should be flagged is_head"
        );
        assert_eq!(current.tip_summary.as_deref(), Some("first commit"));
        assert!(current.tip_short.is_some());
        assert!(current.tip_time.is_some());
        assert!(
            current.upstream.is_none(),
            "a temp repository has no upstream"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn creates_without_checkout() {
        if !git_ready() {
            eprintln!("skip: no usable git on this machine");
            return;
        }
        let dir = temp_repo("create-keep");
        commit_file(&dir, "a.txt", "hello\n", "first commit");
        let base = head_name(&dir);

        let list = create_branch(&dir, "dev", None, false).expect("failed to create branch");
        assert_eq!(
            list.head.as_deref(),
            Some(base.as_str()),
            "should not switch branches"
        );
        assert!(list.local.iter().any(|b| b.name == "dev"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn creates_and_switches() {
        if !git_ready() {
            eprintln!("skip: no usable git on this machine");
            return;
        }
        let dir = temp_repo("create-switch");
        commit_file(&dir, "a.txt", "hello\n", "first commit");

        let list = create_branch(&dir, "feat/sidebar", None, true).expect("create+switch failed");
        assert_eq!(list.head.as_deref(), Some("feat/sidebar"));
        assert!(
            list.local
                .iter()
                .any(|b| b.name == "feat/sidebar" && b.is_head)
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_duplicate_branch() {
        if !git_ready() {
            eprintln!("skip: no usable git on this machine");
            return;
        }
        let dir = temp_repo("dup");
        commit_file(&dir, "a.txt", "hello\n", "first commit");
        create_branch(&dir, "dev", None, false).expect("the first create should succeed");

        let err = create_branch(&dir, "dev", None, false).expect_err("a duplicate should fail");
        assert!(
            matches!(err.code, ErrCode::AlreadyExists),
            "got {:?}",
            err.code
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_invalid_names() {
        let dir = temp_repo("invalid");
        commit_file(&dir, "a.txt", "hello\n", "first commit");

        for bad in ["", "   ", "has space", "a..b", "-dash"] {
            let err = create_branch(&dir, bad, None, false)
                .expect_err(&format!("{bad:?} should be rejected"));
            assert!(
                matches!(err.code, ErrCode::InvalidName),
                "{bad:?} produced error code {:?}",
                err.code
            );
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn switch_refuses_dirty_worktree() {
        if !git_ready() {
            eprintln!("skip: no usable git on this machine");
            return;
        }
        let dir = temp_repo("dirty");
        commit_file(&dir, "a.txt", "hello\n", "first commit");
        create_branch(&dir, "old", None, false).expect("failed to create branch");

        // Commit once more on the mainline, then dirty the working tree
        commit_file(&dir, "a.txt", "hello again\n", "second commit");
        fs::write(dir.join("a.txt"), "uncommitted\n").expect("failed to dirty the file");

        let err =
            switch_branch(&dir, "old").expect_err("switching with a dirty tree should be refused");
        assert!(
            matches!(err.code, ErrCode::DirtyWorktree),
            "got error code {:?}, message={}",
            err.code,
            err.message
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn deletes_merged_branch() {
        if !git_ready() {
            eprintln!("skip: no usable git on this machine");
            return;
        }
        let dir = temp_repo("delete-merged");
        commit_file(&dir, "a.txt", "hello\n", "first commit");
        create_branch(&dir, "temp", None, false).expect("failed to create branch");

        let list =
            delete_branch(&dir, "temp", false).expect("deleting a merged branch should succeed");
        assert!(!list.local.iter().any(|b| b.name == "temp"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn unmerged_branch_needs_force() {
        if !git_ready() {
            eprintln!("skip: no usable git on this machine");
            return;
        }
        let dir = temp_repo("unmerged");
        commit_file(&dir, "a.txt", "hello\n", "first commit");

        create_branch(&dir, "work", None, true).expect("failed to create branch");
        commit_file(&dir, "b.txt", "branch only\n", "branch commit");

        // Move to another branch before deleting `work`, otherwise we delete the current one
        let list = list_branches(&dir).expect("list failed");
        let other = list
            .local
            .iter()
            .find(|b| b.name != "work")
            .expect("another branch should exist")
            .name
            .clone();
        switch_branch(&dir, &other).expect("failed to switch back to the mainline");

        let err =
            delete_branch(&dir, "work", false).expect_err("an unmerged branch must be refused");
        assert!(matches!(err.code, ErrCode::NotMerged), "got {:?}", err.code);

        let list = delete_branch(&dir, "work", true).expect("force delete should succeed");
        assert!(!list.local.iter().any(|b| b.name == "work"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn refuses_delete_current_branch() {
        if !git_ready() {
            eprintln!("skip: no usable git on this machine");
            return;
        }
        let dir = temp_repo("delete-current");
        commit_file(&dir, "a.txt", "hello\n", "first commit");
        let base = head_name(&dir);

        let err =
            delete_branch(&dir, &base, true).expect_err("deleting the current branch should fail");
        assert!(
            matches!(err.code, ErrCode::CurrentBranch),
            "got {:?}, message={}",
            err.code,
            err.message
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn renames_branch() {
        if !git_ready() {
            eprintln!("skip: no usable git on this machine");
            return;
        }
        let dir = temp_repo("rename");
        commit_file(&dir, "a.txt", "hello\n", "first commit");
        create_branch(&dir, "old-name", None, false).expect("failed to create branch");

        let list = rename_branch(&dir, "old-name", "new-name").expect("rename failed");
        assert!(!list.local.iter().any(|b| b.name == "old-name"));
        assert!(list.local.iter().any(|b| b.name == "new-name"));

        let _ = fs::remove_dir_all(&dir);
    }
}
