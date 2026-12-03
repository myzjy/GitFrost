//! The editor helper an interactive rebase re-enters itself through.
//!
//! Why a helper process at all: `git rebase -i` accepts a todo list only from
//! `GIT_SEQUENCE_EDITOR`, and rewrites messages only through `GIT_EDITOR`. Both
//! are commands git runs as a child process.
//!
//! The obvious alternative — a shell script — is the one thing that must not be
//! shipped here: a GUI on Windows cannot assume a shell it controls, and a path
//! with spaces has to survive git's own sh layer, then ours. Instead the same
//! executable re-enters in helper mode, selected by a flag, and git only ever sees
//! a quoted absolute path.
//!
//! Modes:
//! - `--gitfrost-seq <todo>`: replace git's todo with the file named by
//!   [`SEQ_PLAN_ENV`].
//! - `--gitfrost-msg <message>`: replace the message with the matching entry of
//!   [`EDIT_PLAN_ENV`], leaving the file untouched when nothing matches. That
//!   fall-through is deliberate: git builds a *combined* message for `squash`,
//!   which must keep git's own default instead of being rewritten.
//!
//! The plan files use NUL as the separator, the one byte a commit message cannot
//! contain, so multi-line messages need no escaping.

use std::ffi::OsStr;
use std::fs;
use std::path::Path;

/// Command-line flag for the todo-list mode.
pub const SEQ_MODE: &str = "--gitfrost-seq";
/// Command-line flag for the message mode.
pub const MSG_MODE: &str = "--gitfrost-msg";
/// Environment variable holding the prepared todo file.
pub const SEQ_PLAN_ENV: &str = "GITFROST_SEQ_PLAN";
/// Environment variable holding the prepared message replacements.
pub const EDIT_PLAN_ENV: &str = "GITFROST_EDIT_PLAN";
/// Overrides the helper executable; used by the tests, which have no app binary.
pub const HELPER_ENV: &str = "GITFROST_EDIT_HELPER";

/// Runs in helper mode when this process was started by git.
///
/// Returns `None` when the arguments are not ours, so the caller can carry on
/// starting the application.
pub fn run_from_args() -> Option<i32> {
    let mut args = std::env::args_os().skip(1);
    let mode = args.next()?;
    let target = args.next()?;
    // A third argument means this is not the invocation we prepared.
    if args.next().is_some() {
        return None;
    }

    match mode.to_str()? {
        SEQ_MODE => Some(run_seq(&target)),
        MSG_MODE => Some(run_msg(&target)),
        _ => None,
    }
}

/// Copies the prepared todo over the file git just wrote.
fn run_seq(target: &OsStr) -> i32 {
    let Ok(plan) = std::env::var(SEQ_PLAN_ENV) else {
        return 1;
    };
    match fs::copy(&plan, Path::new(target)) {
        Ok(_) => 0,
        Err(_) => 1,
    }
}

/// Rewrites one message file when the plan has a replacement for it.
fn run_msg(target: &OsStr) -> i32 {
    let Ok(plan) = std::env::var(EDIT_PLAN_ENV) else {
        return 0;
    };

    let Ok(current) = fs::read_to_string(target) else {
        return 1;
    };
    let mut pairs = read_pairs(Path::new(&plan));
    let Some(index) = pairs.iter().position(|(original, _)| matches(&current, original)) else {
        // A combined squash message, or a commit the user did not reword.
        return 0;
    };

    let (_, replacement) = pairs.remove(index);
    // Consuming the entry keeps two commits with an identical message from both
    // taking the first replacement.
    let _ = write_pairs(Path::new(&plan), &pairs);

    let mut text = replacement;
    if !text.ends_with('\n') {
        text.push('\n');
    }

    match fs::write(target, text) {
        Ok(()) => 0,
        Err(_) => 1,
    }
}

/// Whether git's message file still holds `original`.
///
/// git appends its own comment block below the message, and `core.commentChar`
/// may not be `#`, so the primary test is "starts with the original message"; the
/// comment-stripped comparison then covers a message git re-wrapped.
fn matches(current: &str, original: &str) -> bool {
    let original = original.trim();
    if original.is_empty() {
        return false;
    }

    let current = current.trim_end();
    if current == original {
        return true;
    }

    current
        .strip_prefix(original)
        .is_some_and(|rest| rest.starts_with('\n'))
}

/// Reads NUL-separated (original, replacement) pairs.
fn read_pairs(path: &Path) -> Vec<(String, String)> {
    let Ok(bytes) = fs::read(path) else {
        return Vec::new();
    };

    let mut parts = bytes.split(|byte| *byte == 0).map(|part| {
        String::from_utf8_lossy(part).into_owned()
    });

    let mut pairs = Vec::new();
    while let (Some(original), Some(replacement)) = (parts.next(), parts.next()) {
        pairs.push((original, replacement));
    }
    pairs
}

fn write_pairs(path: &Path, pairs: &[(String, String)]) -> std::io::Result<()> {
    fs::write(path, encode_pairs(pairs))
}

/// Builds the bytes of a message-replacement plan file.
pub fn encode_pairs(pairs: &[(String, String)]) -> Vec<u8> {
    let mut bytes = Vec::new();
    for (original, replacement) in pairs {
        bytes.extend_from_slice(original.as_bytes());
        bytes.push(0);
        bytes.extend_from_slice(replacement.as_bytes());
        bytes.push(0);
    }
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_the_message_plus_gits_comment_block() {
        let current = "fix typo\n\n# Please enter the commit message for your changes.\n";
        assert!(matches(current, "fix typo"));
    }

    #[test]
    fn matches_an_exact_message_without_comments() {
        assert!(matches("fix typo\n", "fix typo"));
        assert!(matches("subject\n\nbody\n", "subject\n\nbody"));
    }

    #[test]
    fn rejects_a_message_that_only_shares_a_prefix() {
        assert!(
            !matches("fix typos everywhere\n", "fix typo"),
            "a longer word is a different message"
        );
        assert!(!matches("", "fix typo"));
    }

    #[test]
    fn round_trips_multi_line_pairs() {
        let pairs = vec![
            ("old one\n\nwith a body".to_string(), "new one".to_string()),
            ("second".to_string(), "second rewritten\n".to_string()),
        ];
        let bytes = encode_pairs(&pairs);
        let mut parts = bytes.split(|byte| *byte == 0);
        assert_eq!(parts.next(), Some(b"old one\n\nwith a body".as_slice()));
        assert_eq!(parts.next(), Some(b"new one".as_slice()));
        assert_eq!(parts.next(), Some(b"second".as_slice()));
        assert_eq!(parts.next(), Some(b"second rewritten\n".as_slice()));
    }
}
