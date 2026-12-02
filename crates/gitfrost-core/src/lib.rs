//! GitFrost 核心领域层。
//!
//! 职责边界（见技术方案 2 节）：
//! - `RepoSession`：仓库打开后的状态持有者，UI 不持有 Git 真相（红线 R1）
//! - `TaskHandle` / 取消令牌：所有长任务可取消（红线 R3）
//! - 统一错误模型：跨 crate 的错误都收敛到 [`FrostError`]
//!
//! 本 crate **刻意不依赖 Tauri**，保证将来可以出 `gitfrost-cli` 复用同一套逻辑，
//! 单测也不必拉起 WebView。

use thiserror::Error;

/// 全 crate 统一错误类型。
///
/// 变体刻意保持粗粒度：细分错误由 `gitfrost-git` 内部消化，对外只暴露
/// UI 需要分支处理的类别。新增变体前先确认前端是否真的需要区分。
#[derive(Debug, Error)]
pub enum FrostError {
    /// 用户机器上没有可用的 git 可执行文件
    #[error("未找到 git 可执行文件")]
    GitMissing,

    /// git 版本低于最低要求（2.30）
    #[error("git 版本过低：{found}，最低要求 {required}")]
    GitTooOld { found: String, required: String },

    /// 目标不是 git 仓库
    #[error("不是 git 仓库：{0}")]
    NotARepository(String),

    /// 文件系统或权限问题
    #[error("文件系统错误：{0}")]
    Io(String),

    /// 尚未归纳的底层错误
    #[error("内部错误：{0}")]
    Internal(String),
}

/// 便捷别名，避免每处写 `Result<T, FrostError>`。
pub type FrostResult<T> = Result<T, FrostError>;

/// 当前核心层版本，供 IPC 自检使用。
pub const CORE_VERSION: &str = env!("CARGO_PKG_VERSION");
