//! End-to-end tests for interactive rebase against a real repository.
//!
//! These live in `tests/` rather than beside the module because the rebase needs a
//! helper *executable* to act as git's editor, and only an integration test can
//! address the `gitfrost-edit` target through `CARGO_BIN_EXE_*`. That is also the
//! whole point of the suite: the arrangement logic is unit tested next to the
//! module, while "git accepts the todo list a Windows process wrote" can only be
//! proven by running git.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Once;

use gitfrost_git::{rebase_interactive, rebase_plan};
use gitfrost_ipc::{ErrCode, RebaseAction, RebaseStep};

/// Points the engine at the helper target. `Once` makes the first test set it for
/// every other one, so no test can observe a missing value.
static HELPER: Once = Once::new();

fn use_helper() {
    HELPER.call_once(|| {
        // Edition 2024 marks `set_var` unsafe: a concurrent read could observe a
        // half-written value. `Once` runs this exactly once and every other test
        // blocks until it returns, so no rebase can be in flight here.
        unsafe {
            std::env::set_var("GITFROST_EDIT_HELPER", env!("CARGO_BIN_EXE_gitfrost-edit"));
        }
    });
}

fn git(dir: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .current_dir(dir)
        .env("LC_ALL", "C")
        .args(args)
        .output()
        .expect("git should run");

    assert!(
        output.status.success(),
        "git {:?} failed: {}{}",
        args,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );

    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn write_commit(dir: &Path, name: &str, content: &str, message: &str) {
    fs::write(dir.join(name), content).expect("failed to write file");
    git(dir, &["add", name]);
    git(dir, &["commit", "-q", "-m", message]);
}

fn temp_repo(tag: &str) -> PathBuf {
    let mut dir = std::env::temp_dir();
    dir.push(format!("gitfrost-rebase-it-{}-{}", tag, std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("failed to create temp dir");

    // Identity and line endings are pinned per repository: the suite must not
    // depend on the machine's global git config.
    git(&dir, &["init", "-q", "-b", "main"]);
    git(&dir, &["config", "user.name", "gitfrost"]);
    git(&dir, &["config", "user.email", "test@gitfrost.local"]);
    git(&dir, &["config", "commit.gpgsign", "false"]);
    git(&dir, &["config", "core.autocrlf", "false"]);

    write_commit(&dir, "a.txt", "base\n", "base commit");
    dir
}

/// A branch with three commits on top of main, returning their oids oldest first.
fn topic(tag: &str) -> (PathBuf, Vec<String>) {
    let dir = temp_repo(tag);
    git(&dir, &["checkout", "-q", "-b", "topic"]);
    write_commit(&dir, "a.txt", "one\n", "first change");
    write_commit(&dir, "b.txt", "two\n", "second change");
    write_commit(&dir, "c.txt", "three\n", "third change");

    let log = git(&dir, &["log", "--reverse", "--format=%H", "main..HEAD"]);
    let oids: Vec<String> = log.lines().map(str::to_string).collect();
    assert_eq!(oids.len(), 3);
    (dir, oids)
}

fn step(oid: &str, action: RebaseAction) -> RebaseStep {
    RebaseStep {
        oid: oid.to_string(),
        action,
        message: None,
    }
}

fn subjects(dir: &Path) -> Vec<String> {
    git(dir, &["log", "--format=%s", "main..HEAD"])
        .lines()
        .map(str::to_string)
        .collect()
}

#[test]
fn plans_the_range_oldest_first() {
    use_helper();
    let (dir, oids) = topic("plan");

    let plan = rebase_plan(&dir, "main").expect("plan should succeed");
    assert_eq!(plan.upstream, "main");
    assert_eq!(plan.branch.as_deref(), Some("topic"));
    assert_eq!(plan.commits.len(), 3);
    assert_eq!(
        plan.commits.iter().map(|c| c.oid.as_str()).collect::<Vec<_>>(),
        oids.iter().map(String::as_str).collect::<Vec<_>>(),
        "oldest first is git's own todo order"
    );
    assert_eq!(plan.commits[0].summary, "first change");
    assert_eq!(plan.commits[0].message, "first change");
    assert_eq!(plan.commits[0].short_oid.len(), 7);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn refusing_an_empty_range_says_so() {
    use_helper();
    let dir = temp_repo("empty-range");

    let err = rebase_plan(&dir, "main").expect_err("HEAD is main, so there is nothing");
    assert!(matches!(err.code, ErrCode::NothingToRebase));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn dropping_a_commit_removes_it_from_the_branch() {
    use_helper();
    let (dir, oids) = topic("drop");

    let steps = vec![
        step(&oids[0], RebaseAction::Pick),
        step(&oids[1], RebaseAction::Drop),
        step(&oids[2], RebaseAction::Pick),
    ];
    let outcome = rebase_interactive(&dir, "main", &steps).expect("rebase should succeed");

    assert!(!outcome.conflicted);
    assert!(!outcome.operation.in_progress);
    assert_eq!(subjects(&dir), vec!["third change", "first change"]);
    assert!(
        !dir.join("b.txt").exists(),
        "the dropped commit's file must be gone"
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn squashing_two_commits_keeps_both_messages() {
    use_helper();
    let (dir, oids) = topic("squash");

    let steps = vec![
        step(&oids[0], RebaseAction::Pick),
        step(&oids[1], RebaseAction::Squash),
        step(&oids[2], RebaseAction::Pick),
    ];
    rebase_interactive(&dir, "main", &steps).expect("rebase should succeed");

    let subjects = subjects(&dir);
    assert_eq!(subjects.len(), 2, "two commits became one");
    assert_eq!(subjects[0], "third change");

    let body = git(&dir, &["log", "-1", "--skip=1", "--format=%B", "HEAD"]);
    assert!(body.contains("first change"), "the kept message survives: {body}");
    assert!(body.contains("second change"), "the folded message survives: {body}");
    assert!(dir.join("b.txt").exists());

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn fixup_folds_a_commit_and_discards_its_message() {
    use_helper();
    let (dir, oids) = topic("fixup");

    let steps = vec![
        step(&oids[0], RebaseAction::Pick),
        step(&oids[1], RebaseAction::Fixup),
        step(&oids[2], RebaseAction::Pick),
    ];
    rebase_interactive(&dir, "main", &steps).expect("rebase should succeed");

    let body = git(&dir, &["log", "-1", "--skip=1", "--format=%B", "HEAD"]);
    assert!(body.contains("first change"));
    assert!(
        !body.contains("second change"),
        "fixup drops the folded message: {body}"
    );
    assert!(dir.join("b.txt").exists(), "the change itself is kept");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn reordering_the_todo_reorders_the_history() {
    use_helper();
    let (dir, oids) = topic("reorder");

    let steps = vec![
        step(&oids[1], RebaseAction::Pick),
        step(&oids[0], RebaseAction::Pick),
        step(&oids[2], RebaseAction::Pick),
    ];
    rebase_interactive(&dir, "main", &steps).expect("rebase should succeed");

    assert_eq!(
        subjects(&dir),
        vec!["third change", "first change", "second change"]
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn reword_replaces_the_message_through_the_editor() {
    use_helper();
    let (dir, oids) = topic("reword");

    let mut reword = step(&oids[0], RebaseAction::Reword);
    reword.message = Some("first change, rewritten".to_string());

    let steps = vec![
        reword,
        step(&oids[1], RebaseAction::Pick),
        step(&oids[2], RebaseAction::Pick),
    ];
    rebase_interactive(&dir, "main", &steps).expect("rebase should succeed");

    let subjects = subjects(&dir);
    assert_eq!(
        subjects.last().map(String::as_str),
        Some("first change, rewritten"),
        "the oldest commit is the one that was reworded"
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn refuses_a_plan_the_branch_moved_past() {
    use_helper();
    let (dir, oids) = topic("stale");

    let steps = vec![
        step(&oids[0], RebaseAction::Pick),
        step(&oids[1], RebaseAction::Pick),
        step(&oids[2], RebaseAction::Pick),
    ];

    // A commit recorded after the dialog was opened is not in the steps.
    write_commit(&dir, "d.txt", "four\n", "a commit the dialog never saw");

    let err = rebase_interactive(&dir, "main", &steps).expect_err("must be refused");
    assert!(matches!(err.code, ErrCode::OutOfDate));
    assert_eq!(
        subjects(&dir).len(),
        4,
        "the refused rebase must not have touched the branch"
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn a_conflict_stops_the_rebase_and_can_be_aborted() {
    use_helper();
    let dir = temp_repo("conflict");
    git(&dir, &["checkout", "-q", "-b", "topic"]);
    write_commit(&dir, "a.txt", "topic\n", "topic edits a");
    let topic_oid = git(&dir, &["rev-parse", "HEAD"]).trim().to_string();

    git(&dir, &["checkout", "-q", "main"]);
    write_commit(&dir, "a.txt", "main\n", "main edits a");
    git(&dir, &["checkout", "-q", "topic"]);

    let steps = vec![step(&topic_oid, RebaseAction::Pick)];
    let outcome = rebase_interactive(&dir, "main", &steps).expect("a conflict is a result");

    assert!(outcome.conflicted);
    assert!(outcome.operation.in_progress);
    assert_eq!(outcome.operation.conflicts.len(), 1);

    gitfrost_git::operation_abort(&dir).expect("abort should succeed");
    assert!(!gitfrost_git::read_operation(&dir).unwrap().in_progress);

    let _ = fs::remove_dir_all(&dir);
}
