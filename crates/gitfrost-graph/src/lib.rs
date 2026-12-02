//! 提交图（branch graph）计算。
//!
//! 两条硬约束（见技术方案 5 节，都是踩过就知道返工代价极高的）：
//! 1. **只算视口窗口 ± 200 条的 lane**，向上滚动复用已缓存状态，禁止每帧从头全量重算。
//! 2. **颜色按 lane 首次出现序号（或 `hash(oid)`）取，不按当前列号取** ——
//!    按列取色会导致滚动时整图变色，这是国产 Git GUI 最常见的翻车点。
//!
//! 当前进度：仅定义行/边数据结构，lane 分配算法待 P0「commit 图」任务实现。

/// 一条边：从某行的 lane 连向后续 commit 所在的 lane。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GraphEdge {
    pub from_lane: u16,
    pub to_lane: u16,
    /// 该边是否是 merge 的第二及以后 parent（用于区分主线与合并线样式）
    pub is_merge: bool,
}

/// 提交图单行渲染数据。
#[derive(Debug, Clone)]
pub struct GraphRow {
    /// commit oid（十六进制）
    pub oid: String,
    /// 该 commit 所占的 lane
    pub lane: u16,
    /// 当前视口窗口内的活跃 lane 快照（None 表示该 lane 空闲）
    pub lanes: Vec<Option<String>>,
    /// 该行向下的连线
    pub edges: Vec<GraphEdge>,
}

/// lane 颜色索引，全局稳定（不随滚动变化）。
pub fn lane_color_index(lane_first_seen: u32, palette_len: u32) -> u32 {
    if palette_len == 0 {
        return 0;
    }
    lane_first_seen % palette_len
}
