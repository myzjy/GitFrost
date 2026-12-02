//! Commits: the first write the user cannot undo with a click, so it goes
//! through the git CLI. That keeps `pre-commit` / `commit-msg` hooks,
//! `commit.gpgsign`, `core.hooksPath` and LFS filters working exactly as they do
//! in a terminal — reimplementing them on top of libgit2 is the one thing this
//! project refuses to do (red line R2).
//!
//! The message goes to git on stdin (`-F -`) instead of on the command line:
//! multi-line messages with CJK survive untouched and no shell quoting layer is
//! involved.

use std::path::Path;

use gitfrost_ipc::{CommitResult, ErrCode, IpcError, IpcResult};

use crate::cli::{ensure_write_ready, run_git_input};
use crate::{discover, short_oid};

/// Records the staged changes, or rewrites HEAD when `amend` is set.
///
/// Every failure mode that a user can act on is mapped to its own error code by
/// `cli::map_stderr`: empty message, nothing staged, missing identity, and hooks
/// that refuse the commit.
pub fn commit(path: &Path, message: &str, amend: bool) -> IpcResult<CommitResult> {
    // Trailing newlines are dropped by git anyway; an all-blank message has to
    // fail here so git is never started with a body it would reject.
    let body = message.trim_end();
    if body.trim().is_empty() {
        return Err(
            IpcError::new(ErrCode::EmptyMessage, "the commit message is empty")
                .with_hint("write a summary line before committing"),
        );
    }

    ensure_write_ready()?;

    let mut args = vec!["commit", "-F", "-"];
    if amend {
        args.push("--amend");
    }
    run_git_input(path, &args, body)?;

    // Read the result back through libgit2 instead of parsing git's stdout: the
    // UI needs the oid and the branch, and the write path must never guess.
    let repo = discover(path)?;
    let head = repo.head().map_err(|err| {
        IpcError::new(
            ErrCode::Internal,
            format!("commit succeeded but HEAD cannot be read: {}", err.message()),
        )
    })?;
    let recorded = head.peel_to_commit().map_err(|err| {
        IpcError::new(
            ErrCode::Internal,
            format!("HEAD is not a commit: {}", err.message()),
        )
    })?;

    let oid = recorded.id();
    let summary = recorded
        .summary()
        .ok()
        .flatten()
        .unwrap_or_default()
        .to_string();

    Ok(CommitResult {
        oid: oid.to_string(),
        short_oid: short_oid(oid),
        summary,
        branch: if head.is_branch() {
            head.shorthand().ok().map(str::to_string)
        } else {
            None
        },
        amended: amend,
    })
}

/// Full message of the HEAD commit, used to prefill an amend.
///
/// Returns `None` for an empty repository or a HEAD that is not a commit; that is
/// a normal state, not an error.
pub fn last_commit_message(path: &Path) -> IpcResult<Option<String>> {
    let repo = discover(path)?;

    let Ok(head) = repo.head() else {
        return Ok(None);
    };
    let Ok(recorded) = head.peel_to_commit() else {
        return Ok(None);
    };

    Ok(recorded.message().ok().map(str::to_string))
}

/// Integration tests: real repositories, real git CLI.
///
/// These cover the parts a mock cannot: `-F -` stdin handling, the index state
/// git itself inspects, and the message cleanup git performs.
#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::testutil::{commit_count, repo_with_commit, stage_file, temp_dir};

    #[test]
    fn records_staged_changes() {
        let dir = repo_with_commit("commit-ok");
        stage_file(&dir, "b.txt", "world\n");

        let result = commit(&dir, "second commit\n\nbody line\n", false).expect("commit failed");
        assert_eq!(result.summary, "second commit");
        assert!(!result.amended, "a plain commit must not rewrite HEAD");
        assert_eq!(result.oid.len(), 40);
        assert_eq!(result.short_oid.len(), 7);
        assert!(result.branch.is_some(), "HEAD is on a branch");
        assert_eq!(commit_count(&dir), 2);

        let stored = last_commit_message(&dir).unwrap().expect("HEAD has a message");
        assert!(stored.starts_with("second commit"));
        assert!(
            stored.contains("body line"),
            "multi-line messages survive the stdin transport"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_blank_message() {
        let dir = repo_with_commit("commit-blank");
        stage_file(&dir, "b.txt", "world\n");

        let err = commit(&dir, "   \n\t\n", false).expect_err("a blank message must fail");
        assert!(matches!(err.code, ErrCode::EmptyMessage));
        assert_eq!(commit_count(&dir), 1, "nothing may be recorded");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_nothing_staged() {
        let dir = repo_with_commit("commit-empty-index");

        let err = commit(&dir, "nothing", false).expect_err("an empty index must fail");
        assert!(matches!(err.code, ErrCode::NothingToCommit));
        assert!(err.hint.is_some());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn amend_rewrites_head_without_adding_a_commit() {
        let dir = repo_with_commit("commit-amend");

        let result = commit(&dir, "amended subject", true).expect("amend failed");
        assert!(result.amended);
        assert_eq!(result.summary, "amended subject");
        assert_eq!(commit_count(&dir), 1, "amend replaces HEAD instead of adding");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn last_message_is_none_for_an_empty_repository() {
        let dir = temp_dir("commit-unborn");
        git2::Repository::init(&dir).expect("init failed");

        assert!(last_commit_message(&dir).unwrap().is_none());

        let _ = fs::remove_dir_all(&dir);
    }
}
