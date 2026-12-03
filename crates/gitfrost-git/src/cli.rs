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

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, OnceLock, RwLock};
use std::time::Duration;

use gitfrost_ipc::{ErrCode, GitCandidate, GitEnv, IpcError, IpcResult};

use crate::{GitVersion, MINIMUM_GIT};

/// Windows: do not pop a console window (a GUI spawning a child process flashes
/// a black box by default).
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Process-wide override for the git executable.
///
/// The configured path lives in a global slot instead of being threaded through
/// every call: every write path needs it, it changes at most once per session,
/// and a settings change has to take effect for code that is already running.
static CONFIGURED_GIT: OnceLock<RwLock<Option<PathBuf>>> = OnceLock::new();

fn configured_slot() -> &'static RwLock<Option<PathBuf>> {
    CONFIGURED_GIT.get_or_init(|| RwLock::new(None))
}

/// Applies the git path from the settings file: at startup and after a save.
pub fn set_configured_git(path: Option<PathBuf>) {
    if let Ok(mut slot) = configured_slot().write() {
        *slot = path.filter(|candidate| !candidate.as_os_str().is_empty());
    }
}

/// Reads back the configured path (None means "search PATH").
pub fn configured_git() -> Option<PathBuf> {
    configured_slot().read().ok().and_then(|slot| slot.clone())
}

/// Locates the git executable.
///
/// An explicit path wins, then the configured one, then PATH. When nothing is
/// found the literal `git` is returned so `spawn` reports NotFound itself, which
/// the caller maps to GitMissing.
pub fn resolve_git(explicit: Option<&Path>) -> PathBuf {
    if let Some(path) = explicit {
        if !path.as_os_str().is_empty() {
            return path.to_path_buf();
        }
    }
    if let Some(path) = configured_git() {
        return path;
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

/// git executables found on this machine, best first, for the settings page.
///
/// Every candidate is actually executed, so the UI shows a real version instead
/// of a path that may be a broken shim.
pub fn git_candidates() -> Vec<GitCandidate> {
    let mut paths: Vec<PathBuf> = Vec::new();
    if let Some(found) = find_in_path("git") {
        paths.push(found);
    }
    paths.extend(well_known_git_paths());
    if let Some(configured) = configured_git() {
        paths.push(configured);
    }

    let mut seen: Vec<String> = Vec::new();
    let mut out = Vec::new();
    for path in paths {
        let key = path.to_string_lossy().to_ascii_lowercase();
        if seen.contains(&key) {
            continue;
        }
        // Only executable files are worth reporting; a missing path is normal.
        if !path.is_file() {
            continue;
        }
        seen.push(key);
        let Ok(env) = detect_git(Some(&path)) else {
            continue;
        };
        out.push(GitCandidate {
            path: env.path,
            version: env.version,
            meets_minimum: env.meets_minimum,
        });
    }
    out
}

/// Traditional install locations, checked after PATH so a normal install wins.
fn well_known_git_paths() -> Vec<PathBuf> {
    let mut out = Vec::new();

    #[cfg(windows)]
    {
        for var in ["ProgramFiles", "ProgramFiles(x86)", "LocalAppData"] {
            if let Some(base) = std::env::var_os(var) {
                let base = PathBuf::from(base);
                out.push(base.join("Git").join("cmd").join("git.exe"));
                out.push(
                    base.join("Programs")
                        .join("Git")
                        .join("cmd")
                        .join("git.exe"),
                );
            }
        }
        if let Some(profile) = std::env::var_os("USERPROFILE") {
            out.push(
                PathBuf::from(profile)
                    .join("scoop")
                    .join("shims")
                    .join("git.exe"),
            );
        }
        if let Some(data) = std::env::var_os("ProgramData") {
            out.push(
                PathBuf::from(data)
                    .join("chocolatey")
                    .join("bin")
                    .join("git.exe"),
            );
        }
    }

    #[cfg(not(windows))]
    {
        out.push(PathBuf::from("/usr/bin/git"));
        out.push(PathBuf::from("/usr/local/bin/git"));
        out.push(PathBuf::from("/opt/homebrew/bin/git"));
    }

    out
}

/// Runs one git command inside `cwd` and returns stdout on success.
///
/// On failure the stderr is mapped into an `IpcError` carrying a `code` — the
/// frontend branches on that code only.
pub fn run_git(cwd: &Path, args: &[&str]) -> IpcResult<String> {
    exec(cwd, args, None)
}

/// Runs git with a payload on stdin.
///
/// Only `git apply` and `git commit` use this: hunk-level staging hands the patch
/// to git on stdin rather than writing a temporary file (no cleanup on crash, no
/// permission surprises in the temp directory), and a commit message goes the
/// same way so hooks see exactly what the user typed.
pub fn run_git_input(cwd: &Path, args: &[&str], stdin: &str) -> IpcResult<String> {
    exec(cwd, args, Some(stdin))
}

/// Result of a git run that is allowed to fail.
///
/// merge / rebase / cherry-pick report a conflict through the exit code, and a
/// conflict is not a failure: the operation is running and the user has work to
/// do. Those paths need stdout, stderr and the exit status separately instead of
/// the `IpcResult` collapsing them into one error.
pub struct GitRun {
    pub success: bool,
    pub stdout: String,
    pub stderr: String,
}

impl GitRun {
    /// Informational lines from both streams, progress filtered out.
    ///
    /// git writes merge summaries to stdout and conflict notes to stderr, so a
    /// report built from one stream only always looks half-empty.
    pub fn lines(&self) -> Vec<String> {
        self.stdout
            .lines()
            .chain(self.stderr.lines())
            .map(str::trim_end)
            .filter(|line| !line.trim().is_empty())
            .filter(|line| !line.contains('%'))
            .map(str::to_string)
            .collect()
    }
}

/// Runs git and hands back the exit status instead of mapping it to an error.
pub fn run_git_allow_failure(cwd: &Path, args: &[&str]) -> IpcResult<GitRun> {
    exec_tolerant(cwd, args, false)
}

/// Runs git with the message editor disabled.
///
/// `merge --continue` and `rebase --continue` open the commit message editor.
/// GitFrost has no editor to hand them: without this the child process waits on
/// a detached console forever and the command looks like a hang rather than a
/// stuck dialog. `true` is a shell builtin, and git runs the editor through a
/// shell, so this works on Windows too.
pub fn run_git_editorless(cwd: &Path, args: &[&str]) -> IpcResult<GitRun> {
    exec_tolerant(cwd, args, true)
}

fn exec_tolerant(cwd: &Path, args: &[&str], editorless: bool) -> IpcResult<GitRun> {
    let git = resolve_git(None);
    let mut cmd = base_command(&git);
    cmd.current_dir(cwd)
        .arg("-c")
        .arg("core.quotepath=false");

    if editorless {
        cmd.env("GIT_EDITOR", "true")
            .env("GIT_SEQUENCE_EDITOR", "true");
    }

    let output = cmd.args(args).output().map_err(|err| spawn_error(&git, err))?;
    Ok(GitRun {
        success: output.status.success(),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    })
}

/// Runs git with extra environment variables, keeping the exit status.
///
/// Interactive rebase replaces the `true` no-op editors above with commands of its
/// own: `GIT_SEQUENCE_EDITOR` is a command string git runs through a shell, so the
/// helper's path and the prepared plan files have to travel as environment
/// variables rather than as arguments to git itself.
pub fn run_git_env(cwd: &Path, args: &[&str], envs: &[(&str, &str)]) -> IpcResult<GitRun> {
    let git = resolve_git(None);
    let mut cmd = base_command(&git);
    cmd.current_dir(cwd)
        .arg("-c")
        .arg("core.quotepath=false");

    for (key, value) in envs {
        cmd.env(key, value);
    }

    let output = cmd.args(args).output().map_err(|err| spawn_error(&git, err))?;
    Ok(GitRun {
        success: output.status.success(),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    })
}

/// Maps a finished-but-failed run into an error.
///
/// For callers that ran git tolerantly (to tell a conflict from a genuine
/// failure) and then decided the failure really is one.
pub fn failure_of(run: &GitRun) -> IpcError {
    map_failure(&run.stderr, &run.stdout)
}

/// Combined output of a streamed git run.
pub struct StreamOutput {
    pub stdout: String,
    pub stderr: String,
}

/// Runs git and reports every stderr line while it happens.
///
/// Fetch / push progress arrives on stderr and is terminated by `\r` as often as
/// by `\n`, so the reader splits on both. `cancel` is polled between lines: when
/// it flips the child is killed, which is the only way to stop a transfer the
/// user no longer wants.
pub fn run_git_stream<F>(
    cwd: &Path,
    args: &[&str],
    cancel: Option<&AtomicBool>,
    mut on_line: F,
) -> IpcResult<StreamOutput>
where
    F: FnMut(&str),
{
    let git = resolve_git(None);
    let mut cmd = base_command(&git);
    cmd.current_dir(cwd)
        .arg("-c")
        .arg("core.quotepath=false")
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut child = cmd.spawn().map_err(|err| spawn_error(&git, err))?;

    let (tx, rx) = mpsc::channel::<(bool, String)>();
    let mut readers = Vec::new();
    if let Some(pipe) = child.stdout.take() {
        readers.push(spawn_line_reader(pipe, false, tx.clone()));
    }
    if let Some(pipe) = child.stderr.take() {
        readers.push(spawn_line_reader(pipe, true, tx.clone()));
    }
    // The reader threads own the senders; the local clone has to go or the loop
    // would never observe a disconnect.
    drop(tx);

    let mut stdout = String::new();
    let mut stderr = String::new();
    let mut cancelled = false;

    loop {
        match rx.recv_timeout(Duration::from_millis(120)) {
            Ok((is_err, line)) => {
                if is_err {
                    on_line(&line);
                    stderr.push_str(&line);
                    stderr.push('\n');
                } else {
                    stdout.push_str(&line);
                    stdout.push('\n');
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if cancel.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
                    cancelled = true;
                    let _ = child.kill();
                    break;
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }

    let status = child.wait().map_err(|err| {
        IpcError::new(ErrCode::Internal, format!("failed to wait for git: {err}"))
    })?;
    for reader in readers {
        let _ = reader.join();
    }

    if cancelled {
        return Err(
            IpcError::new(ErrCode::Cancelled, "the operation was cancelled")
                .with_hint("run it again when you are ready"),
        );
    }

    if !status.success() {
        return Err(map_failure(&stderr, &stdout));
    }

    Ok(StreamOutput { stdout, stderr })
}

/// Reads a pipe byte-wise and forwards complete lines, splitting on `\r` as well
/// so progress updates are reported while they happen.
fn spawn_line_reader<R: Read + Send + 'static>(
    mut pipe: R,
    is_err: bool,
    tx: mpsc::Sender<(bool, String)>,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let mut pending: Vec<u8> = Vec::new();
        let mut chunk = [0u8; 2048];
        loop {
            match pipe.read(&mut chunk) {
                Ok(0) => break,
                Ok(read) => {
                    for &byte in &chunk[..read] {
                        if byte == b'\n' || byte == b'\r' {
                            if pending.is_empty() {
                                continue;
                            }
                            let line = String::from_utf8_lossy(&pending).into_owned();
                            pending.clear();
                            if tx.send((is_err, line)).is_err() {
                                return;
                            }
                        } else {
                            pending.push(byte);
                        }
                    }
                }
                Err(_) => break,
            }
        }
        if !pending.is_empty() {
            let line = String::from_utf8_lossy(&pending).into_owned();
            let _ = tx.send((is_err, line));
        }
    })
}

fn exec(cwd: &Path, args: &[&str], stdin: Option<&str>) -> IpcResult<String> {
    let git = resolve_git(None);
    let mut cmd = base_command(&git);
    cmd.current_dir(cwd)
        .arg("-c")
        .arg("core.quotepath=false")
        .args(args);

    let Some(payload) = stdin else {
        let output = cmd.output().map_err(|err| spawn_error(&git, err))?;
        return collect(output);
    };

    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd.spawn().map_err(|err| spawn_error(&git, err))?;

    // Feed stdin from a worker thread: git may start writing output before it
    // has read everything, and once both pipe buffers fill up the two processes
    // deadlock against each other.
    let mut pipe = child.stdin.take().expect("stdin was piped");
    let payload = payload.to_string();
    let writer = std::thread::spawn(move || {
        use std::io::Write;
        // A broken pipe here means git already failed; the wait result wins.
        let _ = pipe.write_all(payload.as_bytes());
    });

    let output = child.wait_with_output().map_err(|err| {
        IpcError::new(ErrCode::Internal, format!("failed to wait for git: {err}"))
    })?;
    let _ = writer.join();

    collect(output)
}

fn spawn_error(git: &Path, err: std::io::Error) -> IpcError {
    if err.kind() == std::io::ErrorKind::NotFound {
        IpcError::new(
            ErrCode::GitMissing,
            format!("git executable not found ({})", git.display()),
        )
        .with_hint("install Git and restart GitFrost")
    } else {
        IpcError::new(ErrCode::Internal, format!("failed to run git: {err}"))
    }
}

fn collect(output: Output) -> IpcResult<String> {
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    if output.status.success() {
        return Ok(stdout);
    }

    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    Err(map_failure(&stderr, &stdout))
}

/// Maps a failed run into an error code, looking at both streams.
///
/// Not every git failure explains itself on stderr: `git commit` prints
/// "nothing to commit" on stdout and leaves stderr for warnings, so a stderr-only
/// mapping would turn an easy fix into an internal error. stderr wins when it
/// carries a recognizable code, because that is where the actionable text
/// normally lives.
fn map_failure(stderr: &str, stdout: &str) -> IpcError {
    let from_stderr = map_stderr(stderr);
    if !matches!(from_stderr.code, ErrCode::Internal) {
        return from_stderr;
    }

    let from_stdout = map_stderr(stdout);
    if !matches!(from_stdout.code, ErrCode::Internal) {
        return from_stdout;
    }

    // Neither stream matched a known pattern: report whichever one has text.
    if stderr.trim().is_empty() {
        from_stdout
    } else {
        from_stderr
    }
}

/// Whether a failure is a clone that never got off the ground.
///
/// These phrases are specific to `git clone` and `git fetch` reaching a remote; the
/// generic "does not exist" rule below would otherwise report an unreachable host
/// as a missing branch, which sends the user looking in the wrong place.
fn is_clone_failure(lower: &str) -> bool {
    lower.contains("could not resolve host")
        || lower.contains("could not read from remote repository")
        || lower.contains("does not appear to be a git repository")
        || lower.contains("repository not found")
        || lower.contains("unable to access")
        || lower.contains("empty repository was created")
        || (lower.contains("repository") && lower.contains("does not exist"))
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

    let (code, hint) = if is_clone_failure(&lower) {
        (
            ErrCode::CloneFailed,
            Some("check the URL, your network connection and your credentials"),
        )
    } else if lower.contains("no rebase in progress")
        || lower.contains("no cherry-pick or revert in progress")
        || lower.contains("no merge to abort")
        || lower.contains("there is no merge")
    {
        // Must come before the OperationInProgress rule: "no rebase in progress"
        // contains "rebase in progress" verbatim, so the order decides whether a
        // finished operation reads as still running.
        (
            ErrCode::NothingInProgress,
            Some("refresh: the operation may have finished or been aborted already"),
        )
    } else if lower.contains("you have not concluded your merge")
        || lower.contains("rebase in progress")
        || lower.contains("cherry-pick is already in progress")
        || lower.contains("a cherry-pick or revert is in progress")
        || lower.contains("revert is already in progress")
        || lower.contains("you are in the middle of")
    {
        (
            ErrCode::OperationInProgress,
            Some("finish or abort the operation in progress before starting another one"),
        )
    } else if lower.contains("cannot rebase")
        || lower.contains("cannot cherry-pick")
        || lower.contains("cannot revert")
        || lower.contains("you have unstaged changes")
        || lower.contains("your index contains uncommitted changes")
    {
        (
            ErrCode::DirtyWorktree,
            Some("commit or stash local changes before starting this operation"),
        )
    } else if lower.contains("now empty") {
        (
            ErrCode::NothingToCommit,
            Some("the conflict resolution left this commit empty; skip it instead of committing"),
        )
    } else if lower.contains("you need to resolve your current index first") {
        (
            ErrCode::Conflict,
            Some("resolve the conflicted files first"),
        )
    } else if lower.contains("patch does not apply")
        || lower.contains("while searching for")
        || lower.contains("does not exist in index")
        || lower.contains("unrecognized input")
    {
        (
            ErrCode::OutOfDate,
            Some("the file changed since it was loaded; refresh the changes list and retry"),
        )
    } else if lower.contains("did not match any file") {
        (
            ErrCode::NotFound,
            Some("the file is no longer changed; refresh the changes list"),
        )
    } else if lower.contains("aborting commit due to empty commit message")
        || lower.contains("empty commit message")
    {
        (
            ErrCode::EmptyMessage,
            Some("write a summary line before committing"),
        )
    } else if lower.contains("no changes added to commit")
        || lower.contains("nothing added to commit")
        || lower.contains("nothing to commit")
    {
        (
            ErrCode::NothingToCommit,
            Some("stage the changes you want to record first"),
        )
    } else if lower.contains("please tell me who you are")
        || lower.contains("unable to auto-detect email address")
        || lower.contains("empty ident name")
    {
        (
            ErrCode::IdentityMissing,
            Some("set user.name and user.email in git config, then retry"),
        )
    } else if lower.contains("hook")
        && (lower.contains("failed")
            || lower.contains("declined")
            || lower.contains("refused")
            || lower.contains("no-verify"))
        // A protected branch is reported as "hook declined" by GitHub but is a
        // permission problem, not a local hook; it must fall through to Rejected.
        && !lower.contains("protected branch")
    {
        (
            ErrCode::HookRejected,
            Some(
                "a repository hook rejected this operation; fix the reported problem, or use a terminal if you really must bypass it",
            ),
        )
    } else if lower.contains("authentication failed")
        || lower.contains("could not read username")
        || lower.contains("could not read password")
        || lower.contains("permission denied (publickey)")
        || lower.contains("terminal prompts disabled")
    {
        (
            ErrCode::AuthFailed,
            Some(
                "GitFrost cannot prompt for credentials: configure a credential helper or an SSH key",
            ),
        )
    } else if lower.contains("non-fast-forward")
        || lower.contains("fetch first")
        || lower.contains("failed to push some refs")
        || lower.contains("protected branch")
    {
        (
            ErrCode::Rejected,
            Some(
                "the remote has commits you do not have locally; pull first, or force push with lease if you mean to overwrite them",
            ),
        )
    } else if lower.contains("not possible to fast-forward") {
        (
            ErrCode::Diverged,
            Some("the branch has diverged from upstream, so a fast-forward pull is not possible"),
        )
    } else if lower.contains("not a git repository") {
        (
            ErrCode::NotARepo,
            Some("pick the directory that contains .git"),
        )
    } else if lower.contains("already exists") {
        (ErrCode::AlreadyExists, Some("try a different name"))
    } else if lower.contains("not found") {
        (
            ErrCode::NotFound,
            Some("check the name and refresh the list; it may have changed"),
        )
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
    } else if lower.contains("conflict (")
        || lower.contains("fix conflicts")
        || lower.contains("merge conflict")
    {
        (
            ErrCode::Conflict,
            Some("resolve the conflicted files, then continue or abort the operation"),
        )
    } else if lower.contains("would be overwritten by merge")
        || lower.contains("would be overwritten")
        || lower.contains("commit your changes or stash")
        || lower.contains("please move or remove them")
    {
        (
            ErrCode::DirtyWorktree,
            Some("commit or stash local changes before switching branches"),
        )
    } else if lower.contains("no tracking information") || lower.contains("no upstream branch") {
        (
            ErrCode::NotFound,
            Some("this branch has no upstream yet; push it once to create the upstream"),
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
        || lower.contains("not a valid tag name")
        || lower.contains("is not a valid tag name")
    {
        (
            ErrCode::InvalidName,
            Some("names cannot contain spaces, `..`, `~`, `^`, `:`, `?`, `*`, `[`, `\\`, and cannot start with `-`"),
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

    #[test]
    fn maps_stale_patch_to_out_of_date() {
        let err = map_stderr("error: patch does not apply");
        assert!(matches!(err.code, ErrCode::OutOfDate));
        assert!(err.hint.is_some());
    }

    #[test]
    fn maps_index_mismatch_to_out_of_date() {
        // `git apply --cached --reverse` says this when the index moved on.
        let err = map_stderr("error: src/a.rs: does not exist in index");
        assert!(
            matches!(err.code, ErrCode::OutOfDate),
            "must not be mistaken for a missing branch"
        );
    }

    #[test]
    fn maps_unknown_pathspec_to_not_found() {
        let err = map_stderr("error: pathspec 'gone.txt' did not match any file(s) known to git");
        assert!(matches!(err.code, ErrCode::NotFound));
    }

    #[test]
    fn maps_nothing_staged() {
        let err = map_stderr(
            "On branch main\nnothing to commit, working tree clean",
        );
        assert!(matches!(err.code, ErrCode::NothingToCommit));
        assert!(err.hint.is_some());
    }

    #[test]
    fn maps_empty_message() {
        let err = map_stderr("Aborting commit due to empty commit message.");
        assert!(matches!(err.code, ErrCode::EmptyMessage));
    }

    #[test]
    fn maps_missing_identity() {
        let err = map_stderr(
            "Author identity unknown\n\n*** Please tell me who you are.\n\nRun\n\n  git config --global user.email \"you@example.com\"\n",
        );
        assert!(matches!(err.code, ErrCode::IdentityMissing));
    }

    #[test]
    fn maps_rejected_hook() {
        let err = map_stderr("husky - pre-commit hook failed (add --no-verify to bypass)");
        assert!(matches!(err.code, ErrCode::HookRejected));
    }

    #[test]
    fn maps_protected_branch_to_rejected_not_hook() {
        // GitHub words this as "hook declined"; it is a permission problem.
        let err = map_stderr(
            "remote: error: GH006: Protected branch update failed for refs/heads/main.\n! [remote rejected] main -> main (protected branch hook declined)",
        );
        assert!(
            matches!(err.code, ErrCode::Rejected),
            "protected branch must not be classified as a local hook"
        );
    }

    #[test]
    fn maps_push_rejection() {
        let err = map_stderr(
            " ! [rejected]        main -> main (non-fast-forward)\nerror: failed to push some refs to 'git@github.com:myzjy/GitFrost.git'",
        );
        assert!(matches!(err.code, ErrCode::Rejected));
    }

    #[test]
    fn maps_auth_failure() {
        let err = map_stderr("fatal: Authentication failed for 'https://github.com/myzjy/x.git/'");
        assert!(matches!(err.code, ErrCode::AuthFailed));
    }

    #[test]
    fn maps_diverged_pull() {
        let err = map_stderr("fatal: Not possible to fast-forward, aborting.");
        assert!(matches!(err.code, ErrCode::Diverged));
    }

    #[test]
    fn maps_missing_upstream() {
        let err = map_stderr(
            "There is no tracking information for the current branch.\nPlease specify which branch you want to merge with.",
        );
        assert!(matches!(err.code, ErrCode::NotFound));
        assert!(err.hint.is_some());
    }

    #[test]
    fn reads_failure_text_from_stdout_when_stderr_is_empty() {
        // `git commit` with an empty index writes this to stdout and exits 1.
        let err = map_failure("", "On branch main\nnothing to commit, working tree clean\n");
        assert!(matches!(err.code, ErrCode::NothingToCommit));
        assert_eq!(err.message, "On branch main", "first line is the summary");
    }

    #[test]
    fn prefers_a_recognizable_stderr_over_stdout() {
        let err = map_failure(
            "fatal: Authentication failed for 'https://example.com/x.git/'",
            "some unrelated progress text",
        );
        assert!(matches!(err.code, ErrCode::AuthFailed));
    }

    #[test]
    fn maps_an_unreachable_remote_to_clone_failed() {
        let err = map_stderr("fatal: unable to access 'https://example.com/x.git/': Could not resolve host: example.com");
        assert!(matches!(err.code, ErrCode::CloneFailed));
        assert!(err.hint.is_some());

        let err = map_stderr("fatal: repository 'D:/nope/repo.git' does not exist");
        assert!(
            matches!(err.code, ErrCode::CloneFailed),
            "a missing clone source must not be reported as a missing branch"
        );
    }

    #[test]
    fn maps_stash_conflicts_to_conflict() {
        let err = map_stderr(
            "error: Your local changes to the following files would be overwritten by merge:\n\ta.txt\nCONFLICT (content): Merge conflict in a.txt",
        );
        assert!(matches!(err.code, ErrCode::Conflict));
    }

    #[test]
    fn maps_a_missing_tag_to_not_found() {
        let err = map_stderr("error: tag 'v9.9.9' not found.");
        assert!(matches!(err.code, ErrCode::NotFound));
    }

    #[test]
    fn maps_an_invalid_tag_name() {
        let err = map_stderr("fatal: 'bad name' is not a valid tag name.");
        assert!(matches!(err.code, ErrCode::InvalidName));
    }
}
