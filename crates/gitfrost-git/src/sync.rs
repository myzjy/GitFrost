//! Fetch / pull / push: the write paths that talk to a remote.
//!
//! All three stream progress out of stderr and all three can run long enough that
//! cancelling has to actually kill the child process — a window that blocks for
//! minutes on a dead network is indistinguishable from a crash.
//!
//! Pull is fast-forward only in P0. Merging and rebasing rewrite history in ways
//! this UI cannot yet explain, so a diverged branch fails with `Diverged` and says
//! what happened instead of silently creating a merge commit.

use std::path::Path;
use std::sync::atomic::AtomicBool;

use gitfrost_ipc::{IpcResult, SyncKind, SyncReport};

use crate::cli::{ensure_write_ready, run_git_stream, StreamOutput};
use crate::{discover, read_head, read_tracking};

/// How many informational lines a report keeps.
const MAX_LINES: usize = 8;

/// Downloads new objects and prunes deleted remote branches.
///
/// `remote = None` fetches every configured remote (`--all`).
pub fn fetch<F>(
    path: &Path,
    remote: Option<&str>,
    cancel: Option<&AtomicBool>,
    on_line: F,
) -> IpcResult<SyncReport>
where
    F: FnMut(&str),
{
    ensure_write_ready()?;

    let mut args = vec!["fetch", "--prune", "--progress"];
    match remote {
        Some(name) => args.push(name),
        None => args.push("--all"),
    }

    let output = run_git_stream(path, &args, cancel, on_line)?;
    report(
        path,
        SyncKind::Fetch,
        remote.unwrap_or("--all"),
        &output,
    )
}

/// Fast-forward pull.
///
/// `remote` / `branch` are optional: without them git uses the branch's
/// configured upstream, which is what the UI does in the common case.
pub fn pull<F>(
    path: &Path,
    remote: Option<&str>,
    branch: Option<&str>,
    cancel: Option<&AtomicBool>,
    on_line: F,
) -> IpcResult<SyncReport>
where
    F: FnMut(&str),
{
    ensure_write_ready()?;

    let mut args = vec!["pull", "--ff-only", "--progress"];
    // A branch name is only meaningful together with its remote; on its own git
    // would reject the command line.
    if let Some(name) = remote {
        args.push(name);
        if let Some(branch) = branch {
            args.push(branch);
        }
    }

    let output = run_git_stream(path, &args, cancel, on_line)?;
    report(path, SyncKind::Pull, remote.unwrap_or("upstream"), &output)
}

/// Pushes `branch` to `remote`.
///
/// `set_upstream` wires the tracking relationship for a branch that was never
/// pushed; `force_with_lease` overwrites the remote only when it still points
/// where we last saw it, which is the only safe form of force.
pub fn push<F>(
    path: &Path,
    remote: &str,
    branch: &str,
    set_upstream: bool,
    force_with_lease: bool,
    cancel: Option<&AtomicBool>,
    on_line: F,
) -> IpcResult<SyncReport>
where
    F: FnMut(&str),
{
    ensure_write_ready()?;

    let mut args = vec!["push", "--progress"];
    if set_upstream {
        args.push("--set-upstream");
    }
    if force_with_lease {
        args.push("--force-with-lease");
    }
    args.push(remote);
    args.push(branch);

    let output = run_git_stream(path, &args, cancel, on_line)?;
    report(path, SyncKind::Push, remote, &output)
}

/// Builds the report: refreshes ahead / behind through libgit2 and keeps only the
/// lines a human wants to read.
fn report(
    path: &Path,
    kind: SyncKind,
    remote: &str,
    output: &StreamOutput,
) -> IpcResult<SyncReport> {
    let repo = discover(path)?;
    let (branch, _, _, _) = read_head(&repo);
    let (upstream, ahead, behind) = read_tracking(&repo, branch.as_deref());

    let mut lines: Vec<String> = Vec::new();
    let mut previous: Option<&str> = None;

    // stderr first (fetch / push report ref updates there), then stdout (pull
    // prints its merge summary there).
    for raw in output
        .stderr
        .lines()
        .chain(output.stdout.lines())
        .map(str::trim)
    {
        if !keep_line(raw) {
            continue;
        }
        // Progress repeats the same line with a changing percentage; after the
        // filter above, identical neighbours are pure noise.
        if previous == Some(raw) {
            continue;
        }
        previous = Some(raw);
        lines.push(raw.to_string());
    }

    if lines.len() > MAX_LINES {
        lines.drain(..lines.len() - MAX_LINES);
    }

    Ok(SyncReport {
        kind,
        remote: remote.to_string(),
        branch,
        upstream,
        ahead,
        behind,
        lines,
    })
}

/// Whether a finished run's line is worth showing.
///
/// Shared with the clone module: both stream git's progress and both should end up
/// with the same "what is left worth reading" rule.
pub(crate) fn keep_line(line: &str) -> bool {
    if line.is_empty() {
        return false;
    }
    // Progress updates carry a percentage ("Receiving objects: 45% (12/26)").
    if line.contains('%') {
        return false;
    }
    // Trailer of every clone-ish operation, meaningless to the user.
    if line.starts_with("Total ") {
        return false;
    }
    true
}

#[cfg(test)]
mod tests {
    use std::fs;

    use gitfrost_ipc::ErrCode;

    use super::*;
    use crate::testutil::repo_with_commit;

    #[test]
    fn drops_progress_lines() {
        assert!(!keep_line("Receiving objects:  45% (12/26)"));
        assert!(!keep_line("Total 26 (delta 12), reused 20 (delta 8)"));
        assert!(!keep_line(""));
    }

    #[test]
    fn keeps_informational_lines() {
        assert!(keep_line("From github.com:myzjy/GitFrost"));
        assert!(keep_line("   abc1234..def5678  main -> origin/main"));
        assert!(keep_line("Everything up-to-date"));
        assert!(keep_line("To github.com:myzjy/GitFrost.git"));
    }

    /// Exercises the whole streaming path: spawn, drain both pipes, disconnect,
    /// and a report with zero ahead / behind.
    #[test]
    fn fetch_without_remotes_is_a_quiet_no_op() {
        let dir = repo_with_commit("sync-fetch-none");
        let mut lines = 0;

        let report = fetch(&dir, None, None, |_| lines += 1)
            .expect("git fetch --all with no remote configured exits successfully");

        assert_eq!(report.kind, SyncKind::Fetch);
        assert_eq!(report.remote, "--all");
        assert_eq!(report.ahead, 0);
        assert_eq!(report.behind, 0);
        assert_eq!(lines, 0, "a no-op fetch prints nothing");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn pull_without_upstream_reports_a_missing_upstream() {
        let dir = repo_with_commit("sync-pull-no-upstream");

        let err = pull(&dir, None, None, None, |_| {})
            .expect_err("a branch without upstream cannot be pulled");
        assert!(
            matches!(err.code, ErrCode::NotFound),
            "missing upstream must be actionable, not an internal error"
        );
        assert!(err.hint.is_some());

        let _ = fs::remove_dir_all(&dir);
    }
}
