//! Resolving conflicted paths.
//!
//! The three sides of a conflict live in the index, not in the working tree:
//! stage 1 is the common ancestor, 2 is ours, 3 is theirs, and the working tree
//! copy at this point holds git's marker soup — the one version nobody wants to
//! look at. Reading the index is therefore both cheaper and more truthful.
//!
//! Resolution itself goes back through the CLI: `git checkout --ours/--theirs`
//! applies the same smudge filters, LFS rules and attribute handling a terminal
//! would, and `git add` is what actually clears the unmerged stages.
//!
//! The awkward case is a deleted side. "Take ours" on a file the user deleted is
//! not a checkout — there is no stage 2 to check out — it is a removal. Folding
//! that into the same code path would fail with "does not have our version", so
//! it gets its own branch.

use std::fs;
use std::path::Path;

use git2::{IndexConflict, IndexEntry, Repository};
use gitfrost_ipc::{
    ConflictResolution, ConflictSides, ErrCode, IpcError, IpcResult, OperationState,
};

use crate::cli;
use crate::operation;

/// Largest text side handed to the UI.
///
/// A conflicted lock file or generated bundle can be tens of megabytes; sending
/// that over IPC would freeze the renderer for no benefit, since nobody resolves
/// a conflict by reading 40 MB.
const MAX_SIDE_BYTES: usize = 200_000;

/// Bytes inspected when deciding whether a blob is binary.
const SNIFF_BYTES: usize = 8_000;

/// Reads the three versions of one conflicted file.
pub fn conflict_sides(path: &Path, file: &str) -> IpcResult<ConflictSides> {
    let repo = crate::discover(path)?;
    let conflict = match_conflict(&repo, file)?;
    let kind = operation::classify(&conflict);

    let (base, base_binary, base_cut) = read_side(&repo, &conflict.ancestor)?;
    let (ours, ours_binary, ours_cut) = read_side(&repo, &conflict.our)?;
    let (theirs, theirs_binary, theirs_cut) = read_side(&repo, &conflict.their)?;

    Ok(ConflictSides {
        path: file.to_string(),
        kind,
        base,
        ours,
        theirs,
        binary: base_binary || ours_binary || theirs_binary,
        truncated: base_cut || ours_cut || theirs_cut,
        markers: has_markers(&repo, file),
    })
}

/// Applies a resolution to one file and returns the refreshed operation state.
pub fn resolve_conflict(
    path: &Path,
    file: &str,
    resolution: ConflictResolution,
) -> IpcResult<OperationState> {
    let repo = crate::discover(path)?;
    let conflict = match_conflict(&repo, file)?;

    // Whether the chosen side actually has content for this path. A missing stage
    // means that side deleted the file, which is a resolution too.
    let side_exists = match resolution {
        ConflictResolution::Ours => conflict.our.is_some(),
        ConflictResolution::Theirs => conflict.their.is_some(),
        ConflictResolution::MarkResolved => true,
    };

    let root = repo
        .workdir()
        .ok_or_else(|| {
            IpcError::new(ErrCode::NotARepo, "a bare repository has no working tree")
        })?
        .to_path_buf();

    // The index handle must be gone before git rewrites that same index.
    drop(conflict);
    drop(repo);

    match (resolution, side_exists) {
        // The user edited the file by hand: staging it is the whole resolution.
        (ConflictResolution::MarkResolved, _) => {
            cli::run_git(&root, &["add", "--", file])?;
        }
        (_, true) => {
            let flag = if resolution == ConflictResolution::Ours {
                "--ours"
            } else {
                "--theirs"
            };
            cli::run_git(&root, &["checkout", flag, "--", file])?;
            cli::run_git(&root, &["add", "--", file])?;
        }
        (_, false) => {
            // Taking the deleted side: remove the working tree copy and drop every
            // stage from the index. `--cached` leaves the file system alone (it is
            // already gone) and `-f` is required because the entry has staged
            // content that differs from HEAD.
            let target = root.join(file);
            if target.exists() {
                fs::remove_file(&target).map_err(|err| {
                    IpcError::new(
                        ErrCode::PermissionDenied,
                        format!("failed to remove {}: {err}", target.display()),
                    )
                })?;
            }
            cli::run_git(&root, &["rm", "-q", "-f", "--cached", "-r", "--", file])?;
        }
    }

    operation::read_operation(&root)
}

/// Finds the conflict entry for a path.
fn match_conflict(repo: &Repository, file: &str) -> IpcResult<IndexConflict> {
    let index = repo.index().map_err(internal)?;
    let conflicts = index.conflicts().map_err(internal)?;

    for item in conflicts.flatten() {
        if operation::conflict_path(&item).as_deref() == Some(file) {
            return Ok(item);
        }
    }

    Err(
        IpcError::new(ErrCode::NotFound, format!("{file} is not conflicted"))
            .with_hint("it may already be resolved; refresh the conflict list"),
    )
}

/// Reads one side of the conflict as text.
///
/// Returns `(text, binary, truncated)`. A binary side carries no text at all:
/// sending lossy bytes would render as mojibake and tempt the user into "reading"
/// something that is not there.
fn read_side(
    repo: &Repository,
    entry: &Option<IndexEntry>,
) -> IpcResult<(Option<String>, bool, bool)> {
    let Some(entry) = entry else {
        return Ok((None, false, false));
    };

    let blob = repo.find_blob(entry.id).map_err(internal)?;
    let content = blob.content();

    if looks_binary(content) {
        return Ok((None, true, false));
    }

    if content.len() > MAX_SIDE_BYTES {
        // Slicing on a byte boundary can split a multi-byte character; the lossy
        // conversion turns that into a replacement character instead of panicking.
        let head = &content[..MAX_SIDE_BYTES];
        return Ok((Some(String::from_utf8_lossy(head).into_owned()), false, true));
    }

    Ok((Some(String::from_utf8_lossy(content).into_owned()), false, false))
}

/// Whether a blob looks binary: git's own heuristic, a NUL byte near the start.
fn looks_binary(content: &[u8]) -> bool {
    content
        .iter()
        .take(SNIFF_BYTES)
        .any(|byte| *byte == 0)
}

/// Whether the working tree copy still carries conflict markers.
///
/// Not used to block a resolution — a user may legitimately keep a marker-like
/// line — but the UI shows it so "mark resolved" on an untouched file is a
/// conscious act rather than an accident.
fn has_markers(repo: &Repository, file: &str) -> bool {
    let Some(root) = repo.workdir() else {
        return false;
    };
    let Ok(text) = fs::read_to_string(root.join(file)) else {
        return false;
    };

    text.lines().take(50_000).any(|line| {
        let trimmed = line.trim_end();
        trimmed.starts_with("<<<<<<<") || trimmed.starts_with(">>>>>>>")
    })
}

fn internal(err: git2::Error) -> IpcError {
    IpcError::new(ErrCode::Internal, err.message().to_string())
}

#[cfg(test)]
mod tests {
    use std::fs;

    use crate::merge::{merge_start, operation_continue};
    use crate::testutil::{commit_file, git, repo_with_commit};

    use super::*;

    /// Both branches edit the same line, so the merge conflicts on `a.txt`.
    fn content_conflict(tag: &str) -> std::path::PathBuf {
        let dir = repo_with_commit(tag);
        git(&dir, &["checkout", "-q", "-b", "other"]);
        commit_file(&dir, "a.txt", "theirs\n", "theirs edits a");
        git(&dir, &["checkout", "-q", "main"]);
        commit_file(&dir, "a.txt", "ours\n", "ours edits a");
        merge_start(&dir, "other").expect("a conflict is a result");
        dir
    }

    #[test]
    fn reads_all_three_sides_from_the_index() {
        let dir = content_conflict("sides");
        let sides = conflict_sides(&dir, "a.txt").expect("sides should be readable");

        assert_eq!(sides.base.as_deref(), Some("hello\n"));
        assert_eq!(sides.ours.as_deref(), Some("ours\n"));
        assert_eq!(sides.theirs.as_deref(), Some("theirs\n"));
        assert!(!sides.binary);
        assert!(!sides.truncated);
        assert!(sides.markers, "the working tree still holds the markers");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn taking_ours_keeps_our_content_and_clears_the_conflict() {
        let dir = content_conflict("take-ours");

        let state = resolve_conflict(&dir, "a.txt", ConflictResolution::Ours)
            .expect("resolution should succeed");
        assert!(state.conflicts.is_empty(), "the path is resolved");
        assert!(state.in_progress, "the merge itself still needs continuing");

        let content = fs::read_to_string(dir.join("a.txt")).unwrap();
        assert_eq!(content.trim(), "ours");

        operation_continue(&dir).expect("continue should succeed");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn taking_theirs_keeps_their_content() {
        let dir = content_conflict("take-theirs");

        resolve_conflict(&dir, "a.txt", ConflictResolution::Theirs).expect("resolution should work");
        let content = fs::read_to_string(dir.join("a.txt")).unwrap();
        assert_eq!(content.trim(), "theirs");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn mark_resolved_stages_an_edited_file() {
        let dir = content_conflict("mark-resolved");
        fs::write(dir.join("a.txt"), "hand merged\n").expect("failed to write");

        let state = resolve_conflict(&dir, "a.txt", ConflictResolution::MarkResolved)
            .expect("marking should succeed");
        assert!(state.conflicts.is_empty());

        operation_continue(&dir).expect("continue should succeed");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn taking_our_side_of_a_deletion_removes_the_file() {
        // We deleted a.txt, they modified it: "ours" is the deletion.
        let dir = repo_with_commit("delete-ours");
        git(&dir, &["checkout", "-q", "-b", "other"]);
        commit_file(&dir, "a.txt", "theirs\n", "theirs edits a");

        git(&dir, &["checkout", "-q", "main"]);
        git(&dir, &["rm", "-q", "a.txt"]);
        git(&dir, &["commit", "-q", "-m", "ours deletes a"]);

        let outcome = merge_start(&dir, "other").expect("a conflict is a result");
        assert!(outcome.conflicted);

        let state = resolve_conflict(&dir, "a.txt", ConflictResolution::Ours)
            .expect("taking the deleted side should work");
        assert!(state.conflicts.is_empty());
        assert!(!dir.join("a.txt").exists(), "the file stays deleted");

        operation_continue(&dir).expect("continue should succeed");
        assert!(!dir.join("a.txt").exists());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn resolving_an_unconflicted_path_reports_not_found() {
        let dir = repo_with_commit("not-conflicted");
        let err = conflict_sides(&dir, "a.txt").expect_err("nothing is conflicted here");
        assert!(matches!(err.code, ErrCode::NotFound));

        let _ = fs::remove_dir_all(&dir);
    }
}
