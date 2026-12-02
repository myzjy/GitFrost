//! Commit history paging with pre-computed graph geometry.
//!
//! Read path only (git2): a topological revwalk feeds the lane layout from
//! `gitfrost-graph` one commit at a time, so every row arrives with its lane,
//! colour and edges already decided — the frontend never computes graph geometry.
//!
//! Paging contract:
//! - `offset` / `limit` are row indices, not commit counts from the tip, so the
//!   frontend can simply append pages while scrolling.
//! - The layout state is replayed from HEAD for every request. That keeps the
//!   backend stateless (no per-repository session to invalidate after a fetch or
//!   a rebase) at the cost of O(offset) work for deep jumps; the P1
//!   `commit-graph` task is where this gets replaced.
//! - Commits are only parsed inside the requested window, but skipped rows still
//!   need their parents, otherwise the lane state would drift.

use std::collections::HashMap;
use std::path::Path;

use git2::{Oid, Repository, Sort};
use gitfrost_graph::{GraphLayout, GraphRow};
use gitfrost_ipc::{
    CommitGraphEdge, CommitLaneSlot, CommitNode, CommitPage, CommitRef, CommitRefKind, ErrCode,
    IpcError, IpcResult,
};

use crate::{discover, short_oid};

/// Upper bound for one page: keeps the IPC payload comfortably inside a single
/// structured-clone message.
const MAX_PAGE: usize = 500;
/// Page size used when the caller passes 0.
const DEFAULT_PAGE: usize = 200;
/// Badges per row. Beyond four they start competing with the subject line.
const MAX_REFS: usize = 4;

/// One page of history, newest first.
pub fn history_page(path: &Path, offset: usize, limit: usize) -> IpcResult<CommitPage> {
    let repo = discover(path)?;
    let head = head_oid(&repo);
    let limit = if limit == 0 {
        DEFAULT_PAGE
    } else {
        limit.min(MAX_PAGE)
    };

    // Empty repository, or HEAD points at a branch that has no commit yet: there
    // is no history to walk and `push_head` would fail.
    let Some(head) = head else {
        return Ok(CommitPage {
            commits: Vec::new(),
            has_more: false,
            next_offset: 0,
            max_lanes: 0,
            head: None,
        });
    };

    let mut revwalk = repo.revwalk().map_err(internal)?;
    // Topological order is a hard requirement of the lane algorithm: a commit
    // must be laid out before any of its parents.
    revwalk.set_sorting(Sort::TOPOLOGICAL).map_err(internal)?;
    revwalk.push_head().map_err(internal)?;

    let decorations = decorations(&repo);
    let mut layout = GraphLayout::new();
    let mut commits: Vec<CommitNode> = Vec::with_capacity(limit);
    let mut walked = 0usize;
    let mut has_more = false;

    while let Some(item) = revwalk.next() {
        let oid = item.map_err(internal)?;
        let commit = repo.find_commit(oid).map_err(internal)?;
        let parents: Vec<String> = commit.parent_ids().map(|id| id.to_string()).collect();
        let row = layout.push(&oid.to_string(), &parents);

        if walked >= offset && commits.len() < limit {
            commits.push(to_node(&commit, &parents, &row, &decorations, head));
        }
        walked += 1;

        if commits.len() == limit {
            // One extra step tells the UI whether the next page exists without
            // paying for a full walk.
            has_more = revwalk.next().is_some();
            break;
        }
    }

    Ok(CommitPage {
        next_offset: offset + commits.len(),
        max_lanes: layout.max_lanes(),
        commits,
        has_more,
        head: Some(head.to_string()),
    })
}

/// Resolved HEAD oid; `None` when HEAD is unborn or unreadable.
fn head_oid(repo: &Repository) -> Option<Oid> {
    repo.head().ok().and_then(|head| head.target())
}

fn to_node(
    commit: &git2::Commit<'_>,
    parents: &[String],
    row: &GraphRow,
    decorations: &HashMap<String, Vec<CommitRef>>,
    head: Oid,
) -> CommitNode {
    let author = commit.author();
    let oid = commit.id().to_string();

    CommitNode {
        short_oid: short_oid(commit.id()),
        // git2 0.21: summary() -> Result<Option<&str>, Error>
        summary: commit
            .summary()
            .ok()
            .flatten()
            .unwrap_or_default()
            .to_string(),
        author_name: author.name().unwrap_or_default().to_string(),
        author_email: author.email().unwrap_or_default().to_string(),
        author_time: commit.time().seconds(),
        parents: parents.to_vec(),
        lane: row.lane,
        color_index: row.color_index,
        below: row
            .below
            .iter()
            .map(|slot| CommitLaneSlot {
                lane: slot.lane,
                color_index: slot.color_index,
            })
            .collect(),
        edges: row
            .edges
            .iter()
            .map(|edge| CommitGraphEdge {
                from_lane: edge.from_lane,
                to_lane: edge.to_lane,
                is_merge: edge.is_merge,
                color_index: edge.color_index,
            })
            .collect(),
        refs: decorations.get(&oid).cloned().unwrap_or_default(),
        is_head: commit.id() == head,
        oid,
    }
}

/// Builds oid -> badges, ordered local branch, tag, remote.
///
/// `git log --decorate` ordering: a row is more useful when it shows the branch
/// than when it shows the remote-tracking line, so the limited slots go to local
/// branches first.
fn decorations(repo: &Repository) -> HashMap<String, Vec<CommitRef>> {
    let mut map: HashMap<String, Vec<CommitRef>> = HashMap::new();
    let Ok(references) = repo.references() else {
        return map;
    };

    let mut pending: Vec<(u8, CommitRef, Oid)> = Vec::new();
    for reference in references.flatten() {
        // git2 0.21: name() -> Result<&str, Error> (non-UTF-8 ref names are
        // rejected instead of being returned as None)
        let Ok(name) = reference.name() else {
            continue;
        };

        let (kind, short, priority) = if let Some(rest) = name.strip_prefix("refs/heads/") {
            (CommitRefKind::Branch, rest, 0u8)
        } else if let Some(rest) = name.strip_prefix("refs/tags/") {
            (CommitRefKind::Tag, rest, 1)
        } else if let Some(rest) = name.strip_prefix("refs/remotes/") {
            // `origin/HEAD` is a symbolic alias, not a real line of history.
            if rest.ends_with("/HEAD") {
                continue;
            }
            (CommitRefKind::Remote, rest, 2)
        } else {
            continue;
        };

        let Ok(commit) = reference.peel_to_commit() else {
            continue;
        };
        pending.push((
            priority,
            CommitRef {
                name: short.to_string(),
                kind,
            },
            commit.id(),
        ));
    }

    pending.sort_by_key(|(priority, _, _)| *priority);
    for (_, badge, oid) in pending {
        let slots = map.entry(oid.to_string()).or_default();
        if slots.len() < MAX_REFS {
            slots.push(badge);
        }
    }

    map
}

fn internal(err: git2::Error) -> IpcError {
    IpcError::new(ErrCode::Internal, err.message().to_string())
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::{Path, PathBuf};

    use super::*;

    fn temp_repo(tag: &str) -> PathBuf {
        let mut path = std::env::temp_dir();
        path.push(format!("gitfrost-history-{}-{}", tag, std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("failed to create temp dir");
        Repository::init(&path).expect("init failed");
        path
    }

    /// Creates an empty-tree commit with the given parents.
    /// Commits are content-free on purpose: the graph module only cares about
    /// topology, and an empty tree keeps the fixtures tiny.
    ///
    /// The ref is deliberately not updated here: libgit2 refuses to move HEAD
    /// onto a commit whose first parent is not the current tip, which is exactly
    /// what a branch fixture does. Call [`set_tip`] once the DAG is complete.
    fn commit(dir: &Path, message: &str, parents: &[Oid]) -> Oid {
        let repo = Repository::open(dir).expect("open failed");
        let mut index = repo.index().expect("index failed");
        let tree_id = index.write_tree().expect("write_tree failed");
        let tree = repo.find_tree(tree_id).expect("find_tree failed");

        let sig =
            git2::Signature::now("gitfrost", "test@gitfrost.local").expect("signature failed");
        let parent_commits: Vec<git2::Commit> = parents
            .iter()
            .map(|oid| repo.find_commit(*oid).expect("find_commit failed"))
            .collect();
        let parent_refs: Vec<&git2::Commit> = parent_commits.iter().collect();

        repo.commit(None, &sig, &sig, message, &tree, &parent_refs)
            .expect("commit failed")
    }

    /// Points `main` and HEAD at `oid`, so the history walk starts from the
    /// fixture's tip.
    fn set_tip(dir: &Path, oid: Oid) {
        let repo = Repository::open(dir).expect("open failed");
        repo.reference("refs/heads/main", oid, true, "test fixture")
            .expect("failed to create the branch ref");
        repo.set_head("refs/heads/main")
            .expect("failed to point HEAD at the fixture branch");
    }

    #[test]
    fn empty_repository_returns_an_empty_page() {
        let dir = temp_repo("empty");
        let page = history_page(&dir, 0, 10).expect("page failed");

        assert!(page.commits.is_empty());
        assert!(!page.has_more);
        assert_eq!(page.next_offset, 0);
        assert_eq!(page.head, None);
    }

    #[test]
    fn pages_a_linear_history() {
        let dir = temp_repo("linear");
        let first = commit(&dir, "first", &[]);
        let second = commit(&dir, "second", &[first]);
        let third = commit(&dir, "third", &[second]);
        set_tip(&dir, third);

        let page = history_page(&dir, 0, 2).expect("page failed");
        assert_eq!(page.commits.len(), 2);
        assert_eq!(page.commits[0].oid, third.to_string());
        assert_eq!(page.commits[1].oid, second.to_string());
        assert!(page.has_more);
        assert_eq!(page.next_offset, 2);
        assert_eq!(page.head, Some(third.to_string()));
        assert!(page.commits[0].is_head, "the tip is HEAD");
        assert!(!page.commits[1].is_head);
        assert_eq!(page.commits[0].lane, 0);
        assert_eq!(page.commits[0].color_index, 0);
        assert_eq!(page.commits[0].below.len(), 1);
        assert!(page.commits[0].edges.is_empty(), "mainline needs no edge");
        assert_eq!(page.max_lanes, 1);

        let rest = history_page(&dir, 2, 2).expect("page failed");
        assert_eq!(rest.commits.len(), 1);
        assert_eq!(rest.commits[0].oid, first.to_string());
        assert!(!rest.has_more, "the root commit is the end of history");
        assert!(rest.commits[0].below.is_empty());
    }

    #[test]
    fn lays_out_a_merge_as_two_lanes() {
        let dir = temp_repo("merge");
        let root = commit(&dir, "root", &[]);
        let main = commit(&dir, "main", &[root]);
        let side = commit(&dir, "side", &[root]);
        let merge = commit(&dir, "merge", &[main, side]);
        set_tip(&dir, merge);

        let page = history_page(&dir, 0, 10).expect("page failed");
        assert_eq!(page.commits.len(), 4);
        assert_eq!(page.max_lanes, 2);

        let row = &page.commits[0];
        assert_eq!(row.oid, merge.to_string());
        assert_eq!(row.parents.len(), 2);
        assert_eq!(row.edges.len(), 1, "the second parent opens a lane");
        assert!(row.edges[0].is_merge);
        assert_eq!(row.edges[0].to_lane, 1);
        assert_eq!(row.below.len(), 2, "both lanes stay open below the merge");

        // Every commit appears exactly once, oldest last.
        let order: Vec<String> = page.commits.iter().map(|row| row.oid.clone()).collect();
        assert_eq!(order.len(), 4);
        assert_eq!(order[3], root.to_string());
    }

    #[test]
    fn decorates_rows_with_branch_and_head() {
        let dir = temp_repo("decorations");
        let root = commit(&dir, "root", &[]);
        let tip = commit(&dir, "tip", &[root]);
        set_tip(&dir, tip);

        {
            let repo = Repository::open(&dir).expect("open failed");
            let root_commit = repo.find_commit(root).expect("find_commit failed");
            repo.branch("feat/graph", &root_commit, false)
                .expect("branch failed");
        }

        let page = history_page(&dir, 0, 10).expect("page failed");
        let head_row = page
            .commits
            .iter()
            .find(|row| row.oid == tip.to_string())
            .expect("tip row missing");
        assert!(head_row.is_head);

        let root_row = page
            .commits
            .iter()
            .find(|row| row.oid == root.to_string())
            .expect("root row missing");
        assert_eq!(root_row.refs.len(), 1);
        assert_eq!(root_row.refs[0].name, "feat/graph");
        assert_eq!(root_row.refs[0].kind, CommitRefKind::Branch);
    }

    #[test]
    fn offset_beyond_the_end_yields_no_rows() {
        let dir = temp_repo("beyond");
        let root = commit(&dir, "root", &[]);
        let tip = commit(&dir, "tip", &[root]);
        set_tip(&dir, tip);

        let page = history_page(&dir, 99, 10).expect("page failed");
        assert!(page.commits.is_empty());
        assert!(!page.has_more);
        assert_eq!(page.next_offset, 99);
    }

    #[test]
    fn page_size_is_clamped() {
        let dir = temp_repo("clamp");
        let root = commit(&dir, "root", &[]);
        let tip = commit(&dir, "tip", &[root]);
        set_tip(&dir, tip);

        // 0 means "use the default", huge values are capped instead of allocating
        // an unbounded payload.
        let page = history_page(&dir, 0, 0).expect("page failed");
        assert_eq!(page.commits.len(), 2);
        let page = history_page(&dir, 0, usize::MAX).expect("page failed");
        assert_eq!(page.commits.len(), 2);
    }
}
