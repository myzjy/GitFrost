//! Single-file diffs and staging.
//!
//! Responsibility split:
//! - **Read**: `git diff` for tracked files — it applies `.gitattributes`
//!   filters and the user's diff configuration, which libgit2 would have to
//!   reimplement; untracked files get a synthesized all-added patch
//! - **Parse**: `gitfrost-diff` (pure logic, unit tested without a repository)
//! - **Write**: `git add` / `git restore --staged` for whole files and
//!   `git apply --cached [--reverse]` for single hunks — the same mechanism
//!   `git add -p` uses, so filters and hooks keep working
//!
//! Every incoming path is repository-relative and comes from the status listing.
//! It is still validated: a path starting with `-` would be read as an option,
//! and `..` would reach outside the working tree.

use std::fs;
use std::path::{Component, Path};

use gitfrost_diff::{MAX_DIFF_BYTES, MAX_DIFF_LINES};
use gitfrost_ipc::{
    DiffHunk, DiffLine, DiffLineKind, ErrCode, FileDiff, IpcError, IpcResult, WorktreeStatus,
};

use crate::cli;

/// Bytes scanned when deciding whether a file is binary (same window git uses).
const BINARY_SNIFF_BYTES: usize = 8000;

/// Structured diff of one file.
///
/// `staged = true` compares HEAD with the index, `staged = false` compares the
/// index with the working tree.
pub fn file_diff(path: &Path, file: &str, staged: bool) -> IpcResult<FileDiff> {
    let repo = crate::discover(path)?;
    let root = crate::branch::repo_root(path)?;
    let file = safe_rel_path(file)?;

    // Untracked files produce no `git diff` output at all, yet the panel has to
    // preview what is about to be added.
    if !staged && is_untracked(&repo, file) {
        return untracked_diff(&root, file);
    }

    let text = diff_text(&root, file, staged)?;
    Ok(build(&text, file, staged, false))
}

/// Stages whole files: additions, modifications and deletions alike.
pub fn stage_paths(path: &Path, files: &[String]) -> IpcResult<WorktreeStatus> {
    cli::ensure_write_ready()?;
    let root = crate::branch::repo_root(path)?;
    let paths = clean_paths(files)?;
    if paths.is_empty() {
        return crate::status::read_status(path);
    }

    let mut args = vec!["add", "-A", "--"];
    args.extend(paths.iter().map(String::as_str));
    cli::run_git(&root, &args)?;

    crate::status::read_status(path)
}

/// Unstages whole files.
///
/// `git restore --staged` needs a HEAD to restore from; a repository without
/// commits falls back to removing the entries from the index.
pub fn unstage_paths(path: &Path, files: &[String]) -> IpcResult<WorktreeStatus> {
    cli::ensure_write_ready()?;
    let repo = crate::discover(path)?;
    let root = crate::branch::repo_root(path)?;
    let paths = clean_paths(files)?;
    if paths.is_empty() {
        return crate::status::read_status(path);
    }

    let empty = repo.is_empty().unwrap_or(false);
    let mut args: Vec<&str> = if empty {
        vec!["rm", "--cached", "-r", "-q", "--"]
    } else {
        vec!["restore", "--staged", "--"]
    };
    args.extend(paths.iter().map(String::as_str));
    cli::run_git(&root, &args)?;

    crate::status::read_status(path)
}

/// Stages one hunk of the working tree diff.
pub fn stage_hunk(path: &Path, file: &str, hunk_index: u32) -> IpcResult<WorktreeStatus> {
    cli::ensure_write_ready()?;
    let root = crate::branch::repo_root(path)?;
    let file = safe_rel_path(file)?;

    let text = diff_text(&root, file, false)?;
    let patch = single_hunk_patch(&text, hunk_index)?;
    cli::run_git_input(
        &root,
        &["apply", "--cached", "--whitespace=nowarn", "-"],
        &patch,
    )?;

    crate::status::read_status(path)
}

/// Unstages one hunk of the staged diff (reverse-applying it to the index).
pub fn unstage_hunk(path: &Path, file: &str, hunk_index: u32) -> IpcResult<WorktreeStatus> {
    cli::ensure_write_ready()?;
    let root = crate::branch::repo_root(path)?;
    let file = safe_rel_path(file)?;

    let text = diff_text(&root, file, true)?;
    let patch = single_hunk_patch(&text, hunk_index)?;
    cli::run_git_input(
        &root,
        &["apply", "--cached", "--reverse", "--whitespace=nowarn", "-"],
        &patch,
    )?;

    crate::status::read_status(path)
}

/// Runs `git diff` for one file and returns its raw unified diff.
fn diff_text(root: &Path, file: &str, staged: bool) -> IpcResult<String> {
    let mut args = vec!["diff", "--no-color", "--no-ext-diff", "--unified=3"];
    if staged {
        args.push("--cached");
    }
    args.push("--");
    args.push(file);
    cli::run_git(root, &args)
}

/// Builds a patch for one hunk out of a diff that is no longer on screen.
///
/// Re-reading instead of accepting a patch from the frontend keeps the backend
/// stateless: there is no cache to invalidate when the file changes under us.
fn single_hunk_patch(text: &str, hunk_index: u32) -> IpcResult<String> {
    let parsed = gitfrost_diff::parse(text);

    if parsed.is_binary() {
        return Err(IpcError::new(
            ErrCode::Internal,
            "a binary file has no stageable hunks",
        ));
    }
    if parsed.is_new_file() || parsed.is_deleted_file() {
        return Err(IpcError::new(
            ErrCode::Internal,
            "whole-file changes cannot be staged hunk by hunk",
        )
        .with_hint("stage or unstage the file as a whole"));
    }

    let slot = hunk_index as usize;
    if slot >= parsed.hunks.len() {
        return Err(IpcError::new(
            ErrCode::OutOfDate,
            format!("hunk {hunk_index} is no longer part of the diff"),
        )
        .with_hint("refresh the changes list and try again"));
    }

    Ok(gitfrost_diff::build_patch(&parsed, &[slot]))
}

/// Converts a parsed diff into the IPC shape, applying the degradation rules.
fn build(text: &str, file: &str, staged: bool, untracked: bool) -> FileDiff {
    let parsed = gitfrost_diff::parse(text);
    let binary = parsed.is_binary();

    // Degradation: a 200 MB generated file must not be turned into DOM nodes.
    let truncated =
        !binary && (text.len() > MAX_DIFF_BYTES || parsed.line_count() > MAX_DIFF_LINES);

    let hunks = if binary || truncated {
        Vec::new()
    } else {
        parsed
            .hunks
            .iter()
            .enumerate()
            .map(|(index, hunk)| DiffHunk {
                index: index as u32,
                old_start: hunk.old_start,
                old_lines: hunk.old_lines,
                new_start: hunk.new_start,
                new_lines: hunk.new_lines,
                heading: hunk.heading.clone(),
                lines: hunk
                    .lines
                    .iter()
                    .map(|line| DiffLine {
                        kind: match line.kind {
                            gitfrost_diff::LineKind::Context => DiffLineKind::Context,
                            gitfrost_diff::LineKind::Added => DiffLineKind::Added,
                            gitfrost_diff::LineKind::Removed => DiffLineKind::Removed,
                        },
                        old_no: line.old_no,
                        new_no: line.new_no,
                        text: line.text.clone(),
                    })
                    .collect(),
            })
            .collect()
    };

    // A new or deleted file is added or removed as a whole: reverse-applying one
    // hunk of it would leave the index in a state git cannot check out.
    let hunk_stageable = !untracked
        && !binary
        && !truncated
        && !parsed.hunks.is_empty()
        && !parsed.is_new_file()
        && !parsed.is_deleted_file();

    FileDiff {
        path: file.to_string(),
        staged,
        binary,
        truncated,
        is_untracked: untracked,
        hunk_stageable,
        additions: parsed.additions,
        deletions: parsed.deletions,
        hunks,
    }
}

/// Renders an untracked file as an all-added diff.
fn untracked_diff(root: &Path, file: &str) -> IpcResult<FileDiff> {
    let full = root.join(file);
    let meta = fs::metadata(&full).map_err(|err| {
        IpcError::new(ErrCode::NotFound, format!("{file}: {err}"))
            .with_hint("the file is gone; refresh the changes list")
    })?;

    if meta.len() > MAX_DIFF_BYTES as u64 {
        return Ok(FileDiff {
            path: file.to_string(),
            staged: false,
            binary: false,
            truncated: true,
            is_untracked: true,
            hunk_stageable: false,
            additions: 0,
            deletions: 0,
            hunks: Vec::new(),
        });
    }

    let bytes = fs::read(&full).map_err(|err| {
        IpcError::new(ErrCode::PermissionDenied, format!("{file}: {err}"))
            .with_hint("check that the file is readable by the current user")
    })?;

    if looks_binary(&bytes) {
        return Ok(FileDiff {
            path: file.to_string(),
            staged: false,
            binary: true,
            truncated: false,
            is_untracked: true,
            hunk_stageable: false,
            additions: 0,
            deletions: 0,
            hunks: Vec::new(),
        });
    }

    // Invalid UTF-8 (a GBK source file, for instance) is shown with replacement
    // characters rather than failing: it is still a useful preview.
    let content = String::from_utf8_lossy(&bytes);
    let text = gitfrost_diff::synthetic_add(file, &content);
    Ok(build(&text, file, false, true))
}

/// A NUL byte in the first few KB is the same heuristic git uses.
fn looks_binary(bytes: &[u8]) -> bool {
    bytes.iter().take(BINARY_SNIFF_BYTES).any(|byte| *byte == 0)
}

/// Whether a path is absent from the index but present on disk.
fn is_untracked(repo: &git2::Repository, file: &str) -> bool {
    let tracked = repo
        .index()
        .ok()
        .map(|index| index.get_path(Path::new(file), 0).is_some())
        .unwrap_or(false);
    if tracked {
        return false;
    }
    repo.workdir()
        .map(|workdir| workdir.join(file).exists())
        .unwrap_or(false)
}

/// Rejects anything that is not a plain repository-relative path.
pub(crate) fn safe_rel_path(file: &str) -> IpcResult<&str> {
    let trimmed = file.trim();
    if trimmed.is_empty() {
        return Err(IpcError::new(ErrCode::NotFound, "empty file path"));
    }
    if trimmed.starts_with('-') {
        return Err(IpcError::new(
            ErrCode::InvalidName,
            format!("a path may not start with -: {trimmed}"),
        ));
    }

    let path = Path::new(trimmed);
    if path.is_absolute() {
        return Err(IpcError::new(
            ErrCode::InvalidName,
            format!("expected a repository-relative path: {trimmed}"),
        ));
    }
    if path
        .components()
        .any(|part| matches!(part, Component::ParentDir))
    {
        return Err(IpcError::new(
            ErrCode::InvalidName,
            format!("a path may not leave the repository: {trimmed}"),
        ));
    }

    Ok(trimmed)
}

/// Validates and de-duplicates a batch of paths.
fn clean_paths(files: &[String]) -> IpcResult<Vec<String>> {
    let mut out: Vec<String> = Vec::with_capacity(files.len());
    for file in files {
        let path = safe_rel_path(file)?.to_string();
        if !out.contains(&path) {
            out.push(path);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;

    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let mut path = std::env::temp_dir();
        path.push(format!("gitfrost-diff-{}-{}", tag, std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("failed to create temp dir");
        path
    }

    fn git(dir: &Path, args: &[&str]) {
        cli::run_git(dir, args).unwrap_or_else(|err| panic!("git {args:?} failed: {err:?}"));
    }

    /// Creates a repository with one committed file. Uses the git CLI so the
    /// fixtures do not depend on libgit2 index details.
    fn init_repo(tag: &str, file: &str, content: &str) -> PathBuf {
        let dir = temp_dir(tag);
        git(&dir, &["init", "-q"]);
        fs::write(dir.join(file), content).unwrap();
        commit_all(&dir, "first");
        dir
    }

    fn commit_all(dir: &Path, message: &str) {
        git(dir, &["add", "-A"]);
        git(
            dir,
            &[
                "-c",
                "user.name=gitfrost",
                "-c",
                "user.email=test@gitfrost.local",
                "commit",
                "-q",
                "-m",
                message,
            ],
        );
    }

    /// Thirty numbered lines, so two edits far apart yield two hunks.
    fn numbered() -> String {
        (1..=30).map(|n| format!("line {n}\n")).collect::<String>()
    }

    #[test]
    fn reports_modified_file_line_by_line() {
        let dir = init_repo("modified", "a.txt", "one\ntwo\n");
        fs::write(dir.join("a.txt"), "one\nTWO\nthree\n").unwrap();

        let diff = file_diff(&dir, "a.txt", false).expect("diff failed");

        assert!(!diff.binary && !diff.truncated && !diff.staged);
        assert!(diff.hunk_stageable);
        assert_eq!(diff.additions, 2);
        assert_eq!(diff.deletions, 1);
        assert_eq!(diff.hunks.len(), 1);
        assert_eq!(diff.hunks[0].lines[1].kind, DiffLineKind::Removed);
        assert_eq!(diff.hunks[0].lines[1].text, "two");
        assert_eq!(diff.hunks[0].lines[2].kind, DiffLineKind::Added);
        assert_eq!(diff.hunks[0].lines[2].new_no, Some(2));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn previews_untracked_file_as_added() {
        let dir = init_repo("untracked", "a.txt", "one\n");
        fs::write(dir.join("new file.txt"), "alpha\nbeta\n").unwrap();

        let diff = file_diff(&dir, "new file.txt", false).expect("diff failed");

        assert!(diff.is_untracked);
        assert!(
            !diff.hunk_stageable,
            "an untracked file is added as a whole"
        );
        assert_eq!(diff.additions, 2);
        assert_eq!(diff.hunks[0].lines.len(), 2);
        assert_eq!(diff.hunks[0].lines[1].text, "beta");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn detects_binary_file() {
        let dir = init_repo("binary", "blob.bin", "text\n");
        fs::write(dir.join("blob.bin"), [0u8, 1, 2, 3, 0, 255]).unwrap();

        let diff = file_diff(&dir, "blob.bin", false).expect("diff failed");

        assert!(diff.binary);
        assert!(diff.hunks.is_empty());
        assert!(!diff.hunk_stageable);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn stages_and_unstages_a_whole_file() {
        let dir = init_repo("file-stage", "a.txt", "one\n");
        fs::write(dir.join("a.txt"), "two\n").unwrap();

        let status = stage_paths(&dir, &["a.txt".to_string()]).expect("stage failed");
        assert_eq!(status.staged, 1);
        assert_eq!(status.unstaged, 0);

        let staged = file_diff(&dir, "a.txt", true).expect("diff failed");
        assert!(staged.staged);
        assert_eq!(staged.additions, 1);

        let status = unstage_paths(&dir, &["a.txt".to_string()]).expect("unstage failed");
        assert_eq!(status.staged, 0);
        assert_eq!(status.unstaged, 1);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn stages_only_the_requested_hunk() {
        let dir = init_repo("hunk-stage", "a.txt", &numbered());

        // Two edits far enough apart to land in separate hunks.
        let edited = numbered()
            .replace("line 2\n", "line two\n")
            .replace("line 28\n", "line twenty-eight\n");
        fs::write(dir.join("a.txt"), edited).unwrap();

        let diff = file_diff(&dir, "a.txt", false).expect("diff failed");
        assert_eq!(diff.hunks.len(), 2, "fixture must produce two hunks");

        let status = stage_hunk(&dir, "a.txt", 0).expect("hunk stage failed");
        assert_eq!(status.staged, 1, "the file becomes staged");
        assert_eq!(status.unstaged, 1, "the other hunk stays in the worktree");

        let staged = cli::run_git(&dir, &["diff", "--cached", "--", "a.txt"]).unwrap();
        assert!(staged.contains("+line two"));
        assert!(
            !staged.contains("line twenty-eight"),
            "the second hunk must not be staged"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn unstages_a_single_hunk() {
        let dir = init_repo("hunk-unstage", "a.txt", &numbered());
        let edited = numbered()
            .replace("line 2\n", "line two\n")
            .replace("line 28\n", "line twenty-eight\n");
        fs::write(dir.join("a.txt"), edited).unwrap();
        // Stage both edits so HEAD and the index differ in two hunks.
        git(&dir, &["add", "-A"]);

        let diff = file_diff(&dir, "a.txt", true).expect("diff failed");
        assert_eq!(diff.hunks.len(), 2);

        let status = unstage_hunk(&dir, "a.txt", 1).expect("hunk unstage failed");

        let staged = cli::run_git(&dir, &["diff", "--cached", "--", "a.txt"]).unwrap();
        assert!(staged.contains("+line two"));
        assert!(!staged.contains("line twenty-eight"));
        assert_eq!(status.staged, 1, "one hunk is still staged");
        assert_eq!(status.unstaged, 1, "the unstaged hunk comes back");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_stale_hunk_index() {
        let dir = init_repo("stale-hunk", "a.txt", &numbered());
        fs::write(
            dir.join("a.txt"),
            numbered().replace("line 2\n", "line two\n"),
        )
        .unwrap();

        let err = stage_hunk(&dir, "a.txt", 7).expect_err("out-of-range hunk must fail");
        assert!(matches!(err.code, ErrCode::OutOfDate));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_paths_escaping_the_repository() {
        let dir = init_repo("escape", "a.txt", "one\n");

        assert!(matches!(
            safe_rel_path("../outside.txt").unwrap_err().code,
            ErrCode::InvalidName
        ));
        assert!(matches!(
            safe_rel_path("-rf").unwrap_err().code,
            ErrCode::InvalidName
        ));
        assert!(matches!(
            safe_rel_path("").unwrap_err().code,
            ErrCode::NotFound
        ));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn unstages_in_a_repository_without_commits() {
        let dir = temp_dir("empty-unstage");
        git(&dir, &["init", "-q"]);
        fs::write(dir.join("a.txt"), "one\n").unwrap();

        let status = stage_paths(&dir, &["a.txt".to_string()]).expect("stage failed");
        assert_eq!(status.staged, 1);

        let status = unstage_paths(&dir, &["a.txt".to_string()]).expect("unstage failed");
        assert_eq!(status.staged, 0);
        assert_eq!(status.untracked, 1);

        let _ = fs::remove_dir_all(&dir);
    }
}
