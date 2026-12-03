//! Interactive rebase: read the plan, let the user arrange it, replay it.
//!
//! Shape of the feature:
//! - [`rebase_plan`] is a read. It lists the commits `git rebase -i <target>` would
//!   replay, oldest first, together with their full messages — the reword editor
//!   needs the message the dialog shows, not just the subject.
//! - [`rebase_interactive`] is a write, and the only write path in the engine that
//!   hands git a *list* instead of a command line. `rebase -i` reads that list from
//!   its todo file, which it opens in `GIT_SEQUENCE_EDITOR`; the helper in
//!   `editor` overwrites it with ours before git reads it back.
//!
//! Two invariants keep a stale dialog from destroying work:
//! - the range is recomputed at execution time, and the run is refused unless the
//!   steps cover exactly that range — a commit created in another window would
//!   otherwise be silently dropped from the todo;
//! - `drop` is explicit. A row the dialog removed is sent as `drop`, while a
//!   commit that never appears at all means the plan is stale, not that the user
//!   meant to delete something they never saw.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use git2::{Commit, Oid, Repository, Sort};
use gitfrost_ipc::{
    ErrCode, IpcError, IpcResult, OperationOutcome, RebaseAction, RebaseCommit, RebasePlan,
    RebaseStep,
};

use crate::cli;
use crate::editor;
use crate::merge;

/// The todo list plus the messages to feed the reword editor.
#[derive(Debug)]
struct Todo {
    text: String,
    rewords: Vec<(String, String)>,
}

/// Lists what an interactive rebase onto `upstream` would replay.
pub fn rebase_plan(path: &Path, upstream: &str) -> IpcResult<RebasePlan> {
    let repo = crate::discover(path)?;
    if repo.is_bare() {
        return Err(IpcError::new(
            ErrCode::NotARepo,
            "a bare repository has no working tree",
        )
        .with_hint("open a repository with a checked-out working tree"));
    }

    let upstream = merge::sanitize_revision(upstream)?;
    let target = resolve_target(&repo, &upstream)?;
    let head = head_commit(&repo)?;

    let commits = read_range(&repo, head.id(), target.id())?;
    if commits.is_empty() {
        return Err(nothing_to_rebase(&upstream));
    }

    Ok(RebasePlan {
        upstream,
        upstream_short: crate::short_oid(target.id()),
        branch: crate::read_head(&repo).0,
        commits,
    })
}

/// Replays the current branch onto `upstream` following `steps`.
pub fn rebase_interactive(
    path: &Path,
    upstream: &str,
    steps: &[RebaseStep],
) -> IpcResult<OperationOutcome> {
    cli::ensure_write_ready()?;
    let root = merge::prepare(path)?;
    let upstream = merge::sanitize_revision(upstream)?;

    let todo = {
        let repo = crate::discover(&root)?;
        let target = resolve_target(&repo, &upstream)?;
        let head = head_commit(&repo)?;

        // Recomputed rather than trusted: the plan the dialog showed is only a
        // snapshot, and a rebase against a stale todo is a rebase that loses
        // commits nobody meant to drop.
        let planned = read_range(&repo, head.id(), target.id())?;
        if planned.is_empty() {
            return Err(nothing_to_rebase(&upstream));
        }

        build_todo(steps, &planned)?
    };

    let dir = temp_plan_dir()?;
    let todo_path = dir.join("todo");
    let rewrite_path = dir.join("messages");
    fs::write(&todo_path, todo.text.as_bytes()).map_err(io_error)?;
    fs::write(&rewrite_path, editor::encode_pairs(&todo.rewords)).map_err(io_error)?;

    let helper = helper_exe()?;
    let seq_editor = editor_command(&helper, editor::SEQ_MODE);
    let msg_editor = editor_command(&helper, editor::MSG_MODE);
    // The editor commands go through git's shell, so their paths are quoted. The
    // plan paths are read by the helper process itself and must stay raw: quoting
    // them would turn the quotes into part of the file name.
    let todo_value = todo_path.to_string_lossy().into_owned();
    let rewrite_value = rewrite_path.to_string_lossy().into_owned();

    let env: Vec<(&str, &str)> = vec![
        ("GIT_SEQUENCE_EDITOR", &seq_editor),
        ("GIT_EDITOR", &msg_editor),
        (editor::SEQ_PLAN_ENV, &todo_value),
        (editor::EDIT_PLAN_ENV, &rewrite_value),
    ];

    // `--no-autosquash` keeps a `rebase.autosquash = true` config from reordering
    // the todo behind the user's back.
    let args = ["rebase", "-i", "--no-autosquash", upstream.as_str()];
    let outcome = cli::run_git_env(&root, &args, &env);
    // The helper has already read both files by the time git exits.
    let _ = fs::remove_dir_all(&dir);

    merge::finish(&root, outcome?)
}

/// Reads `target..head`, oldest first, with the metadata the dialog needs.
fn read_range(repo: &Repository, head: Oid, target: Oid) -> IpcResult<Vec<RebaseCommit>> {
    let mut walk = repo.revwalk().map_err(internal)?;
    walk.push(head).map_err(internal)?;
    walk.hide(target).map_err(internal)?;
    // `git rebase -i` builds its todo with `rev-list --reverse --topo-order`, and
    // squash only means something in that order.
    walk.set_sorting(Sort::TOPOLOGICAL | Sort::REVERSE)
        .map_err(internal)?;

    let mut out = Vec::new();
    for item in walk {
        let oid = item.map_err(internal)?;
        let commit = repo.find_commit(oid).map_err(internal)?;
        let author = commit.author();

        out.push(RebaseCommit {
            oid: oid.to_string(),
            short_oid: crate::short_oid(oid),
            summary: commit.summary().ok().flatten().unwrap_or_default().to_string(),
            message: commit.message().unwrap_or_default().trim_end().to_string(),
            author: author.name().unwrap_or_default().to_string(),
            time: author.when().seconds(),
        });
    }

    Ok(out)
}

/// Turns the dialog's rows into a todo list git will accept.
fn build_todo(steps: &[RebaseStep], planned: &[RebaseCommit]) -> IpcResult<Todo> {
    if steps.is_empty() {
        return Err(IpcError::new(
            ErrCode::InvalidName,
            "no rebase steps were sent",
        )
        .with_hint("the dialog must send the full list of commits, including the ones to keep"));
    }

    let mut text = String::new();
    let mut rewords: Vec<(String, String)> = Vec::new();
    let mut seen: Vec<&str> = Vec::with_capacity(steps.len());
    let mut kept = 0usize;
    // A squash needs a commit above it in the todo; the first line never has one.
    let mut has_base = false;

    for step in steps {
        let commit = planned
            .iter()
            .find(|commit| commit.oid == step.oid)
            .ok_or_else(|| {
                IpcError::new(
                    ErrCode::OutOfDate,
                    format!("{} is not part of this rebase", step.oid),
                )
                .with_hint("close the dialog and reopen it: the branch moved")
            })?;

        if seen.contains(&commit.oid.as_str()) {
            return Err(IpcError::new(
                ErrCode::InvalidName,
                format!("{} appears twice in the rebase plan", commit.short_oid),
            )
            .with_hint("each commit can only be replayed once"));
        }
        seen.push(commit.oid.as_str());

        match step.action {
            // Deleting the row is how the dialog spells "drop".
            RebaseAction::Drop => {}
            RebaseAction::Pick => {
                push_line(&mut text, "pick", commit);
                has_base = true;
                kept += 1;
            }
            RebaseAction::Reword => {
                // A reword without a new message is a pick: git would open the
                // editor on the unchanged text and change nothing.
                let replacement = step.message.as_deref().map(str::trim).unwrap_or("");
                if replacement.is_empty() || replacement == commit.message.trim() {
                    push_line(&mut text, "pick", commit);
                } else {
                    push_line(&mut text, "reword", commit);
                    rewords.push((commit.message.clone(), replacement.to_string()));
                }
                has_base = true;
                kept += 1;
            }
            RebaseAction::Squash | RebaseAction::Fixup => {
                if !has_base {
                    return Err(IpcError::new(
                        ErrCode::InvalidName,
                        format!("{} cannot be squashed into nothing", commit.short_oid),
                    )
                    .with_hint("the first commit in the list has to be kept as a pick"));
                }
                let command = if step.action == RebaseAction::Squash {
                    "squash"
                } else {
                    // fixup is the quiet version: it drops the folded message.
                    "fixup"
                };
                push_line(&mut text, command, commit);
            }
        }
    }

    if kept == 0 {
        return Err(IpcError::new(
            ErrCode::InvalidName,
            "every commit in the plan is being dropped",
        )
        .with_hint("keep at least one commit, or reset the branch instead of rebasing"));
    }

    // Coverage check last: the steps must account for the whole range. Anything
    // else means the branch gained a commit after the dialog was built, and
    // replaying without it would delete work nobody chose to delete.
    for commit in planned {
        if !seen.contains(&commit.oid.as_str()) {
            return Err(IpcError::new(
                ErrCode::OutOfDate,
                format!("{} is missing from the rebase plan", commit.short_oid),
            )
            .with_hint("close the dialog and reopen it: the branch gained a commit"));
        }
    }

    Ok(Todo { text, rewords })
}

fn push_line(text: &mut String, command: &str, commit: &RebaseCommit) {
    text.push_str(command);
    text.push(' ');
    text.push_str(&commit.oid);
    text.push(' ');
    // The subject is informational for git, but it is what the user sees in a
    // stopped rebase, so it is worth carrying.
    text.push_str(&commit.summary.replace('\n', " "));
    text.push('\n');
}

fn resolve_target<'repo>(repo: &'repo Repository, upstream: &str) -> IpcResult<Commit<'repo>> {
    let object = repo.revparse_single(upstream).map_err(|_| {
        IpcError::new(ErrCode::NotFound, format!("unknown revision: {upstream}"))
            .with_hint("pick a commit that exists in this repository")
    })?;

    object.peel_to_commit().map_err(|_| {
        IpcError::new(
            ErrCode::NotFound,
            format!("{upstream} does not point at a commit"),
        )
        .with_hint("pick a commit, not a tree or a blob")
    })
}

fn head_commit(repo: &Repository) -> IpcResult<Commit<'_>> {
    let head = repo.head().map_err(|_| {
        IpcError::new(ErrCode::EmptyRepo, "the repository has no commits yet")
            .with_hint("record a commit first")
    })?;

    head.peel_to_commit().map_err(internal)
}

fn nothing_to_rebase(upstream: &str) -> IpcError {
    IpcError::new(
        ErrCode::NothingToRebase,
        format!("no commits between HEAD and {upstream}"),
    )
    .with_hint("pick a commit that is not already part of this branch's history")
}

fn temp_plan_dir() -> IpcResult<PathBuf> {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos())
        .unwrap_or_default();
    let dir = std::env::temp_dir().join(format!(
        "gitfrost-rebase-{}-{nanos}",
        std::process::id()
    ));

    fs::create_dir_all(&dir).map_err(io_error)?;
    Ok(dir)
}

/// The executable git will re-enter for the todo and the messages.
///
/// The app binary handles both modes in-process; the tests have no app binary and
/// point this at the helper target instead.
fn helper_exe() -> IpcResult<PathBuf> {
    if let Some(path) = std::env::var_os(editor::HELPER_ENV) {
        return Ok(PathBuf::from(path));
    }

    std::env::current_exe().map_err(|err| {
        IpcError::new(
            ErrCode::Internal,
            format!("cannot locate the GitFrost executable: {err}"),
        )
        .with_hint("start GitFrost from its own directory")
    })
}

/// Builds the editor command git will run: a quoted absolute path plus the mode.
///
/// git runs editors through a shell, so the path is quoted. Forward slashes avoid
/// the shell's backslash handling entirely, and Windows accepts them.
fn editor_command(exe: &Path, mode: &str) -> String {
    format!("{} {mode}", shell_safe(exe))
}

fn shell_safe(path: &Path) -> String {
    let text = path.to_string_lossy().replace('\\', "/");
    format!("\"{text}\"")
}

fn io_error(err: std::io::Error) -> IpcError {
    IpcError::new(
        ErrCode::Internal,
        format!("failed to prepare the rebase plan: {err}"),
    )
}

fn internal(err: git2::Error) -> IpcError {
    IpcError::new(ErrCode::Internal, err.message().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn commit(oid: &str, message: &str) -> RebaseCommit {
        RebaseCommit {
            oid: oid.to_string(),
            short_oid: oid[..7].to_string(),
            summary: message.to_string(),
            message: message.to_string(),
            author: "gitfrost".to_string(),
            time: 0,
        }
    }

    fn step(oid: &str, action: RebaseAction) -> RebaseStep {
        RebaseStep {
            oid: oid.to_string(),
            action,
            message: None,
        }
    }

    fn planned() -> Vec<RebaseCommit> {
        vec![
            commit("1111111111111111111111111111111111111111", "first"),
            commit("2222222222222222222222222222222222222222", "second"),
        ]
    }

    #[test]
    fn writes_one_todo_line_per_kept_commit() {
        let steps = vec![
            step("1111111111111111111111111111111111111111", RebaseAction::Pick),
            step("2222222222222222222222222222222222222222", RebaseAction::Pick),
        ];
        let todo = build_todo(&steps, &planned()).expect("todo should build");
        assert_eq!(
            todo.text,
            "pick 1111111111111111111111111111111111111111 first\n\
             pick 2222222222222222222222222222222222222222 second\n"
        );
        assert!(todo.rewords.is_empty());
    }

    #[test]
    fn a_commit_missing_from_the_steps_is_refused() {
        let steps = vec![step(
            "2222222222222222222222222222222222222222",
            RebaseAction::Pick,
        )];
        let err = build_todo(&steps, &planned()).expect_err("a stale plan must be refused");
        assert!(
            matches!(err.code, ErrCode::OutOfDate),
            "a commit the dialog never saw is a stale plan, not a drop"
        );
    }

    #[test]
    fn reword_carries_the_new_message() {
        let mut only = step("1111111111111111111111111111111111111111", RebaseAction::Reword);
        only.message = Some("first, rewritten".to_string());
        // Every planned commit has to appear, even when it is being dropped.
        let dropped = step("2222222222222222222222222222222222222222", RebaseAction::Drop);

        let todo = build_todo(&[only, dropped.clone()], &planned()).expect("todo should build");
        assert!(todo.text.starts_with("reword 1111111"));
        assert_eq!(
            todo.rewords,
            vec![("first".to_string(), "first, rewritten".to_string())]
        );
    }

    #[test]
    fn an_unchanged_reword_degrades_to_a_pick() {
        let mut only = step("1111111111111111111111111111111111111111", RebaseAction::Reword);
        only.message = Some("  first  ".to_string());
        let dropped = step("2222222222222222222222222222222222222222", RebaseAction::Drop);

        let todo = build_todo(&[only, dropped], &planned()).expect("todo should build");
        assert!(todo.text.starts_with("pick 1111111"));
        assert!(todo.rewords.is_empty());
    }

    #[test]
    fn refuses_a_squash_with_nothing_above_it() {
        let steps = vec![
            step("1111111111111111111111111111111111111111", RebaseAction::Squash),
            step("2222222222222222222222222222222222222222", RebaseAction::Pick),
        ];
        let err = build_todo(&steps, &planned()).expect_err("must be refused");
        assert!(matches!(err.code, ErrCode::InvalidName));
    }

    #[test]
    fn refuses_a_duplicate_commit() {
        let steps = vec![
            step("1111111111111111111111111111111111111111", RebaseAction::Pick),
            step("1111111111111111111111111111111111111111", RebaseAction::Pick),
        ];
        let err = build_todo(&steps, &planned()).expect_err("must be refused");
        assert!(matches!(err.code, ErrCode::InvalidName));
    }

    #[test]
    fn refuses_a_commit_that_is_not_in_the_range() {
        let steps = vec![step(
            "3333333333333333333333333333333333333333",
            RebaseAction::Pick,
        )];
        let err = build_todo(&steps, &planned()).expect_err("must be refused");
        assert!(matches!(err.code, ErrCode::OutOfDate));
    }

    #[test]
    fn refuses_to_drop_everything() {
        let steps = vec![
            step("1111111111111111111111111111111111111111", RebaseAction::Drop),
            step("2222222222222222222222222222222222222222", RebaseAction::Drop),
        ];
        let err = build_todo(&steps, &planned()).expect_err("must be refused");
        assert!(matches!(err.code, ErrCode::InvalidName));
    }

    #[test]
    fn quotes_an_editor_command_for_the_shell() {
        let command = editor_command(Path::new("C:\\Program Files\\GitFrost\\gitfrost.exe"), "--gitfrost-seq");
        assert_eq!(
            command,
            "\"C:/Program Files/GitFrost/gitfrost.exe\" --gitfrost-seq"
        );
    }
}
