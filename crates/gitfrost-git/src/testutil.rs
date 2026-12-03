//! Shared fixtures for tests that need a real repository.
//!
//! Everything here runs against the system git and libgit2 rather than mocks: the
//! write paths only exist because of how the real tools behave (hooks, config,
//! index state), so a mock would test nothing.

use std::fs;
use std::path::{Path, PathBuf};

use git2::{Repository, Signature};

/// Creates an empty temporary directory, dropping anything left by a previous run.
pub fn temp_dir(tag: &str) -> PathBuf {
    let mut path = std::env::temp_dir();
    path.push(format!("gitfrost-test-{}-{}", tag, std::process::id()));
    let _ = fs::remove_dir_all(&path);
    fs::create_dir_all(&path).expect("failed to create temp dir");
    path
}

/// Initializes a repository with one commit and a commit identity pinned in its
/// local config.
///
/// The identity is set per repository on purpose: a test must not depend on the
/// machine's global git config, and a developer with `commit.gpgsign` enabled
/// would otherwise make every commit in the suite fail.
///
/// `core.autocrlf` is pinned for the same reason, and it bites differently: with
/// the Windows default (`true`) a checked-out file comes back with CRLF, so a test
/// that stashes and restores a file would compare against the wrong bytes depending
/// on whose machine it runs on.
pub fn repo_with_commit(tag: &str) -> PathBuf {
    let dir = temp_dir(tag);

    // The initial branch has to be pinned: libgit2 does not read
    // `init.defaultBranch`, so a plain init produces `master` on every machine
    // and a test written against `main` would fail depending on who runs it.
    let mut opts = git2::RepositoryInitOptions::new();
    opts.initial_head("main");
    let repo = Repository::init_opts(&dir, &opts).expect("init failed");

    {
        let mut config = repo.config().expect("config failed");
        config
            .set_str("user.name", "gitfrost")
            .expect("user.name failed");
        config
            .set_str("user.email", "test@gitfrost.local")
            .expect("user.email failed");
        config
            .set_bool("commit.gpgsign", false)
            .expect("commit.gpgsign failed");
        config
            .set_bool("core.autocrlf", false)
            .expect("core.autocrlf failed");
    }

    fs::write(dir.join("a.txt"), "hello\n").expect("failed to write file");
    let mut index = repo.index().expect("index failed");
    index.add_path(Path::new("a.txt")).expect("add failed");
    index.write().expect("index write failed");
    let tree_id = index.write_tree().expect("write_tree failed");
    let tree = repo.find_tree(tree_id).expect("find_tree failed");
    let sig = Signature::now("gitfrost", "test@gitfrost.local").expect("signature failed");
    repo.commit(Some("HEAD"), &sig, &sig, "first commit", &tree, &[])
        .expect("commit failed");

    // The handle must be dropped before the directory can be removed on Windows.
    drop(tree);
    drop(index);
    drop(repo);
    dir
}

/// Stages `name` with the given content in an existing repository.
pub fn stage_file(dir: &Path, name: &str, content: &str) {
    fs::write(dir.join(name), content).expect("failed to write file");
    let repo = Repository::open(dir).expect("open failed");
    let mut index = repo.index().expect("index failed");
    index.add_path(Path::new(name)).expect("add failed");
    index.write().expect("index write failed");
}

/// Number of commits reachable from HEAD.
pub fn commit_count(dir: &Path) -> usize {
    let repo = Repository::open(dir).expect("open failed");
    let mut walk = repo.revwalk().expect("revwalk failed");
    walk.push_head().expect("push_head failed");
    walk.count()
}

/// Runs git in `dir` and panics with its output when it fails.
///
/// Setup goes through the CLI rather than libgit2 so a fixture cannot succeed by
/// a route the user's own command line would not take.
pub fn git(dir: &Path, args: &[&str]) {
    let run = crate::cli::run_git_allow_failure(dir, args).expect("git should run");
    assert!(
        run.success,
        "git {:?} failed: {}",
        args,
        run.stderr.trim()
    );
}

/// Writes a file, stages it and commits it.
pub fn commit_file(dir: &Path, name: &str, content: &str, message: &str) {
    fs::write(dir.join(name), content).expect("failed to write file");
    git(dir, &["add", name]);
    git(dir, &["commit", "-q", "-m", message]);
}
