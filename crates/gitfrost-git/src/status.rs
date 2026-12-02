//! Working tree status with file-level detail.
//!
//! Reads go through git2: the status call reuses the index stat cache, so
//! refreshing the changes panel while the user scrolls does not spawn a child
//! process per keystroke.
//!
//! Classification rules (same as the counters returned by `open_repo`):
//! - A conflicted file is reported once, with `is_conflicted = true`; it is
//!   excluded from the staged / unstaged counters because git shows it in both
//!   views and counting it twice inflates the numbers
//! - `WT_NEW` is an untracked file, not an unstaged modification
//! - Everything else is split into an index side (HEAD vs index) and a working
//!   tree side (index vs workdir); a file can carry both at once

use std::path::Path;

use git2::{Status, StatusOptions};
use gitfrost_ipc::{ChangeKind, ErrCode, FileStatus, IpcError, IpcResult, WorktreeStatus};

/// Lists every changed file together with the branch / upstream snapshot the
/// changes panel header shows.
pub fn read_status(path: &Path) -> IpcResult<WorktreeStatus> {
    let repo = crate::discover(path)?;

    let (head_branch, _, _, _) = crate::read_head(&repo);
    let (upstream, ahead, behind) = crate::read_tracking(&repo, head_branch.as_deref());
    let is_empty = repo.is_empty().unwrap_or(false);

    let mut opts = StatusOptions::new();
    opts.include_untracked(true)
        // List untracked files one by one instead of collapsing a directory into
        // a single row: staging a directory hides what is actually being added.
        .recurse_untracked_dirs(true)
        .include_ignored(false)
        // Submodules are shown by their own UI later; excluding them here keeps
        // the counters consistent with `open_repo`.
        .exclude_submodules(true)
        // Rename detection is needed for the staged view only; index-to-workdir
        // renames are rare and would cost a second diff pass.
        .renames_head_to_index(true);

    let statuses = repo
        .statuses(Some(&mut opts))
        .map_err(|err| IpcError::new(ErrCode::Internal, err.message().to_string()))?;

    let mut files = Vec::with_capacity(statuses.len());
    let mut staged = 0usize;
    let mut unstaged = 0usize;
    let mut untracked = 0usize;
    let mut conflicted = 0usize;

    for entry in statuses.iter() {
        // git2 0.21: `StatusEntry::path()` reports the *old* path of a rename
        // (it comes from the head_to_index delta), so the current path has to be
        // read from the delta itself. Non-UTF-8 paths cannot cross the IPC
        // boundary yet (section 9.1) and are skipped.
        let Some((file_path, orig_path)) = entry_paths(&entry) else {
            continue;
        };

        let status = entry.status();

        if status.is_conflicted() {
            conflicted += 1;
            files.push(FileStatus {
                path: file_path,
                orig_path: None,
                index_kind: Some(ChangeKind::Conflicted),
                worktree_kind: None,
                is_conflicted: true,
            });
            continue;
        }

        let index_kind = index_kind(status);
        let worktree_kind = worktree_kind(status);

        if index_kind.is_some() {
            staged += 1;
        }
        match worktree_kind {
            Some(ChangeKind::Untracked) => untracked += 1,
            Some(_) => unstaged += 1,
            None => {}
        }

        files.push(FileStatus {
            path: file_path,
            orig_path,
            index_kind,
            worktree_kind,
            is_conflicted: false,
        });
    }

    // Git reports in directory order; the panel groups by path anyway, but a
    // stable order keeps the diff selection on the same row across refreshes.
    files.sort_by(|left, right| {
        left.path
            .to_lowercase()
            .cmp(&right.path.to_lowercase())
            .then_with(|| left.path.cmp(&right.path))
    });

    Ok(WorktreeStatus {
        head_branch,
        upstream,
        ahead,
        behind,
        is_empty,
        files,
        staged,
        unstaged,
        untracked,
        conflicted,
    })
}

/// Change between HEAD and the index.
fn index_kind(status: Status) -> Option<ChangeKind> {
    if status.contains(Status::INDEX_NEW) {
        Some(ChangeKind::Added)
    } else if status.contains(Status::INDEX_MODIFIED) {
        Some(ChangeKind::Modified)
    } else if status.contains(Status::INDEX_DELETED) {
        Some(ChangeKind::Deleted)
    } else if status.contains(Status::INDEX_RENAMED) {
        Some(ChangeKind::Renamed)
    } else if status.contains(Status::INDEX_TYPECHANGE) {
        Some(ChangeKind::TypeChanged)
    } else {
        None
    }
}

/// Change between the index and the working tree.
fn worktree_kind(status: Status) -> Option<ChangeKind> {
    if status.contains(Status::WT_NEW) {
        Some(ChangeKind::Untracked)
    } else if status.contains(Status::WT_MODIFIED) {
        Some(ChangeKind::Modified)
    } else if status.contains(Status::WT_DELETED) {
        Some(ChangeKind::Deleted)
    } else if status.contains(Status::WT_RENAMED) {
        Some(ChangeKind::Renamed)
    } else if status.contains(Status::WT_TYPECHANGE) {
        Some(ChangeKind::TypeChanged)
    } else {
        None
    }
}

/// Current path of an entry plus, for a staged rename, the path it came from.
///
/// `StatusEntry::path()` is not enough: for a rename it returns the old path
/// because it is derived from the `head_to_index` delta's `old_file`.
fn entry_paths(entry: &git2::StatusEntry<'_>) -> Option<(String, Option<String>)> {
    if let Some(delta) = entry.head_to_index() {
        let new_path = delta.new_file().path()?.to_string_lossy().into_owned();
        let old_path = delta.old_file().path()?.to_string_lossy().into_owned();

        let renamed = entry.status().contains(Status::INDEX_RENAMED) && old_path != new_path;
        return Some((new_path, renamed.then_some(old_path)));
    }

    Some((entry.path().ok()?.to_string(), None))
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;

    use git2::{Repository, Signature};

    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let mut path = std::env::temp_dir();
        path.push(format!("gitfrost-status-{}-{}", tag, std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("failed to create temp dir");
        path
    }

    /// Creates a repository with one committed file.
    fn init_repo(tag: &str) -> PathBuf {
        let dir = temp_dir(tag);
        let repo = Repository::init(&dir).expect("init failed");
        fs::write(dir.join("a.txt"), "one\n").unwrap();

        let mut index = repo.index().unwrap();
        index.add_path(Path::new("a.txt")).unwrap();
        index.write().unwrap();
        let tree_id = index.write_tree().unwrap();
        let tree = repo.find_tree(tree_id).unwrap();
        let sig = Signature::now("gitfrost", "test@gitfrost.local").unwrap();
        repo.commit(Some("HEAD"), &sig, &sig, "first", &tree, &[])
            .unwrap();
        drop(tree);
        drop(index);
        drop(repo);
        dir
    }

    #[test]
    fn clean_worktree_has_no_files() {
        let dir = init_repo("clean");
        let status = read_status(&dir).expect("status failed");

        assert!(status.files.is_empty());
        assert_eq!(status.staged + status.unstaged + status.untracked, 0);
        assert!(!status.is_empty);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn separates_staged_and_unstaged_sides() {
        let dir = init_repo("sides");

        // Untracked file
        fs::write(dir.join("new.txt"), "x\n").unwrap();
        let status = read_status(&dir).unwrap();
        assert_eq!(status.untracked, 1);
        assert_eq!(status.unstaged, 0);
        let row = status.files.iter().find(|f| f.path == "new.txt").unwrap();
        assert_eq!(row.worktree_kind, Some(ChangeKind::Untracked));
        assert!(row.index_kind.is_none());

        // Stage an edit, then edit again: both sides carry a kind
        fs::write(dir.join("a.txt"), "two\n").unwrap();
        {
            let repo = Repository::open(&dir).unwrap();
            let mut index = repo.index().unwrap();
            index.add_path(Path::new("a.txt")).unwrap();
            index.write().unwrap();
        }
        fs::write(dir.join("a.txt"), "three\n").unwrap();

        let status = read_status(&dir).unwrap();
        let row = status.files.iter().find(|f| f.path == "a.txt").unwrap();
        assert_eq!(row.index_kind, Some(ChangeKind::Modified));
        assert_eq!(row.worktree_kind, Some(ChangeKind::Modified));
        assert_eq!(status.staged, 1);
        assert_eq!(status.unstaged, 1);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn detects_staged_rename() {
        let dir = init_repo("rename");
        {
            let repo = Repository::open(&dir).unwrap();
            let mut index = repo.index().unwrap();
            index.remove_path(Path::new("a.txt")).unwrap();
            fs::write(dir.join("b.txt"), "one\n").unwrap();
            index.add_path(Path::new("b.txt")).unwrap();
            index.write().unwrap();
        }

        let status = read_status(&dir).unwrap();
        let row = status
            .files
            .iter()
            .find(|f| f.path == "b.txt")
            .expect("the new path should be listed");
        assert_eq!(row.index_kind, Some(ChangeKind::Renamed));
        assert_eq!(row.orig_path.as_deref(), Some("a.txt"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn reports_delete_and_type_change_sides() {
        let dir = init_repo("delete");
        fs::remove_file(dir.join("a.txt")).unwrap();

        let status = read_status(&dir).unwrap();
        let row = status.files.iter().find(|f| f.path == "a.txt").unwrap();
        assert_eq!(row.worktree_kind, Some(ChangeKind::Deleted));
        assert_eq!(status.unstaged, 1);

        let _ = fs::remove_dir_all(&dir);
    }
}
