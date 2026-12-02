//! GitFrost 跨语言契约层。
//!
//! 命名分界（D1 定案）：Rust 内部符号走官方风格（`snake_case` / `CamelCase`），
//! **一旦跨 IPC 序列化，字段一律 camelCase**，前端 TS 保持全驼峰。

use serde::Serialize;

/// 错误码。前端只按 code 分支，禁止解析 message 文案。
#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ErrCode {
    /// 兜底：未预期错误
    Internal,
    /// 目标不存在（仓库、分支、提交）
    NotFound,
    /// 未安装 git 或不在 PATH
    GitMissing,
    /// 无权限（文件系统 / 凭据）
    PermissionDenied,
    /// 工作区处于冲突态
    Conflict,
    /// 用户主动取消
    Cancelled,
    /// 路径不是 Git 仓库（也不是工作区子目录）
    NotARepo,
    /// Git 仓库处于空状态（无任何提交）
    EmptyRepo,
    /// 目标已存在（分支、标签、文件）
    AlreadyExists,
    /// 分支不存在
    BranchNotFound,
    /// 分支未合入，`-d` 拒绝删除
    NotMerged,
    /// 工作区有未提交改动，操作会覆盖本地内容
    DirtyWorktree,
    /// 目标是当前分支，不能删改
    CurrentBranch,
    /// 名称不合法（空、含非法字符、以 - 开头）
    InvalidName,
}

/// IPC 错误信封，对齐技术方案 7.1 节。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IpcError {
    pub code: ErrCode,
    pub message: String,
    /// 可选的修复建议，UI 以弱化样式展示
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
}

impl IpcError {
    pub fn new(code: ErrCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            hint: None,
        }
    }

    pub fn with_hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = Some(hint.into());
        self
    }
}

/// Tauri command 的统一返回类型。
///
/// 等价于方案 7.1 的 `IpcResult<T>` 信封：`Ok` 走正常序列化，
/// `Err` 由 Tauri 转成前端 `invoke` 的 reject 值（带 `code` / `message` / `hint`）。
pub type IpcResult<T> = Result<T, IpcError>;

/// 应用运行时信息，用于验证前后端链路。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppInfo {
    pub name: String,
    pub version: String,
    /// dev / release
    pub build_profile: String,
    /// 如 windows-x86_64
    pub rust_target: String,
}

/// 远端仓库。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteInfo {
    pub name: String,
    /// 拉取地址（fetch URL），可能为空
    pub url: String,
}

/// 工作区状态统计。
///
/// 只给计数不给明细：P0「仓库打开」阶段先让用户看到仓库有没有脏，
/// 文件级明细属于 status 模块（P0 第二项）。
#[derive(Debug, Clone, Copy, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RepoStatusStat {
    /// 已暂存（index 与 HEAD 有差异）
    pub staged: usize,
    /// 未暂存（工作区与 index 有差异）
    pub unstaged: usize,
    /// 未跟踪
    pub untracked: usize,
    /// 冲突
    pub conflicted: usize,
}

/// 打开仓库后返回的只读快照（UI 不持有 Git 真相，见红线 R1）。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RepoInfo {
    /// 工作区绝对路径（裸仓库时即仓库目录）
    pub path: String,
    /// `.git` 目录绝对路径
    pub git_dir: String,
    /// 仓库名（取目录名）
    pub name: String,
    /// 当前分支名；detached HEAD 时为 None
    pub head_branch: Option<String>,
    /// HEAD 提交短 sha
    pub head_short: Option<String>,
    /// HEAD 提交标题
    pub head_summary: Option<String>,
    /// HEAD 提交时间（Unix 秒）
    pub head_time: Option<i64>,
    /// 上游分支（如 `origin/main`）
    pub upstream: Option<String>,
    /// 领先上游的提交数
    pub ahead: usize,
    /// 落后上游的提交数
    pub behind: usize,
    pub is_bare: bool,
    /// 空仓库（尚无任何提交），此时 head_* 全为 None
    pub is_empty: bool,
    pub status: RepoStatusStat,
    pub remotes: Vec<RemoteInfo>,
    /// 本地分支数
    pub branch_count: usize,
    /// 标签数
    pub tag_count: usize,
}

/// 本地分支信息（侧栏一行）。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BranchInfo {
    /// 分支名（短名，不含 `refs/heads/`）
    pub name: String,
    /// 是否当前检出分支
    pub is_head: bool,
    /// 上游分支（如 `origin/main`），未设置则 None
    pub upstream: Option<String>,
    /// 领先上游的提交数
    pub ahead: usize,
    /// 落后上游的提交数
    pub behind: usize,
    /// 分支尖端短 sha
    pub tip_short: Option<String>,
    /// 分支尖端提交标题
    pub tip_summary: Option<String>,
    /// 分支尖端提交时间（Unix 秒）
    pub tip_time: Option<i64>,
}

/// 分支列表快照。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BranchList {
    pub local: Vec<BranchInfo>,
    /// 当前分支；detached HEAD 或空仓库时为 None
    pub head: Option<String>,
}

/// git 运行环境探测结果。
///
/// `meets_minimum = false` 时只读功能仍可用（git2 不依赖它），
/// 所有写操作前必须检查这个字段。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GitEnv {
    /// git 可执行文件路径
    pub path: String,
    /// 原始版本号，如 `2.43.0`
    pub version: String,
    /// 是否达到 2.30 下限
    pub meets_minimum: bool,
}
