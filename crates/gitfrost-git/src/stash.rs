//! Stashes: writes go through the CLI, reads go through `git stash list --format`.
//!
//! A stash is not a ref in the usual sense — it is the reflog of `refs/stash`, and
//! its identity is a position (`stash@{0}`), not a name. Positions shift whenever an
//! entry is added or dropped, which is why every operation here re-reads the list
//! afterwards instead of trying to patch it in place.

use std::path::Path;

use gitfrost_ipc::{ErrCode, IpcError, IpcResult, StashEntry, StashList, StashPushOutcome};

use crate::branch::repo_root;
use crate::cli::{ensure_write_ready, run_git};

/// Field separator for `--format`: ASCII unit separator.
///
/// A stash message comes from the user and can contain tabs, quotes or a `|`; the
/// unit separator is the one character git will never print inside a reflog
/// subject, so splitting on it cannot go wrong.
const SEP: char = '\u{1f}';

/// Lists stash entries, newest first.
pub fn stash_list(path: &Path) -> IpcResult<StashList> {
    let root = repo_root(path)?;
    Ok(StashList {
        entries: read_entries(&root)?,
    })
}

/// Runs `git stash list` and parses the result.
///
/// Centralised because four call sites need the exact same format string: if the
/// format and the parser ever disagree, every stash entry silently disappears.
fn read_entries(root: &Path) -> IpcResult<Vec<StashEntry>> {
    let format = format_arg();
    let stdout = run_git(root, &["stash", "list", format.as_str()])?;
    Ok(parse_list(&stdout))
}

/// Saves the working tree into a new stash entry.
///
/// `include_untracked` is the usual choice for a "put everything aside" button:
/// without it a newly created file stays behind and the tree is still dirty.
pub fn stash_push(
    path: &Path,
    message: Option<&str>,
    include_untracked: bool,
) -> IpcResult<StashPushOutcome> {
    ensure_write_ready()?;
    let root = repo_root(path)?;

    let trimmed = message.map(str::trim).filter(|text| !text.is_empty());
    if let Some(text) = trimmed {
        if text.starts_with('-') {
            return Err(IpcError::new(
                ErrCode::InvalidName,
                format!("a stash message cannot begin with -: {text}"),
            ));
        }
    }

    let mut args = vec!["stash", "push"];
    if include_untracked {
        args.push("--include-untracked");
    }
    if let Some(text) = trimmed {
        args.push("-m");
        args.push(text);
    }

    let stdout = run_git(&root, &args)?;
    // An unchanged tree is not a failure: git prints this line, exits 0, and the
    // stash list stays as it was.
    let saved = !stdout.contains("No local changes to save");

    Ok(StashPushOutcome {
        saved,
        entries: read_entries(&root)?,
    })
}

/// Applies `stash@{index}`; `drop = true` is `git stash pop`.
///
/// A conflicting apply fails but keeps the entry — that is git's behaviour and it
/// is the right one: the user still has the only copy of those changes. The error
/// is mapped to `Conflict` so the UI can say so instead of pointing at the tree.
pub fn stash_apply(path: &Path, index: usize, drop: bool) -> IpcResult<StashList> {
    ensure_write_ready()?;
    let root = repo_root(path)?;
    ensure_index_exists(&root, index)?;

    let reference = format!("stash@{{{index}}}");
    let verb = if drop { "pop" } else { "apply" };
    run_git(&root, &["stash", verb, &reference])?;

    stash_list(path)
}

/// Drops `stash@{index}` without touching the working tree.
pub fn stash_drop(path: &Path, index: usize) -> IpcResult<StashList> {
    ensure_write_ready()?;
    let root = repo_root(path)?;
    ensure_index_exists(&root, index)?;

    let reference = format!("stash@{{{index}}}");
    run_git(&root, &["stash", "drop", &reference])?;

    stash_list(path)
}

fn format_arg() -> String {
    format!("--format=%gd{SEP}%gs{SEP}%H{SEP}%ct")
}

/// Fails with a precise code when the requested slot does not exist.
///
/// Repeatedly popping an already-empty stash is a normal user action (a stale
/// window, a double click); mapping it to `Internal` would make it look like a bug.
fn ensure_index_exists(root: &Path, index: usize) -> IpcResult<()> {
    let entries = read_entries(root)?;
    if entries.iter().any(|entry| entry.index == index) {
        return Ok(());
    }

    Err(IpcError::new(
        ErrCode::StashEmpty,
        format!("stash@{{{index}}} does not exist"),
    )
    .with_hint("refresh the stash list: entries shift when one is added or dropped"))
}

/// Parses `<ref><SEP><subject><SEP><oid><SEP><time>` lines.
fn parse_list(stdout: &str) -> Vec<StashEntry> {
    let mut entries = Vec::new();

    for line in stdout.lines() {
        let mut fields = line.split(SEP);
        let (Some(reference), Some(message), Some(oid)) =
            (fields.next(), fields.next(), fields.next())
        else {
            continue;
        };

        let Some(index) = reference
            .split("@{")
            .nth(1)
            .and_then(|tail| tail.trim_end_matches('}').parse::<usize>().ok())
        else {
            continue;
        };

        let oid = oid.trim();
        if oid.is_empty() {
            continue;
        }

        entries.push(StashEntry {
            index,
            message: message.trim().to_string(),
            short_oid: oid[..7.min(oid.len())].to_string(),
            oid: oid.to_string(),
            time: fields.next().and_then(|value| value.trim().parse().ok()),
        });
    }

    entries
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::testutil::repo_with_commit;

    #[test]
    fn parses_a_stash_line() {
        let line = format!("stash@{{0}}{SEP}WIP on main: 1a2b3c4 work{SEP}abcdef1234567890{SEP}1700000000");
        let entries = parse_list(&line);

        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].index, 0);
        assert_eq!(entries[0].message, "WIP on main: 1a2b3c4 work");
        assert_eq!(entries[0].short_oid, "abcdef1");
        assert_eq!(entries[0].time, Some(1_700_000_000));
    }

    #[test]
    fn ignores_malformed_lines() {
        assert!(parse_list("").is_empty());
        assert!(parse_list("not a stash line").is_empty());
    }

    #[test]
    fn saves_and_restores_the_working_tree() {
        let dir = repo_with_commit("stash-roundtrip");
        fs::write(dir.join("a.txt"), "changed\n").unwrap();

        let outcome = stash_push(&dir, Some("half done"), true).expect("stash push failed");
        assert!(outcome.saved);
        assert_eq!(outcome.entries.len(), 1);
        assert!(
            outcome.entries[0].message.contains("half done"),
            "the custom message should be part of the reflog subject"
        );
        assert_eq!(
            fs::read_to_string(dir.join("a.txt")).unwrap(),
            "hello\n",
            "the working tree must be clean after the stash"
        );

        let after = stash_apply(&dir, 0, true).expect("stash pop failed");
        assert!(after.entries.is_empty(), "pop removes the entry");
        assert_eq!(fs::read_to_string(dir.join("a.txt")).unwrap(), "changed\n");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn reports_an_unchanged_tree_without_erroring() {
        let dir = repo_with_commit("stash-clean");

        let outcome = stash_push(&dir, None, true).expect("an unchanged tree is not an error");
        assert!(!outcome.saved);
        assert!(outcome.entries.is_empty());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn includes_untracked_files_when_asked() {
        let dir = repo_with_commit("stash-untracked");
        fs::write(dir.join("new.txt"), "new\n").unwrap();

        let outcome = stash_push(&dir, None, true).expect("stash push failed");
        assert!(outcome.saved);
        assert!(
            !dir.join("new.txt").exists(),
            "an untracked file is taken aside too"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn dropping_a_missing_entry_reports_stash_empty() {
        let dir = repo_with_commit("stash-missing");

        let err = stash_drop(&dir, 0).expect_err("there is nothing to drop");
        assert!(matches!(err.code, ErrCode::StashEmpty));
        assert!(err.hint.is_some());

        let _ = fs::remove_dir_all(&dir);
    }
}
