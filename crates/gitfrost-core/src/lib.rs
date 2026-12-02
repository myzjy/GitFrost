//! GitFrost core domain layer.
//!
//! Responsibility boundaries (see section 2 of the technical design):
//! - `RepoSession`: owns repository state once opened; the UI never holds Git
//!   truth (red line R1)
//! - `TaskHandle` / cancellation tokens: every long task is cancellable (R3)
//! - Unified error model: errors from all crates converge on [`FrostError`]
//!
//! This crate deliberately does **not** depend on Tauri, so a future
//! `gitfrost-cli` can reuse the same logic and unit tests never need a WebView.

use thiserror::Error;

/// Crate-wide error type.
///
/// Variants are deliberately coarse: `gitfrost-git` absorbs the fine-grained
/// failures and only exposes the categories the UI has to branch on. Confirm the
/// frontend really needs a new variant before adding one.
#[derive(Debug, Error)]
pub enum FrostError {
    /// No usable git executable on this machine
    #[error("git executable not found")]
    GitMissing,

    /// git is older than the minimum (2.30)
    #[error("git is too old: {found}, minimum required is {required}")]
    GitTooOld { found: String, required: String },

    /// Target is not a git repository
    #[error("not a git repository: {0}")]
    NotARepository(String),

    /// Filesystem or permission failure
    #[error("filesystem error: {0}")]
    Io(String),

    /// Underlying failure that has not been classified yet
    #[error("internal error: {0}")]
    Internal(String),
}

/// Convenience alias so call sites do not repeat `Result<T, FrostError>`.
pub type FrostResult<T> = Result<T, FrostError>;

/// Core layer version, used by the IPC self-check.
pub const CORE_VERSION: &str = env!("CARGO_PKG_VERSION");
