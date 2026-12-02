//! git CLI runner: **the only exit point for every write path**.
//!
//! Why writes never go through libgit2 (red line R2): libgit2 does not run Git
//! hooks, and LFS filters plus `commit.gpgsign` would have to be reimplemented.
//! Delegating writes to the user's own git keeps all of that correct for free.
//!
//! Three standing constraints:
//! - Force `-c core.quotepath=false`: otherwise CJK paths get escaped into `\344\275\240`
//! - Force `LC_ALL=C`: git error text is matched by keyword and must not be localized
//! - Force `GIT_TERMINAL_PROMPT=0`: a GUI has no terminal, so waiting for input hangs forever

use std::path::{Path, PathBuf};
use std::process::Command;

use gitfrost_ipc::{ErrCode, GitEnv, IpcError, IpcResult};

use crate::{GitVersion, MINIMUM_GIT};

/// Windows: do not pop a console window (a GUI spawning a child process flashes
/// a black box by default).
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Locates the git executable.
///
/// An explicit path (configured in settings) wins; otherwise PATH is searched.
/// When nothing is found the literal `git` is returned so `spawn` reports
/// NotFound itself, which the caller maps to GitMissing.
pub fn resolve_git(explicit: Option<&Path>) -> PathBuf {
    if let Some(path) = explicit {
        if !path.as_os_str().is_empty() {
            return path.to_path_buf();
        }
    }
    find_in_path("git").unwrap_or_else(|| PathBuf::from("git"))
}

fn find_in_path(program: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    #[cfg(windows)]
    let extensions: &[&str] = &[".exe", ".cmd", ".bat", ""];
    #[cfg(not(windows))]
    let extensions: &[&str] = &[""];

    for dir in std::env::split_paths(&path_var) {
        for ext in extensions {
            let candidate = dir.join(format!("{program}{ext}"));
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

fn base_command(git: &Path) -> Command {
    let mut cmd = Command::new(git);
    cmd.env("LC_ALL", "C")
        .env("LANG", "C")
        .env("GIT_TERMINAL_PROMPT", "0");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

/// Probes the git runtime (version, path, whether the write minimum is met).
///
/// Read-only features do not depend on it; every write path must call it first.
pub fn detect_git(explicit: Option<&Path>) -> IpcResult<GitEnv> {
    let git = resolve_git(explicit);

    let output = base_command(&git).arg("--version").output().map_err(|err| {
        if err.kind() == std::io::ErrorKind::NotFound {
            IpcError::new(
                ErrCode::GitMissing,
                format!("git executable not found ({})", git.display()),
            )
            .with_hint("install Git and restart GitFrost, or point GitFrost at an existing git executable")
        } else {
            IpcError::new(ErrCode::Internal, format!("failed to run git: {err}"))
        }
    })?;

    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let version = GitVersion::parse(&stdout).ok_or_else(|| {
        IpcError::new(
            ErrCode::GitMissing,
            format!("cannot parse git version from output: {}", stdout.trim()),
        )
    })?;

    Ok(GitEnv {
        path: git.display().to_string(),
        version: version.to_string(),
        meets_minimum: version.meets_minimum(),
    })
}

/// Precondition check for write operations: git exists and meets the minimum
/// version (the concrete mitigation for risk R9).
pub fn ensure_write_ready() -> IpcResult<GitEnv> {
    let env = detect_git(None)?;
    if !env.meets_minimum {
        return Err(IpcError::new(
            ErrCode::GitMissing,
            format!(
                "git {} is older than the minimum required for writes: {MINIMUM_GIT}",
                env.version
            ),
        )
        .with_hint("upgrade git to 2.30 or newer; read-only features keep working until then"));
    }
    Ok(env)
}

/// Runs one git command inside `cwd` and returns stdout on success.
///
/// On failure the stderr is mapped into an `IpcError` carrying a `code` — the
/// frontend branches on that code only.
pub fn run_git(cwd: &Path, args: &[&str]) -> IpcResult<String> {
    let git = resolve_git(None);

    let output = base_command(&git)
        .current_dir(cwd)
        .arg("-c")
        .arg("core.quotepath=false")
        .args(args)
        .output()
        .map_err(|err| {
            if err.kind() == std::io::ErrorKind::NotFound {
                IpcError::new(
                    ErrCode::GitMissing,
                    format!("git executable not found ({})", git.display()),
                )
                .with_hint("install Git and restart GitFrost")
            } else {
                IpcError::new(ErrCode::Internal, format!("failed to run git: {err}"))
            }
        })?;

    if output.status.success() {
        return Ok(String::from_utf8_lossy(&output.stdout).into_owned());
    }

    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    Err(map_stderr(&stderr))
}

/// Maps git stderr into an error code.
///
/// This is the only place in the whole write path that depends on message text —
/// which is exactly why `base_command` forces `LC_ALL=C`.
/// Match order matters: `already exists` has to come before `does not exist`,
/// otherwise deleting a missing branch would be misclassified.
pub fn map_stderr(stderr: &str) -> IpcError {
    let text = stderr.trim();
    let first_line = text
        .lines()
        .find(|line| !line.trim().is_empty())
        .unwrap_or("git command failed")
        .trim()
        .to_string();

    let lower = text.to_ascii_lowercase();

    let (code, hint) = if lower.contains("not a git repository") {
        (
            ErrCode::NotARepo,
            Some("pick the directory that contains .git"),
        )
    } else if lower.contains("already exists") {
        (ErrCode::AlreadyExists, Some("try a different name"))
    } else if lower.contains("not fully merged") {
        (
            ErrCode::NotMerged,
            Some("the branch has unmerged commits; use force delete to discard them"),
        )
    } else if lower.contains("checked out at") || lower.contains("used by worktree") {
        (
            ErrCode::CurrentBranch,
            Some(
                "the branch is in use by the current working tree; switch to another branch first",
            ),
        )
    } else if lower.contains("would be overwritten")
        || lower.contains("commit your changes or stash")
        || lower.contains("please move or remove them")
    {
        (
            ErrCode::DirtyWorktree,
            Some("commit or stash local changes before switching branches"),
        )
    } else if lower.contains("not a valid object name")
        || lower.contains("invalid reference")
        || lower.contains("unknown revision")
        || lower.contains("no such branch")
        || lower.contains("does not exist")
    {
        (
            ErrCode::BranchNotFound,
            Some("check the spelling of the branch name"),
        )
    } else if lower.contains("not a valid branch name")
        || lower.contains("is not a valid branch name")
    {
        (
            ErrCode::InvalidName,
            Some("branch names cannot contain spaces, `..`, `~`, `^`, `:`, `?`, `*`, `[`, `\\`"),
        )
    } else {
        (ErrCode::Internal, None)
    };

    let err = IpcError::new(code, first_line);
    match hint {
        Some(hint) => err.with_hint(hint),
        None => err,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_duplicate_branch() {
        let err = map_stderr("fatal: a branch named 'dev' already exists");
        assert!(matches!(err.code, ErrCode::AlreadyExists));
        assert_eq!(err.message, "fatal: a branch named 'dev' already exists");
    }

    #[test]
    fn maps_unmerged_delete() {
        let err = map_stderr("error: the branch 'dev' is not fully merged");
        assert!(matches!(err.code, ErrCode::NotMerged));
        assert!(err.hint.is_some());
    }

    #[test]
    fn maps_current_branch_delete() {
        let err = map_stderr("error: cannot delete branch 'main' checked out at 'D:/repo'");
        assert!(matches!(err.code, ErrCode::CurrentBranch));
    }

    #[test]
    fn maps_dirty_worktree_switch() {
        let err = map_stderr(
            "error: Your local changes to the following files would be overwritten by checkout:\n\ta.txt\nPlease commit your changes or stash them before you switch branches.",
        );
        assert!(matches!(err.code, ErrCode::DirtyWorktree));
        assert_eq!(
            err.message,
            "error: Your local changes to the following files would be overwritten by checkout:",
            "multi-line stderr keeps only the first line as message"
        );
    }

    #[test]
    fn maps_missing_branch() {
        let err = map_stderr("fatal: invalid reference: nope");
        assert!(matches!(err.code, ErrCode::BranchNotFound));
    }

    #[test]
    fn falls_back_to_internal() {
        let err = map_stderr("something entirely unexpected");
        assert!(matches!(err.code, ErrCode::Internal));
        assert!(err.hint.is_none());
    }
}
