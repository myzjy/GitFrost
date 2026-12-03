//! Commit graph (branch graph) layout.
//!
//! Two hard constraints (see section 5 of the technical design; both are cheap
//! to follow now and expensive to retrofit later):
//! 1. **Assign lanes only for the rows actually requested** and reuse the layout
//!    state when paging further down. Never recompute the whole history per
//!    frame.
//! 2. **Pick a colour from the lane's first-seen index, not from the current
//!    column index** — colouring by column makes every branch change colour
//!    while scrolling, the classic failure mode of Git GUIs.
//!
//! The layout is a pure state machine: feed commits newest-first in topological
//! order (a commit always arrives before its parents) and every call returns the
//! render data for one row. No git2 dependency, so the algorithm is unit-tested
//! without a repository.

/// One edge running from a row down to the next row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GraphEdge {
    /// Lane the edge leaves from (the row's lane, or a lane converging into it)
    pub from_lane: u16,
    /// Lane the edge arrives at on the next row
    pub to_lane: u16,
    /// Second or later parent of a merge; the UI draws it differently from the
    /// mainline so forks stay readable
    pub is_merge: bool,
    /// Colour of the target lane, so an edge keeps the branch colour even when
    /// the lane is recycled further down
    pub color_index: u32,
}

/// A lane that is still active below a row, carrying the colour of the branch
/// that occupies it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LaneSlot {
    pub lane: u16,
    pub color_index: u32,
}

/// Render data for a single graph row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GraphRow {
    /// Commit oid (hex)
    pub oid: String,
    /// Lane occupied by this commit
    pub lane: u16,
    /// Colour index of this commit's branch
    pub color_index: u32,
    /// Lanes still active below this row. The renderer draws a straight line for
    /// every slot here that no edge targets.
    pub below: Vec<LaneSlot>,
    /// Edges running downwards from this row
    pub edges: Vec<GraphEdge>,
}

/// A copy of the lane state after some row.
///
/// The whole state is the set of lanes still waiting for a commit plus the
/// colour counter — a handful of entries, not one per row. That is what makes it
/// worth caching: a caller that walked a prefix earlier can restore this instead
/// of feeding thousands of rows back through [`GraphLayout::push`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LayoutSnapshot {
    lanes: Vec<Option<String>>,
    colors: Vec<u32>,
    next_color: u32,
    max_lanes: u16,
}

/// Incremental lane layout state.
///
/// `lanes[i]` holds the oid lane `i` is waiting for; `None` means the lane is
/// free and can host a new branch without widening the graph.
#[derive(Debug, Default)]
pub struct GraphLayout {
    lanes: Vec<Option<String>>,
    /// Colour per lane. Kept while a branch continues in the same lane and
    /// renewed when a freed lane is reused, so one colour always means one
    /// branch.
    colors: Vec<u32>,
    next_color: u32,
    max_lanes: u16,
}

impl GraphLayout {
    pub fn new() -> Self {
        Self::default()
    }

    /// Widest lane count seen so far; drives the gutter width. Monotonic on
    /// purpose: a gutter that resizes while scrolling looks like a glitch.
    pub fn max_lanes(&self) -> u16 {
        self.max_lanes
    }

    /// Lanes currently in use.
    pub fn active_lanes(&self) -> usize {
        self.lanes.iter().filter(|lane| lane.is_some()).count()
    }

    /// Copies the state so a later caller can resume from this exact row.
    pub fn snapshot(&self) -> LayoutSnapshot {
        LayoutSnapshot {
            lanes: self.lanes.clone(),
            colors: self.colors.clone(),
            next_color: self.next_color,
            // `max_lanes` only grows, and it drives the gutter width: resuming
            // below a wide merge must not shrink the gutter back.
            max_lanes: self.max_lanes.max(self.lanes.len() as u16),
        }
    }

    /// Rebuilds the state captured by [`GraphLayout::snapshot`].
    pub fn restore(snapshot: &LayoutSnapshot) -> Self {
        Self {
            lanes: snapshot.lanes.clone(),
            colors: snapshot.colors.clone(),
            next_color: snapshot.next_color,
            max_lanes: snapshot.max_lanes,
        }
    }

    /// Places one commit and advances the lane state.
    ///
    /// `parents` must be full oids in commit order (first parent first), and the
    /// caller must feed commits in topological order: a parent has to arrive
    /// after every child, otherwise the lane it belongs to is not known yet.
    pub fn push(&mut self, oid: &str, parents: &[String]) -> GraphRow {
        let mut edges = Vec::new();

        // Lanes already waiting for this commit (two branches merging into it):
        // the first one hosts the row, the others converge into it.
        let lane = match self.lane_waiting_for(oid) {
            Some(existing) => existing,
            None => self.take_free_lane(),
        };
        self.lanes[lane] = Some(oid.to_string());

        let converging: Vec<usize> = (0..self.lanes.len())
            .filter(|index| *index != lane && self.lanes[*index].as_deref() == Some(oid))
            .collect();
        for other in converging {
            edges.push(GraphEdge {
                from_lane: other as u16,
                to_lane: lane as u16,
                is_merge: true,
                color_index: self.colors[lane],
            });
            self.lanes[other] = None;
        }

        let color_index = self.colors[lane];

        if parents.is_empty() {
            // Root commit: the branch ends here, release the lane for reuse.
            self.lanes[lane] = None;
        } else {
            for (index, parent) in parents.iter().enumerate() {
                match self.lane_waiting_for(parent) {
                    // The parent already has a lane (this branch merges back into
                    // a line that is still open further down).
                    Some(existing) => {
                        // A duplicated parent (same oid twice) would draw an edge
                        // onto itself; the mainline already continues here.
                        if existing == lane {
                            continue;
                        }
                        edges.push(GraphEdge {
                            from_lane: lane as u16,
                            to_lane: existing as u16,
                            is_merge: index > 0,
                            color_index: self.colors[existing],
                        });
                        if index == 0 {
                            // The mainline continues in the lane it joins, so this
                            // lane is free from here on.
                            self.lanes[lane] = None;
                        }
                    }
                    // The mainline keeps the current lane: a straight line down.
                    None if index == 0 => {
                        self.lanes[lane] = Some(parent.clone());
                    }
                    // Extra merge parents open a lane of their own.
                    None => {
                        let target = self.take_free_lane();
                        self.lanes[target] = Some(parent.clone());
                        edges.push(GraphEdge {
                            from_lane: lane as u16,
                            to_lane: target as u16,
                            is_merge: true,
                            color_index: self.colors[target],
                        });
                    }
                }
            }
        }

        let below = self.active_slots();
        self.max_lanes = self.max_lanes.max(self.lanes.len() as u16);

        GraphRow {
            oid: oid.to_string(),
            lane: lane as u16,
            color_index,
            below,
            edges,
        }
    }

    fn lane_waiting_for(&self, oid: &str) -> Option<usize> {
        self.lanes
            .iter()
            .position(|lane| lane.as_deref() == Some(oid))
    }

    /// First free lane, or a brand-new one. A recycled lane gets a fresh colour:
    /// the branch that used to live there is over.
    fn take_free_lane(&mut self) -> usize {
        let index = match self.lanes.iter().position(|lane| lane.is_none()) {
            Some(index) => index,
            None => {
                self.lanes.push(None);
                self.colors.push(0);
                self.lanes.len() - 1
            }
        };
        self.colors[index] = self.next_color;
        self.next_color += 1;
        index
    }

    fn active_slots(&self) -> Vec<LaneSlot> {
        self.lanes
            .iter()
            .enumerate()
            .filter(|(_, lane)| lane.is_some())
            .map(|(index, _)| LaneSlot {
                lane: index as u16,
                color_index: self.colors[index],
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Deterministic fake oid, e.g. `oid(3)` -> 40 hex chars ending in ...03.
    fn oid(value: u8) -> String {
        format!("{value:040x}")
    }

    fn parents(values: &[u8]) -> Vec<String> {
        values.iter().map(|value| oid(*value)).collect()
    }

    fn slot(lane: u16, color_index: u32) -> LaneSlot {
        LaneSlot { lane, color_index }
    }

    #[test]
    fn linear_history_stays_in_one_lane() {
        let mut layout = GraphLayout::new();

        let tip = layout.push(&oid(3), &parents(&[2]));
        assert_eq!(tip.lane, 0);
        assert_eq!(tip.color_index, 0);
        assert!(tip.edges.is_empty(), "mainline needs no edge");
        assert_eq!(tip.below, vec![slot(0, 0)]);

        let middle = layout.push(&oid(2), &parents(&[1]));
        assert_eq!(middle.lane, 0);
        assert_eq!(middle.color_index, 0, "the branch keeps its colour");

        let root = layout.push(&oid(1), &[]);
        assert_eq!(root.lane, 0);
        assert!(root.below.is_empty(), "root releases the lane");
        assert_eq!(layout.active_lanes(), 0);
        assert_eq!(layout.max_lanes(), 1);
    }

    #[test]
    fn merge_forks_a_second_lane_and_converges() {
        let mut layout = GraphLayout::new();

        // 4 -> 3, 2 ; 3 -> 2 ; 2 -> 1 ; 1 -> root
        let merge = layout.push(&oid(4), &parents(&[3, 2]));
        assert_eq!(merge.lane, 0);
        assert_eq!(
            merge.edges,
            vec![GraphEdge {
                from_lane: 0,
                to_lane: 1,
                is_merge: true,
                color_index: 1,
            }],
            "second parent opens lane 1"
        );
        assert_eq!(merge.below, vec![slot(0, 0), slot(1, 1)]);

        let mainline = layout.push(&oid(3), &parents(&[2]));
        assert_eq!(mainline.lane, 0);
        assert_eq!(
            mainline.edges,
            vec![GraphEdge {
                from_lane: 0,
                to_lane: 1,
                is_merge: false,
                color_index: 1,
            }],
            "mainline joins the already open lane"
        );
        assert_eq!(mainline.below, vec![slot(1, 1)]);

        let side = layout.push(&oid(2), &parents(&[1]));
        assert_eq!(side.lane, 1, "the commit lands in the lane waiting for it");
        assert_eq!(side.color_index, 1);

        let root = layout.push(&oid(1), &[]);
        assert_eq!(root.lane, 1);
        assert!(root.below.is_empty());
        assert_eq!(layout.max_lanes(), 2);
    }

    #[test]
    fn octopus_merge_opens_one_lane_per_extra_parent() {
        let mut layout = GraphLayout::new();

        let row = layout.push(&oid(9), &parents(&[8, 7, 6]));
        assert_eq!(row.lane, 0);
        assert_eq!(row.edges.len(), 2, "two extra parents, two edges");
        assert_eq!(
            row.edges
                .iter()
                .map(|edge| edge.to_lane)
                .collect::<Vec<_>>(),
            vec![1, 2]
        );
        assert_eq!(layout.active_lanes(), 3);
        assert_eq!(layout.max_lanes(), 3);
    }

    #[test]
    fn branch_joining_an_open_lane_releases_its_own() {
        let mut layout = GraphLayout::new();

        // 6 opens the mainline (lane 0 is waiting for 5); 4 is a side commit that
        // also leads into 5, so it folds back into lane 0 and gives up its lane.
        layout.push(&oid(6), &parents(&[5]));
        let side = layout.push(&oid(4), &parents(&[5]));

        assert_eq!(side.lane, 1);
        assert!(
            side.edges
                .iter()
                .any(|edge| edge.from_lane == 1 && edge.to_lane == 0),
            "the side branch has to fold back into the open mainline lane"
        );
        assert_eq!(side.below, vec![slot(0, 0)], "its own lane is released");

        let host = layout.push(&oid(5), &parents(&[3]));
        assert_eq!(host.lane, 0);
        assert!(
            host.edges.is_empty(),
            "the merge edge belongs to the joining row, not the host row"
        );
    }

    #[test]
    fn recycled_lane_gets_a_fresh_colour() {
        let mut layout = GraphLayout::new();

        // 9 -> 8, 7 ; 8 -> 6 ; 7 -> 6 ; 6 -> 5, 4
        layout.push(&oid(9), &parents(&[8, 7]));
        layout.push(&oid(8), &parents(&[6]));
        let converging = layout.push(&oid(7), &parents(&[6]));
        assert!(converging.below.iter().all(|item| item.lane == 0));

        let fork_again = layout.push(&oid(6), &parents(&[5, 4]));
        let recycled = fork_again
            .edges
            .iter()
            .find(|edge| edge.to_lane == 1)
            .expect("a second parent reuses lane 1");
        assert_eq!(
            recycled.color_index, 2,
            "a reused lane must not inherit the dead branch's colour"
        );
        assert_eq!(
            fork_again.below,
            vec![slot(0, 0), slot(1, 2)],
            "lane 0 keeps colour 0 while lane 1 is rebound to colour 2"
        );
    }

    #[test]
    fn detached_side_branch_keeps_its_lane_while_mainline_grows() {
        let mut layout = GraphLayout::new();

        // 5 merges 4 and 3; 4 -> 2 ; 3 -> 2 ; 2 -> 1 ; 1 -> root
        layout.push(&oid(5), &parents(&[4, 3]));
        let mainline = layout.push(&oid(4), &parents(&[2]));
        let side = layout.push(&oid(3), &parents(&[2]));

        assert_eq!(mainline.lane, 0);
        assert_eq!(side.lane, 1);
        assert_eq!(mainline.color_index, 0);
        assert_eq!(side.color_index, 1);
        assert!(
            side.edges
                .iter()
                .any(|edge| edge.from_lane == 1 && edge.to_lane == 0),
            "the side branch folds back into the mainline"
        );
    }

    #[test]
    fn a_snapshot_resumes_the_same_layout() {
        // 6 -> 5, 4 ; 5 -> 3 ; 4 -> 3 ; 3 -> 2 ; 2 -> root
        let steps: [(String, Vec<String>); 5] = [
            (oid(6), parents(&[5, 4])),
            (oid(5), parents(&[3])),
            (oid(4), parents(&[3])),
            (oid(3), parents(&[2])),
            (oid(2), vec![]),
        ];

        let mut whole = GraphLayout::new();
        let mut expected = Vec::new();
        for (index, (commit, parents)) in steps.iter().enumerate() {
            let row = whole.push(commit, parents);
            if index >= 2 {
                expected.push(row);
            }
        }

        // Walk the first two rows, keep the state, then continue from it.
        let mut split = GraphLayout::new();
        split.push(&steps[0].0, &steps[0].1);
        split.push(&steps[1].0, &steps[1].1);
        let snapshot = split.snapshot();

        let mut resumed = GraphLayout::restore(&snapshot);
        let mut actual = Vec::new();
        for (commit, parents) in steps.iter().skip(2) {
            actual.push(resumed.push(commit, parents));
        }

        assert_eq!(
            actual, expected,
            "resuming from a snapshot must lay out exactly like one continuous walk"
        );
        assert_eq!(resumed.max_lanes(), whole.max_lanes());
        assert_eq!(resumed.active_lanes(), whole.active_lanes());
    }

    #[test]
    fn a_snapshot_keeps_the_width_of_a_merge_it_cannot_see() {
        let mut layout = GraphLayout::new();
        // A three-parent merge widens the gutter to three lanes...
        layout.push(&oid(9), &parents(&[8, 7, 6]));
        layout.push(&oid(8), &parents(&[5]));
        layout.push(&oid(7), &parents(&[5]));
        layout.push(&oid(6), &parents(&[5]));

        let snapshot = layout.snapshot();
        let resumed = GraphLayout::restore(&snapshot);

        assert_eq!(snapshot.clone().max_lanes, 3);
        assert_eq!(
            resumed.max_lanes(),
            3,
            "the gutter must not narrow when the walk resumes below the merge"
        );
    }
}
