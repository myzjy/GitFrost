//! In-progress operation state: merge, rebase, cherry-pick, revert.
//!
//! These four share one property that shapes the whole design: git parks the
//! repository in a special state, refuses most other writes, and needs an
//! explicit continue / skip / abort. The UI therefore has to know, at any
//! moment, whether something is half-finished, which kind, how far along, and
//! which files still conflict. Everything in this module is read-only.
//!
//! Detection goes through `Repository::state()` rather than probing for marker
//! files: libgit2 already encodes the precedence between `MERGE_HEAD`,
//! `rebase-merge`, `rebase-apply`, `CHERRY_PICK_HEAD` and the sequencer, and a
//! hand-rolled check would drift from it. The marker files are then read for the
//! details git keeps nowhere else (step counters, the original branch name).

use std::fs;
use std::path::Path;

use git2::{IndexConflict, Oid, Repository, RepositoryState};
use gitfrost_ipc::{
    ConflictEntry, ConflictKind, ErrCode, IpcError, IpcResult, OperationState, RepoOperationKind,
};

/// Reads what the repository is currently in the middle of.
///
/// Returns `in_progress = false` for a clean repository and also for a bisect:
/// GitFrost does not drive bisects, and pretending one is "our" operation would
/// offer continue / abort buttons that do the wrong thing.
pub fn read_operation(path: &Path) -> IpcResult<OperationState> {
    let repo = crate::discover(path)?;
    Ok(state_of(&repo))
}

/// Builds the snapshot for an already-open repository.
pub(crate) fn state_of(repo: &Repository) -> OperationState {
    let Some(kind) = kind_of(repo.state()) else {
        return OperationState::default();
    };

    let (branch, _short, _summary, _time) = crate::read_head(repo);
    let conflicts = conflicts_of(repo);

    let mut state = OperationState {
        in_progress: true,
        kind: Some(kind),
        branch,
        target: None,
        summary: None,
        step: None,
        total: None,
        conflicts,
    };

    match kind {
        RepoOperationKind::Merge => fill_merge(repo, &mut state),
        RepoOperationKind::Rebase => fill_rebase(repo, &mut state),
        RepoOperationKind::CherryPick | RepoOperationKind::Revert => {
            fill_sequencer(repo, &mut state)
        }
    }

    state
}

/// Maps libgit2's state enum onto the four operations the UI knows.
fn kind_of(state: RepositoryState) -> Option<RepoOperationKind> {
    match state {
        RepositoryState::Clean | RepositoryState::Bisect | RepositoryState::ApplyMailbox => None,
        RepositoryState::Merge => Some(RepoOperationKind::Merge),
        // `ApplyMailboxOrRebase` is libgit2's fallback when it cannot tell a
        // rebase from a mailbox apply; a rebase is the only one GitFrost starts.
        RepositoryState::Rebase
        | RepositoryState::RebaseInteractive
        | RepositoryState::RebaseMerge
        | RepositoryState::ApplyMailboxOrRebase => Some(RepoOperationKind::Rebase),
        RepositoryState::CherryPick | RepositoryState::CherryPickSequence => {
            Some(RepoOperationKind::CherryPick)
        }
        RepositoryState::Revert | RepositoryState::RevertSequence => {
            Some(RepoOperationKind::Revert)
        }
    }
}

/// Merge details: what is being merged and the message git prepared.
fn fill_merge(repo: &Repository, state: &mut OperationState) {
    let Some(oid) = read_oid_file(&repo.path().join("MERGE_HEAD")) else {
        return;
    };

    // The branch name is friendlier than a sha, but a merge of a plain commit has
    // no branch pointing at it, so the sha is the fallback.
    state.target = branch_pointing_at(repo, oid).or_else(|| Some(crate::short_oid(oid)));

    // MERGE_MSG is a commit message in the making: it carries the subject plus
    // commented-out hints (`# Conflicts:`) that must not reach the banner.
    state.summary = read_message_subject(&repo.path().join("MERGE_MSG"));
}

/// Rebase details: where we are replaying onto and how far along.
///
/// Two backends exist. `rebase-merge` is the built-in one (interactive and plain
/// alike) and counts in `msgnum` / `end`; `rebase-apply` is the patch-based one
/// and counts in `next` / `last`, one-based and one behind respectively.
fn fill_rebase(repo: &Repository, state: &mut OperationState) {
    let git_dir = repo.path();
    let merge_dir = git_dir.join("rebase-merge");
    let apply_dir = git_dir.join("rebase-apply");
    let dir = if merge_dir.is_dir() {
        merge_dir
    } else {
        apply_dir
    };

    // `head-name` is the branch that was checked out when the rebase started; it
    // is what the operation will restore afterwards, so it is more useful than
    // the detached HEAD the rebase is currently on.
    if let Some(head_name) = read_trimmed(&dir.join("head-name")) {
        state.branch = Some(
            head_name
                .strip_prefix("refs/heads/")
                .unwrap_or(&head_name)
                .to_string(),
        );
    }

    // `onto_name` is present when the user named a revision (`main`, `HEAD~3`);
    // otherwise the resolved sha is all there is.
    state.target = read_trimmed(&dir.join("onto_name"))
        .or_else(|| read_trimmed(&dir.join("onto")).map(|sha| short_sha(&sha)));

    if let (Some(done), Some(total)) = (
        read_number(&dir.join("msgnum")).or_else(|| read_number(&dir.join("next"))),
        read_number(&dir.join("end")).or_else(|| read_number(&dir.join("last"))),
    ) {
        state.step = Some(done);
        state.total = Some(total);
    }

    // While a commit is being applied, `message` holds its message.
    state.summary = read_message_subject(&dir.join("message"));
}

/// Cherry-pick / revert details: the sequencer's cursor when it exists.
fn fill_sequencer(repo: &Repository, state: &mut OperationState) {
    let git_dir = repo.path();
    let sequencer = git_dir.join("sequencer");

    // Single-commit operations leave no sequencer directory; the marker file is
    // the only record of what is being applied.
    let marker = if state.kind == Some(RepoOperationKind::Revert) {
        git_dir.join("REVERT_HEAD")
    } else {
        git_dir.join("CHERRY_PICK_HEAD")
    };

    if let Some(oid) = read_oid_file(&marker) {
        state.target = Some(crate::short_oid(oid));
        state.summary = repo
            .find_commit(oid)
            .ok()
            .and_then(|commit| commit.summary().ok().flatten().map(str::to_string));
    }

    // `todo` shrinks as commits are applied, `done` grows: the pair gives the
    // step counter for a multi-commit run.
    let remaining = count_lines(&sequencer.join("todo"));
    let finished = count_lines(&sequencer.join("done"));
    if let (Some(remaining), Some(finished)) = (remaining, finished) {
        let total = remaining + finished;
        if total > 0 {
            state.step = Some((finished + 1).min(total) as u32);
            state.total = Some(total as u32);
        }
    }
}

/// Conflicted paths with their kind, sorted by path.
fn conflicts_of(repo: &Repository) -> Vec<ConflictEntry> {
    let Ok(index) = repo.index() else {
        return Vec::new();
    };
    let Ok(iter) = index.conflicts() else {
        return Vec::new();
    };

    let mut out: Vec<ConflictEntry> = iter
        .flatten()
        .filter_map(|conflict| {
            Some(ConflictEntry {
                path: conflict_path(&conflict)?,
                kind: classify(&conflict),
            })
        })
        .collect();

    out.sort_by(|left, right| {
        left.path
            .to_lowercase()
            .cmp(&right.path.to_lowercase())
            .then_with(|| left.path.cmp(&right.path))
    });
    out
}

/// Current path of a conflict; every stage carries the same one.
pub(crate) fn conflict_path(conflict: &IndexConflict) -> Option<String> {
    conflict
        .our
        .as_ref()
        .or(conflict.their.as_ref())
        .or(conflict.ancestor.as_ref())
        .map(|entry| String::from_utf8_lossy(&entry.path).into_owned())
}

/// Classifies a conflict from which index stages survived.
///
/// The rule is exactly git's own: stage 1 is the common ancestor, 2 is ours, 3
/// is theirs, and a missing stage is the difference between "both modified" and
/// "one side deleted it".
pub(crate) fn classify(conflict: &IndexConflict) -> ConflictKind {
    match (&conflict.ancestor, &conflict.our, &conflict.their) {
        (Some(_), Some(_), Some(_)) => ConflictKind::BothModified,
        (None, Some(_), Some(_)) => ConflictKind::BothAdded,
        (Some(_), None, Some(_)) => ConflictKind::DeletedByUs,
        (Some(_), Some(_), None) => ConflictKind::DeletedByThem,
        (None, Some(_), None) => ConflictKind::AddedByUs,
        (None, None, Some(_)) => ConflictKind::AddedByThem,
        // Both gone, or all three gone: git leaves these in the index after an
        // unusual sequence; neither side has content to offer.
        _ => ConflictKind::BothDeleted,
    }
}

/// Finds a local branch whose tip is `oid`; annotated display name otherwise.
fn branch_pointing_at(repo: &Repository, oid: Oid) -> Option<String> {
    let branches = repo.branches(Some(git2::BranchType::Local)).ok()?;
    for item in branches.flatten() {
        let (branch, _) = item;
        if branch.get().target() == Some(oid) {
            if let Ok(Some(name)) = branch.name() {
                return Some(name.to_string());
            }
        }
    }
    None
}

/// Reads a file holding an object id and parses it.
fn read_oid_file(path: &Path) -> Option<Oid> {
    let text = read_trimmed(path)?;
    Oid::from_str(&text).ok()
}

/// Reads a file and trims it, treating any failure as absence.
fn read_trimmed(path: &Path) -> Option<String> {
    let text = fs::read_to_string(path).ok()?;
    let trimmed = text.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

/// Reads a small decimal counter file.
fn read_number(path: &Path) -> Option<u32> {
    read_trimmed(path)?.parse().ok()
}

/// Counts non-empty, non-comment lines (the sequencer writes `pick <sha> ...`).
fn count_lines(path: &Path) -> Option<usize> {
    let text = fs::read_to_string(path).ok()?;
    Some(
        text.lines()
            .filter(|line| {
                let line = line.trim();
                !line.is_empty() && !line.starts_with('#')
            })
            .count(),
    )
}

/// First real line of a commit-message file.
///
/// git comments its scaffolding with `#`, and MERGE_MSG always ends with a
/// `# Conflicts:` block, so taking the raw first line would show either a hint or
/// an empty string.
fn read_message_subject(path: &Path) -> Option<String> {
    let text = fs::read_to_string(path).ok()?;
    text.lines()
        .map(str::trim)
        .find(|line| !line.is_empty() && !line.starts_with('#'))
        .map(str::to_string)
}

/// Abbreviates a hex id that arrived as text.
fn short_sha(sha: &str) -> String {
    let trimmed = sha.trim();
    trimmed[..7.min(trimmed.len())].to_string()
}

/// Fails when another operation owns the repository.
///
/// git refuses these writes itself, but with a message that depends on the
/// operation; checking first lets the UI report `operationInProgress` with a
/// stable code instead of matching on English text.
pub(crate) fn ensure_idle(repo: &Repository) -> IpcResult<()> {
    match kind_of(repo.state()) {
        None => Ok(()),
        Some(kind) => Err(IpcError::new(
            ErrCode::OperationInProgress,
            format!("a {kind:?} is already in progress"),
        )
        .with_hint("finish or abort the operation in progress before starting another one")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{commit_file, repo_with_commit};

    /// Creates two branches that both edit the same line, then merges: the only
    /// reliable way to reach a real conflict is to let git produce it.
    fn conflicted_merge(tag: &str) -> (std::path::PathBuf, Repository) {
        let dir = repo_with_commit(tag);
        crate::testutil::git(&dir, &["checkout", "-q", "-b", "other"]);

        commit_file(&dir, "a.txt", "theirs\n", "theirs edits a");
        crate::testutil::git(&dir, &["checkout", "-q", "main"]);
        commit_file(&dir, "a.txt", "ours\n", "ours edits a");

        let repo = Repository::open(&dir).unwrap();
        let mut index = repo.index().unwrap();
        index.write().unwrap();
        drop(index);
        drop(repo);

        // Expected to fail with a conflict; the side effect is what matters.
        let _ = crate::cli::run_git_allow_failure(&dir, &["merge", "--no-edit", "other"]);

        let repo = Repository::open(&dir).unwrap();
        (dir, repo)
    }

    #[test]
    fn clean_repository_reports_no_operation() {
        let dir = repo_with_commit("op-clean");
        let state = read_operation(&dir).expect("state should be readable");

        assert!(!state.in_progress);
        assert!(state.kind.is_none());
        assert!(state.conflicts.is_empty());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn detects_merge_conflict_and_classifies_it() {
        let (dir, _repo) = conflicted_merge("op-merge");

        let state = read_operation(&dir).unwrap();
        assert!(state.in_progress);
        assert_eq!(state.kind, Some(RepoOperationKind::Merge));
        assert_eq!(state.conflicts.len(), 1, "one path conflicts");
        assert_eq!(state.conflicts[0].path, "a.txt");
        assert_eq!(state.conflicts[0].kind, ConflictKind::BothModified);
        assert_eq!(state.target.as_deref(), Some("other"));
        assert!(
            state.summary.is_some(),
            "MERGE_MSG should provide a subject line"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn detects_rebase_conflict_with_progress() {
        let dir = repo_with_commit("op-rebase");
        crate::testutil::git(&dir, &["checkout", "-q", "-b", "topic"]);
        commit_file(&dir, "a.txt", "topic\n", "topic edits a");

        crate::testutil::git(&dir, &["checkout", "-q", "main"]);
        commit_file(&dir, "a.txt", "main\n", "main edits a");

        crate::testutil::git(&dir, &["checkout", "-q", "topic"]);
        let _ = crate::cli::run_git_allow_failure(&dir, &["rebase", "main"]);

        let state = read_operation(&dir).unwrap();
        assert!(state.in_progress);
        assert_eq!(state.kind, Some(RepoOperationKind::Rebase));
        assert_eq!(state.branch.as_deref(), Some("topic"));
        assert_eq!(state.step, Some(1));
        assert_eq!(state.total, Some(1));
        assert_eq!(state.conflicts[0].path, "a.txt");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn classifies_delete_conflicts_from_stages() {
        let dir = repo_with_commit("op-delete");
        crate::testutil::git(&dir, &["checkout", "-q", "-b", "other"]);
        crate::testutil::git(&dir, &["rm", "-q", "a.txt"]);
        crate::testutil::git(&dir, &["commit", "-q", "-m", "theirs deletes a"]);

        crate::testutil::git(&dir, &["checkout", "-q", "main"]);
        commit_file(&dir, "a.txt", "ours\n", "ours edits a");
        let _ = crate::cli::run_git_allow_failure(&dir, &["merge", "--no-edit", "other"]);

        let state = read_operation(&dir).unwrap();
        assert_eq!(state.conflicts.len(), 1);
        assert_eq!(
            state.conflicts[0].kind,
            ConflictKind::DeletedByThem,
            "they deleted, we modified"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn ensure_idle_rejects_a_running_operation() {
        let (dir, repo) = conflicted_merge("op-idle");

        let err = ensure_idle(&repo).expect_err("a merge in progress must be reported");
        assert!(matches!(err.code, ErrCode::OperationInProgress));

        drop(repo);
        let _ = fs::remove_dir_all(&dir);
    }
}
