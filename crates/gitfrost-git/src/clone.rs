//! Cloning: the only write path that creates a repository instead of changing
//! one.
//!
//! Same rule as the rest of the write side — `git clone` runs as a child process,
//! so credential helpers, SSH config, LFS smudge filters and `--depth` all behave
//! exactly as they do in a terminal.
//!
//! Two behaviours here are not obvious and are both about leaving the disk in a
//! usable state:
//!
//! - A failed or cancelled clone **removes the directory it created**. git refuses
//!   to clone into a non-empty directory, so a half-written `.git` would make every
//!   subsequent retry fail with an error that says nothing about the real cause.
//! - The cleanup only ever touches a directory this call created. A pre-existing
//!   directory can hold the user's files and must never be deleted.

use std::path::Path;
use std::sync::atomic::AtomicBool;

use gitfrost_ipc::{CloneReport, ErrCode, IpcError, IpcResult};

use crate::cli::{ensure_write_ready, run_git_stream};
use crate::sync::keep_line;

/// Clones `url` into `dest`.
///
/// `branch` selects a non-default branch (a tag works too and yields a detached
/// HEAD); `depth` limits history for large remotes. Progress lines are forwarded
/// through `on_line` and `cancel` is polled between them.
pub fn clone_repo<F>(
    url: &str,
    dest: &Path,
    branch: Option<&str>,
    depth: Option<u32>,
    cancel: Option<&AtomicBool>,
    on_line: F,
) -> IpcResult<CloneReport>
where
    F: FnMut(&str),
{
    ensure_write_ready()?;
    let url = validate_url(url)?;

    if dest.as_os_str().is_empty() {
        return Err(IpcError::new(
            ErrCode::InvalidName,
            "the destination directory is empty",
        )
        .with_hint("pick a folder to clone into"));
    }

    // `to_str` instead of `to_string_lossy`: a replacement character would point
    // git at a directory that does not exist, and the error it returns would be
    // about the wrong path.
    let dest_text = dest.to_str().ok_or_else(|| {
        IpcError::new(
            ErrCode::InvalidName,
            format!("the destination path is not valid UTF-8: {}", dest.display()),
        )
        .with_hint("choose a folder whose path uses supported characters")
    })?;

    check_destination(dest)?;

    let existed_before = dest.exists();
    if let Some(parent) = dest.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|err| {
                IpcError::new(
                    ErrCode::PermissionDenied,
                    format!("failed to create {}: {err}", parent.display()),
                )
                .with_hint("choose a folder you can write to")
            })?;
        }
    }

    // The branch name is user input but git validates it; depth is a number, so
    // it cannot inject anything. `--` still separates the URL so a value starting
    // with `-` can never be read as an option.
    let depth_text = depth.filter(|value| *value > 0).map(|value| value.to_string());
    let mut args: Vec<&str> = vec!["clone", "--progress"];
    if let Some(name) = branch {
        args.push("--branch");
        args.push(name);
    }
    if let Some(ref text) = depth_text {
        args.push("--depth");
        args.push(text);
    }
    args.push("--");
    args.push(&url);
    args.push(dest_text);

    let cwd = dest
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));

    let output = match run_git_stream(cwd, &args, cancel, on_line) {
        Ok(output) => output,
        Err(err) => {
            // Cancelled or failed: only undo what this call created.
            if !existed_before {
                let _ = std::fs::remove_dir_all(dest);
            }
            return Err(err);
        }
    };

    let info = crate::open_repo(dest)?;

    let mut lines = Vec::new();
    let mut previous: Option<&str> = None;
    for raw in output.stderr.lines().chain(output.stdout.lines()).map(str::trim) {
        if !keep_line(raw) || previous == Some(raw) {
            continue;
        }
        previous = Some(raw);
        lines.push(raw.to_string());
    }
    let lines = lines.split_off(lines.len().saturating_sub(8));

    Ok(CloneReport {
        path: info.path,
        url,
        branch: info.head_branch,
        head_short: info.head_short,
        lines,
    })
}

/// Rejects a URL that git would read as an option or that cannot be a remote.
fn validate_url(url: &str) -> IpcResult<String> {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return Err(
            IpcError::new(ErrCode::InvalidName, "the repository URL is empty").with_hint(
                "for example https://github.com/myzjy/GitFrost.git or git@github.com:myzjy/GitFrost.git",
            ),
        );
    }
    if trimmed.starts_with('-') {
        return Err(IpcError::new(
            ErrCode::InvalidName,
            format!("a repository URL cannot begin with -: {trimmed}"),
        ));
    }
    if trimmed.chars().any(|c| c.is_control()) {
        return Err(IpcError::new(
            ErrCode::InvalidName,
            "the repository URL contains control characters",
        ));
    }
    Ok(trimmed.to_string())
}

/// Refuses a destination that is a file, or a directory that already has content.
///
/// An empty directory is fine: git clones into it and keeps the directory itself.
fn check_destination(dest: &Path) -> IpcResult<()> {
    let Ok(meta) = std::fs::metadata(dest) else {
        // Does not exist yet: the normal case.
        return Ok(());
    };

    if !meta.is_dir() {
        return Err(IpcError::new(
            ErrCode::AlreadyExists,
            format!("{} is a file, not a directory", dest.display()),
        )
        .with_hint("pick a different destination"));
    }

    let occupied = std::fs::read_dir(dest)
        .map(|mut entries| entries.next().is_some())
        .unwrap_or(false);

    if occupied {
        return Err(IpcError::new(
            ErrCode::AlreadyExists,
            format!("{} already exists and is not empty", dest.display()),
        )
        .with_hint("pick an empty folder, or a new folder name inside an existing one"));
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;

    use super::*;
    use crate::testutil::repo_with_commit;

    fn temp_target(tag: &str) -> PathBuf {
        let mut path = std::env::temp_dir();
        path.push(format!("gitfrost-clone-{}-{}", tag, std::process::id()));
        let _ = fs::remove_dir_all(&path);
        path
    }

    #[test]
    fn clones_a_local_repository() {
        let source = repo_with_commit("clone-source");
        let target = temp_target("local");

        // The default branch name depends on the machine's `init.defaultBranch`,
        // so the expectation is read from the source instead of hardcoded.
        let expected_branch = {
            let repo = git2::Repository::open(&source).unwrap();
            let head = repo.head().unwrap();
            head.shorthand().unwrap().to_string()
        };

        let report = clone_repo(source.to_str().unwrap(), &target, None, None, None, |_| {})
            .expect("cloning a local repository should succeed");

        assert_eq!(report.branch.as_deref(), Some(expected_branch.as_str()));
        assert_eq!(report.head_short.as_deref().map(str::len), Some(7));
        assert!(target.join("a.txt").is_file(), "the working tree is checked out");
        assert!(target.join(".git").is_dir());

        let _ = fs::remove_dir_all(&target);
        let _ = fs::remove_dir_all(&source);
    }

    #[test]
    fn refuses_a_destination_that_is_not_empty() {
        let source = repo_with_commit("clone-occupied-source");
        let target = temp_target("occupied");
        fs::create_dir_all(&target).unwrap();
        fs::write(target.join("keep.txt"), "user data").unwrap();

        let err = clone_repo(source.to_str().unwrap(), &target, None, None, None, |_| {})
            .expect_err("a non-empty destination must be refused");
        assert!(matches!(err.code, ErrCode::AlreadyExists));
        assert!(
            target.join("keep.txt").is_file(),
            "existing user files must survive the refusal"
        );

        let _ = fs::remove_dir_all(&target);
        let _ = fs::remove_dir_all(&source);
    }

    #[test]
    fn removes_the_directory_after_a_failed_clone() {
        let target = temp_target("missing-source");
        let missing = target.join("nope").join("repo.git");

        let err = clone_repo(missing.to_str().unwrap(), &target, None, None, None, |_| {})
            .expect_err("cloning a missing repository must fail");
        assert!(matches!(err.code, ErrCode::CloneFailed), "got {:?}", err.code);
        assert!(
            !target.exists(),
            "a failed clone must not leave a half-written directory behind"
        );
    }

    #[test]
    fn rejects_an_option_like_url() {
        let target = temp_target("dash-url");
        let err = clone_repo("--upload-pack=calc", &target, None, None, None, |_| {})
            .expect_err("an option-like URL must be rejected");
        assert!(matches!(err.code, ErrCode::InvalidName));
    }

    #[test]
    fn accepts_an_empty_destination_directory() {
        let source = repo_with_commit("clone-empty-dest-source");
        let target = temp_target("empty-dest");
        fs::create_dir_all(&target).unwrap();

        let report = clone_repo(source.to_str().unwrap(), &target, None, None, None, |_| {})
            .expect("an empty directory is a valid clone destination");
        assert!(report.head_short.is_some());

        let _ = fs::remove_dir_all(&target);
        let _ = fs::remove_dir_all(&source);
    }
}
