//! Editor helper entry point used by the interactive-rebase integration tests.
//!
//! The application binary re-enters the same modes through `gitfrost_git::editor`
//! in its own `main`, so this target exists only because a test cannot run the
//! Tauri binary as `GIT_SEQUENCE_EDITOR`.

fn main() {
    let code = gitfrost_git::editor::run_from_args().unwrap_or(2);
    std::process::exit(code);
}
