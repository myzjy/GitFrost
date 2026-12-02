//! Commit graph (branch graph) computation.
//!
//! Two hard constraints (see section 5 of the technical design; both are cheap
//! to follow now and expensive to retrofit later):
//! 1. **Assign lanes only for the viewport window +/- 200 rows** and reuse the
//!    cached state when scrolling up. Never recompute the whole history per frame.
//! 2. **Pick a colour from the lane's first-seen index (or `hash(oid)`), not from
//!    the current column index** — colouring by column makes the whole graph
//!    change colour while scrolling, the classic failure mode of Git GUIs.
//!
//! Current state: row/edge data structures only; the lane assignment algorithm
//! lands with the P0 "commit graph" task.

/// One edge: from a row's lane to the lane of a later commit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GraphEdge {
    pub from_lane: u16,
    pub to_lane: u16,
    /// Whether this edge belongs to the second or later parent of a merge
    /// (used to style the mainline differently from merge lines)
    pub is_merge: bool,
}

/// Render data for a single graph row.
#[derive(Debug, Clone)]
pub struct GraphRow {
    /// Commit oid (hex)
    pub oid: String,
    /// Lane occupied by this commit
    pub lane: u16,
    /// Snapshot of active lanes in the current viewport window (None = idle lane)
    pub lanes: Vec<Option<String>>,
    /// Edges running downwards from this row
    pub edges: Vec<GraphEdge>,
}

/// Lane colour index; globally stable and unaffected by scrolling.
pub fn lane_color_index(lane_first_seen: u32, palette_len: u32) -> u32 {
    if palette_len == 0 {
        return 0;
    }
    lane_first_seen % palette_len
}
