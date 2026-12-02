//! Diff computation layer.
//!
//! Principle (see section 6 of the technical design): **the Rust side only
//! produces structured data — no string assembly and no syntax highlighting**.
//! Highlighting belongs to CodeMirror 6 in the frontend.
//!
//! Degradation thresholds are hard-coded here on purpose: letting the UI decide
//! would make different views behave inconsistently.
//! - Single file > 2 MB or > 20000 lines -> stats only, no hunks
//! - Binary file -> size + hash only
//! - More than 500 changed files -> collapsed by default

/// Line threshold for a single-file diff; above it we degrade to stats only.
pub const MAX_DIFF_LINES: usize = 20_000;

/// Byte threshold for a single-file diff.
pub const MAX_DIFF_BYTES: usize = 2 * 1024 * 1024;

/// Maximum number of files expanded by default within one changeset.
pub const MAX_EXPANDED_FILES: usize = 500;

/// Kind of file change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiffStatus {
    Added,
    Modified,
    Deleted,
    Renamed,
    Binary,
    TypeChanged,
    Untracked,
}

/// Added / deleted line counters.
#[derive(Debug, Clone, Copy, Default)]
pub struct DiffStats {
    pub additions: u32,
    pub deletions: u32,
}

/// Line-level content of a single hunk; fields are filled in by the P0 diff work.
#[derive(Debug, Clone)]
pub struct Hunk {
    pub old_start: u32,
    pub old_lines: u32,
    pub new_start: u32,
    pub new_lines: u32,
}
