//! diff 计算层。
//!
//! 原则（见技术方案 6 节）：**Rust 侧只产出结构化数据，不做字符串拼接与语法高亮**，
//! 高亮交给前端 CodeMirror 6。
//!
//! 降级阈值必须硬编码在这里，不能让 UI 自由决定（否则不同视图行为不一致）：
//! - 单文件 > 2MB 或 > 20000 行 → 只给统计，不给 hunks
//! - 二进制 → 只给大小 + 哈希
//! - 变更文件 > 500 → 默认折叠

/// 单文件 diff 的行数阈值，超过则降级为「仅统计」。
pub const MAX_DIFF_LINES: usize = 20_000;

/// 单文件 diff 的字节阈值。
pub const MAX_DIFF_BYTES: usize = 2 * 1024 * 1024;

/// 一次变更中默认展开的文件数上限。
pub const MAX_EXPANDED_FILES: usize = 500;

/// 文件变更类型。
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

/// 增删行统计。
#[derive(Debug, Clone, Copy, Default)]
pub struct DiffStats {
    pub additions: u32,
    pub deletions: u32,
}

/// 单个 hunk 的行级内容，具体字段随 P0 diff 实现补齐。
#[derive(Debug, Clone)]
pub struct Hunk {
    pub old_start: u32,
    pub old_lines: u32,
    pub new_start: u32,
    pub new_lines: u32,
}
