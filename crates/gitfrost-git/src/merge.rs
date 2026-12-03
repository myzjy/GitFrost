//! Starting and advancing operations that bring other commits in.
//!
//! merge, rebase, cherry-pick and revert all follow the same rhythm: start it,
//! maybe stop on a conflict, then continue / skip / abort. They share this
//! module because the frontend must be able to offer those three buttons without
//! knowing which operation is running — it only knows "something is in progress".
//!
//! Two decisions shape the code:
//!
//! - **A conflict is a result, not an error.** git reports it through the exit
//!   code, but the operation is alive and the user has work to do. Folding it
//!   into `Err` would force every caller to special-case one error code and lose
//!   the state snapshot that came with it.
//! - **Conflict detection reads the index, never the text.** An unmerged index is
//!   the actual definition of "stopped on a conflict"; matching on git's English
//!   progress output would break under a different `LC_ALL` or git version.
//!
//! Every write goes through the CLI (red line R2): a merge is exactly the place
//! where hooks, `merge.ff`, `merge.conflictStyle` and LFS must behave the way the
//! user's terminal would, and libgit2 would silently skip several of them.

use std::path::{Path, PathBuf};

use gitfrost_ipc::{
    ErrCode, IpcError, IpcResult, OperationOutcome, OperationState, RepoOperationKind,
};

use crate::cli::{self, GitRun};
use crate::operation;

/// Merges `target` into the current branch.
pub fn merge_start(path: &Path, target: &str) -> IpcResult<OperationOutcome> {
    let root = prepare(path)?;
    let target = sanitize_revision(target)?;

    // `--no-edit` is mandatory, not a preference: without it a clean merge opens
    // the commit message editor and waits for input that will never come.
    let run = cli::run_git_editorless(&root, &["merge", "--no-edit", &target])?;
    finish(&root, run)
}

/// Replays the current branch onto `upstream`.
pub fn rebase_start(path: &Path, upstream: &str) -> IpcResult<OperationOutcome> {
    let root = prepare(path)?;
    let upstream = sanitize_revision(upstream)?;
    let run = cli::run_git_editorless(&root, &["rebase", &upstream])?;
    finish(&root, run)
}

/// Cherry-picks one or more commits onto the current branch, oldest first.
pub fn cherry_pick(path: &Path, commits: &[String]) -> IpcResult<OperationOutcome> {
    if commits.is_empty() {
        return Err(
            IpcError::new(ErrCode::InvalidName, "no commit selected for cherry-pick")
                .with_hint("pick a commit in the graph first"),
        );
    }

    let root = prepare(path)?;

    // Owned copies: the CLI takes `&[&str]`, and the sanitized values have to
    // outlive the argument vector.
    let mut checked: Vec<String> = Vec::with_capacity(commits.len());
    for commit in commits {
        checked.push(sanitize_revision(commit)?);
    }
    let mut args: Vec<&str> = vec!["cherry-pick"];
    args.extend(checked.iter().map(String::as_str));

    let run = cli::run_git_editorless(&root, &args)?;
    finish(&root, run)
}

/// Continues whatever operation is in progress.
pub fn operation_continue(path: &Path) -> IpcResult<OperationOutcome> {
    let (root, kind, state) = current(path)?;

    if !state.conflicts.is_empty() {
        return Err(IpcError::new(
            ErrCode::Conflict,
            format!("{} file(s) still conflict", state.conflicts.len()),
        )
        .with_hint("resolve every conflicted file and stage the result, then continue"));
    }

    let args: &[&str] = match kind {
        RepoOperationKind::Merge => &["merge", "--continue"],
        RepoOperationKind::Rebase => &["rebase", "--continue"],
        RepoOperationKind::CherryPick => &["cherry-pick", "--continue"],
        RepoOperationKind::Revert => &["revert", "--continue"],
    };

    let run = cli::run_git_editorless(&root, args)?;
    finish(&root, run)
}

/// Skips the commit the current operation is stuck on.
///
/// A merge has nothing to skip: it produces one combined result, so the only
/// ways out are continue (record it) or abort (drop it).
pub fn operation_skip(path: &Path) -> IpcResult<OperationOutcome> {
    let (root, kind, _state) = current(path)?;

    let args: &[&str] = match kind {
        RepoOperationKind::Rebase => &["rebase", "--skip"],
        RepoOperationKind::CherryPick => &["cherry-pick", "--skip"],
        RepoOperationKind::Revert => &["revert", "--skip"],
        RepoOperationKind::Merge => {
            return Err(IpcError::new(
                ErrCode::OperationInProgress,
                "a merge cannot be skipped",
            )
            .with_hint("continue to record the merge, or abort to drop it"))
        }
    };

    let run = cli::run_git_editorless(&root, args)?;
    finish(&root, run)
}

/// Abandons the operation and restores the pre-operation state.
pub fn operation_abort(path: &Path) -> IpcResult<OperationOutcome> {
    let (root, kind, _state) = current(path)?;

    let args: &[&str] = match kind {
        RepoOperationKind::Merge => &["merge", "--abort"],
        RepoOperationKind::Rebase => &["rebase", "--abort"],
        RepoOperationKind::CherryPick => &["cherry-pick", "--abort"],
        RepoOperationKind::Revert => &["revert", "--abort"],
    };

    let run = cli::run_git_allow_failure(&root, args)?;
    finish(&root, run)
}

/// Checks the repository can start an operation and returns its working tree.
pub(crate) fn prepare(path: &Path) -> IpcResult<PathBuf> {
    let repo = crate::discover(path)?;

    if repo.is_bare() {
        return Err(IpcError::new(
            ErrCode::NotARepo,
            "a bare repository has no working tree",
        )
        .with_hint("open a repository with a checked-out working tree"));
    }

    // Refusing early yields a stable `operationInProgress` code; git's own text
    // for this differs per operation and would need four more string matches.
    operation::ensure_idle(&repo)?;

    Ok(repo.workdir().map(Path::to_path_buf).unwrap_or_else(|| {
        repo.path().to_path_buf()
    }))
}

/// Reads the running operation, failing when there is none.
fn current(path: &Path) -> IpcResult<(PathBuf, RepoOperationKind, OperationState)> {
    let repo = crate::discover(path)?;
    let state = operation::state_of(&repo);

    let Some(kind) = state.kind else {
        return Err(IpcError::new(
            ErrCode::NothingInProgress,
            "no operation is in progress",
        )
        .with_hint("refresh: the operation may have finished or been aborted already"));
    };

    let root = repo
        .workdir()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| repo.path().to_path_buf());
    Ok((root, kind, state))
}

/// Rejects revisions that would be read as options or are empty.
///
/// A branch literally named `--upload-pack=...` cannot exist, but a value coming
/// from IPC is untrusted and git would happily treat it as a flag.
pub(crate) fn sanitize_revision(value: &str) -> IpcResult<String> {
    let trimmed = value.trim();

    if trimmed.is_empty() {
        return Err(
            IpcError::new(ErrCode::InvalidName, "a target revision is required")
                .with_hint("pick a branch or commit to bring in"),
        );
    }
    if trimmed.starts_with('-') {
        return Err(
            IpcError::new(ErrCode::InvalidName, format!("invalid revision: {trimmed}"))
                .with_hint("revisions cannot start with `-`"),
        );
    }

    Ok(trimmed.to_string())
}

/// Reads the state back after a run and classifies the outcome.
///
/// The conflict test has three parts on purpose: git failed, the operation is
/// still alive, and the index actually holds unmerged entries. Any two of them
/// alone misclassify something — a failed merge can be a dirty tree, and a
/// running rebase between two commits has no conflicts yet.
pub(crate) fn finish(root: &Path, run: GitRun) -> IpcResult<OperationOutcome> {
    let repo = crate::discover(root)?;
    let state = operation::state_of(&repo);

    let conflicted = !run.success && state.in_progress && !state.conflicts.is_empty();
    let lines = run.lines();

    if conflicted {
        return Ok(OperationOutcome {
            conflicted: true,
            lines,
            operation: state,
        });
    }
    if !run.success {
        return Err(cli::failure_of(&run));
    }

    Ok(OperationOutcome {
        conflicted: false,
        lines,
        operation: state,
    })
}

#[cfg(test)]
mod tests {
    use std::fs;

    use crate::operation::read_operation;
    use crate::testutil::{commit_file, git, repo_with_commit};

    use super::*;

    /// Two branches that edit the same line, so the merge must conflict.
    fn diverged(tag: &str) -> PathBuf {
        let dir = repo_with_commit(tag);
        git(&dir, &["checkout", "-q", "-b", "other"]);
        commit_file(&dir, "a.txt", "theirs\n", "theirs edits a");
        git(&dir, &["checkout", "-q", "main"]);
        commit_file(&dir, "a.txt", "ours\n", "ours edits a");
        dir
    }

    #[test]
    fn clean_merge_fast_forwards_without_a_conflict() {
        let dir = repo_with_commit("merge-ff");
        git(&dir, &["checkout", "-q", "-b", "other"]);
        commit_file(&dir, "b.txt", "added\n", "adds b");
        git(&dir, &["checkout", "-q", "main"]);

        let outcome = merge_start(&dir, "other").expect("merge should succeed");
        assert!(!outcome.conflicted);
        assert!(!outcome.operation.in_progress);
        assert!(dir.join("b.txt").is_file(), "the merged file is checked out");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn merge_conflict_reports_state_instead_of_failing() {
        let dir = diverged("merge-conflict");

        let outcome = merge_start(&dir, "other").expect("a conflict is a result, not an error");
        assert!(outcome.conflicted);
        assert!(outcome.operation.in_progress);
        assert_eq!(outcome.operation.kind, Some(RepoOperationKind::Merge));
        assert_eq!(outcome.operation.conflicts.len(), 1);

        // The working tree really holds conflict markers at this point.
        let content = fs::read_to_string(dir.join("a.txt")).unwrap();
        assert!(content.contains("<<<<<<<"), "git wrote the markers");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn continue_refuses_while_conflicts_remain() {
        let dir = diverged("merge-continue-refused");
        merge_start(&dir, "other").unwrap();

        let err = operation_continue(&dir).expect_err("unresolved conflicts must block continue");
        assert!(matches!(err.code, ErrCode::Conflict));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn abort_restores_the_pre_merge_state() {
        let dir = diverged("merge-abort");
        merge_start(&dir, "other").unwrap();

        let outcome = operation_abort(&dir).expect("abort should succeed");
        assert!(!outcome.conflicted);
        assert!(!outcome.operation.in_progress);

        let content = fs::read_to_string(dir.join("a.txt")).unwrap();
        assert_eq!(content.trim(), "ours", "our version came back");
        assert!(!read_operation(&dir).unwrap().in_progress);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn merge_cannot_be_skipped() {
        let dir = diverged("merge-skip");
        merge_start(&dir, "other").unwrap();

        let err = operation_skip(&dir).expect_err("a merge has nothing to skip");
        assert!(matches!(err.code, ErrCode::OperationInProgress));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rebase_conflict_then_abort() {
        let dir = repo_with_commit("rebase-abort");
        git(&dir, &["checkout", "-q", "-b", "topic"]);
        commit_file(&dir, "a.txt", "topic\n", "topic edits a");

        git(&dir, &["checkout", "-q", "main"]);
        commit_file(&dir, "a.txt", "main\n", "main edits a");
        git(&dir, &["checkout", "-q", "topic"]);

        let outcome = rebase_start(&dir, "main").expect("a conflict is a result");
        assert!(outcome.conflicted);
        assert_eq!(outcome.operation.kind, Some(RepoOperationKind::Rebase));

        operation_abort(&dir).expect("abort should succeed");
        assert!(!read_operation(&dir).unwrap().in_progress);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn cherry_pick_applies_a_single_commit() {
        let dir = repo_with_commit("pick-clean");
        git(&dir, &["checkout", "-q", "-b", "feature"]);
        commit_file(&dir, "b.txt", "feature\n", "adds b");
        let sha = cli::run_git(&dir, &["rev-parse", "HEAD"])
            .expect("rev-parse should succeed")
            .trim()
            .to_string();

        git(&dir, &["checkout", "-q", "main"]);
        let outcome = cherry_pick(&dir, &[sha]).expect("cherry-pick should succeed");

        assert!(!outcome.conflicted);
        assert!(dir.join("b.txt").is_file());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_a_revision_that_looks_like_a_flag() {
        let dir = repo_with_commit("merge-flag");
        let err = merge_start(&dir, "--upload-pack=touch /tmp/pwned").unwrap_err();
        assert!(matches!(err.code, ErrCode::InvalidName));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn second_operation_is_refused_while_one_runs() {
        let dir = diverged("merge-busy");
        merge_start(&dir, "other").unwrap();

        let err = rebase_start(&dir, "main").expect_err("one operation at a time");
        assert!(matches!(err.code, ErrCode::OperationInProgress));

        let _ = fs::remove_dir_all(&dir);
    }
}
