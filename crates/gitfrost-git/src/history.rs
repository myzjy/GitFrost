//! Commit history paging with pre-computed graph geometry.
//!
//! Read path only (git2): a topological revwalk feeds the lane layout from
//! `gitfrost-graph` one commit at a time, so every row arrives with its lane,
//! colour and edges already decided — the frontend never computes graph geometry.
//!
//! Paging contract:
//! - `offset` / `limit` are row indices, not commit counts from the tip, so the
//!   frontend can simply append pages while scrolling.
//! - The lane layout is a state machine: row *n* cannot be computed without
//!   feeding rows 0..n through it. A plain implementation is therefore O(offset)
//!   per request, and that cost is paid again on every page.
//!
//! Two things reduce that cost without changing a byte of the answer:
//!
//! 1. **A per-repository layout cache** ([`CachedWalk`]). Every row's geometry and
//!    parents are kept, plus a [`LayoutSnapshot`] of the lane state. A window that
//!    falls entirely inside the cached prefix is served with no git call at all —
//!    only the rows of the window are read from the object database, and only for
//!    their summary and author. Paging forward resumes from the snapshot instead of
//!    rebuilding the layout, and reuses the cached parents, so a skipped row costs
//!    one string allocation instead of a full commit lookup.
//! 2. **The commit-graph file**, when the repository has one, which turns each of
//!    those skipped revwalk steps into a memory-mapped lookup instead of inflating
//!    a commit object. It is maintained by [`crate::commitgraph`]; this module does
//!    nothing to benefit from it, because libgit2 consults the file itself inside
//!    `git_commit_list_parse` before falling back to the object database.
//!
//! The cache is keyed by repository path and validated against HEAD, so it is a
//! cache in the strict sense: dropping it only costs time. Changes a rewrite would
//! not invalidate (a new tag, a moved remote-tracking ref) keep the rows, and the
//! ref badges are recomputed per request because they are cheap.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, OnceLock};

use git2::{Oid, Repository, Sort};
use gitfrost_graph::{GraphLayout, GraphRow, LayoutSnapshot};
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
/// Rows walked ahead of the requested window and cached.
///
/// This number exists because of a libgit2 property that is easy to miss:
/// `git_revwalk_sorting` sets `walk->limited` for *any* non-none sort mode, and
/// `prepare_walk` then calls `limit_list`, which walks every commit reachable from
/// the pushed tips before the first row is produced (revwalk.c). A sorted revwalk
/// is therefore O(whole history) per request no matter how small the page is, so
/// re-creating one for every page costs the same fixed price over and over.
///
/// Walking a few hundred rows past the window while that prepass is already paid
/// turns four page requests into one, at the price of reading rows the user may
/// never scroll to. Measured on a 20 000-commit repository: ~115 ms of prepass per
/// request, plus ~80 us per row that has never been read before.
const PREFETCH_ROWS: usize = 600;

/// Rows kept per repository.
///
/// A row is an oid, its parents and its geometry — roughly 200 bytes, so this is
/// about 6 MB per repository. It also bounds the resume cost: a request past the
/// cap replays the walk from the tip, so a larger number buys faster deep paging
/// at a linear memory price.
const MAX_CACHED_ROWS: usize = 30_000;
/// Repositories cached at once. The application shows one repository, so two
/// leaves room for switching back and keeps the worst case near 12 MB.
const CACHE_REPOS: usize = 2;

/// One laid-out row, kept so it does not have to be recomputed.
#[derive(Debug, Clone)]
struct CachedRow {
    oid: Oid,
    parents: Box<[Oid]>,
    lane: u16,
    color_index: u32,
    below: Box<[CommitLaneSlot]>,
    edges: Box<[CommitGraphEdge]>,
    /// Widest lane count up to and including this row: monotonic, which is what
    /// the gutter width is derived from.
    max_lanes: u16,
}

impl CachedRow {
    fn new(oid: Oid, parents: &[Oid], row: &GraphRow, max_lanes: u16) -> Self {
        Self {
            oid,
            parents: parents.into(),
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
            max_lanes,
        }
    }
}

/// The walked prefix of one repository's history at one HEAD.
struct CachedWalk {
    head: Oid,
    rows: Vec<CachedRow>,
    /// Lane state after the last cached row.
    layout: LayoutSnapshot,
    max_lanes: u16,
    /// Another commit follows the last cached row.
    ///
    /// Kept instead of "the walk reached the root" because the row cap can stop
    /// caching in the middle of the history: from the cache's point of view more
    /// rows follow even when the walk itself was finished.
    has_more: bool,
}

static CACHE: OnceLock<Mutex<HashMap<PathBuf, CachedWalk>>> = OnceLock::new();

fn cache() -> &'static Mutex<HashMap<PathBuf, CachedWalk>> {
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// The cache holds data derived from the repository, so one panicking request must
/// not take it down for every later one.
fn lock_cache() -> MutexGuard<'static, HashMap<PathBuf, CachedWalk>> {
    cache()
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
}

/// One page of history, newest first.
pub fn history_page(path: &Path, offset: usize, limit: usize) -> IpcResult<CommitPage> {
    page(path, offset, limit, PREFETCH_ROWS)
}

/// [`history_page`] with the look-ahead length as a parameter.
///
/// The prefetch is what keeps a plain every-page-a-request client fast, and it also
/// decides whether a request resumes a cached prefix or is served from it outright.
/// Tests set it to zero to force the resume path on a fixture small enough to be
/// readable.
fn page(
    path: &Path,
    offset: usize,
    limit: usize,
    prefetch: usize,
) -> IpcResult<CommitPage> {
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
        return Ok(empty_page());
    };

    let decorations = decorations(&repo);
    let key = repo.path().to_path_buf();

    if let Some(entry) = take_cached(&key, head) {
        // Any window that fits inside the cached prefix needs no walk: the prefix
        // also remembers whether a row follows it, which is the one thing the rows
        // themselves cannot say.
        let end = offset.saturating_add(limit);

        if end <= entry.rows.len() {
            let window = entry.rows[offset..end].to_vec();
            let max_lanes = window.last().map_or(entry.max_lanes, |row| row.max_lanes);
            let commits = window
                .iter()
                .map(|row| row_node(&repo, row, &decorations, head))
                .collect::<IpcResult<Vec<_>>>()?;
            let has_more = end < entry.rows.len() || entry.has_more;

            store_cached(key, entry);
            note_hit();
            return Ok(CommitPage {
                next_offset: offset + commits.len(),
                max_lanes,
                commits,
                has_more,
                head: Some(head.to_string()),
            });
        }

        return walk(&repo, head, key, offset, limit, prefetch, &decorations, Some(entry));
    }

    walk(&repo, head, key, offset, limit, prefetch, &decorations, None)
}

fn empty_page() -> CommitPage {
    CommitPage {
        commits: Vec::new(),
        has_more: false,
        next_offset: 0,
        max_lanes: 0,
        head: None,
    }
}

/// Walks the history, reusing a cached prefix when it still matches.
fn walk(
    repo: &Repository,
    head: Oid,
    key: PathBuf,
    offset: usize,
    limit: usize,
    prefetch: usize,
    decorations: &HashMap<String, Vec<CommitRef>>,
    prefix: Option<CachedWalk>,
) -> IpcResult<CommitPage> {
    if let Some(page) = walk_once(repo, head, &key, offset, limit, prefetch, decorations, prefix)? {
        return Ok(page);
    }

    // The cached prefix no longer describes this repository's history. That takes
    // `git replace` or grafts — HEAD alone does not catch those — and the answer is
    // to walk again from the tip rather than to serve rows that never existed.
    walk_once(repo, head, &key, offset, limit, prefetch, decorations, None)?
        .ok_or_else(|| IpcError::new(ErrCode::Internal, "the history walk produced no page"))
}

/// One walk. `None` means the cached prefix disagreed with the repository.
fn walk_once(
    repo: &Repository,
    head: Oid,
    key: &Path,
    offset: usize,
    limit: usize,
    prefetch: usize,
    decorations: &HashMap<String, Vec<CommitRef>>,
    prefix: Option<CachedWalk>,
) -> IpcResult<Option<CommitPage>> {
    let mut revwalk = repo.revwalk().map_err(internal)?;
    // Topological order is a hard requirement of the lane algorithm: a commit must
    // be laid out before any of its parents.
    revwalk.set_sorting(Sort::TOPOLOGICAL).map_err(internal)?;
    revwalk.push_head().map_err(internal)?;

    let (mut layout, mut rows) = match prefix {
        Some(entry) => {
            note_resume();
            (GraphLayout::restore(&entry.layout), entry.rows)
        }
        None => (GraphLayout::new(), Vec::new()),
    };
    let resumed = rows.len();

    let window_end = offset.saturating_add(limit);
    let prefetch_end = window_end.saturating_add(prefetch);

    let mut commits: Vec<CommitNode> = Vec::with_capacity(limit);
    let mut walked = 0usize;
    let mut has_more = false;

    while let Some(item) = revwalk.next() {
        let oid = item.map_err(internal)?;

        if walked < resumed {
            // The restored snapshot already sits *after* this row, so replaying it
            // would advance the lane state twice and conjure a lane nobody uses.
            // The row is only checked — a prefix that no longer matches the real
            // walk (git replace, grafts) cannot be trusted for anything.
            let cached = &rows[walked];
            if cached.oid != oid {
                return Ok(None);
            }

            if walked >= offset && commits.len() < limit {
                commits.push(row_node(repo, cached, decorations, head)?);
            }
        } else {
            let commit = repo.find_commit(oid).map_err(internal)?;
            let parent_oids: Vec<Oid> = commit.parent_ids().collect();
            let parent_hex: Vec<String> = parent_oids.iter().map(ToString::to_string).collect();
            let row = layout.push(&oid.to_string(), &parent_hex);
            let cached = CachedRow::new(oid, &parent_oids, &row, layout.max_lanes());

            if walked >= offset && commits.len() < limit {
                commits.push(to_node(&commit, &parent_hex, &cached, decorations, head));
            }
            if rows.len() < MAX_CACHED_ROWS {
                rows.push(cached);
            }
        }

        walked += 1;
        // Stop once the window is complete and the look-ahead is either walked or
        // refused by the row cap. One extra step decides `has_more` so the UI can
        // tell "last page" from "next page" without paying for another prepass.
        if commits.len() == limit && (walked >= prefetch_end || rows.len() >= MAX_CACHED_ROWS) {
            has_more = revwalk.next().is_some();
            break;
        }
    }

    // A row walked past the window is proof that the next page exists, whether the
    // loop stopped on the look-ahead boundary or ran out of history further down.
    if walked > window_end {
        has_more = true;
    }

    let page = CommitPage {
        next_offset: offset + commits.len(),
        max_lanes: layout.max_lanes(),
        commits,
        has_more,
        head: Some(head.to_string()),
    };

    if !rows.is_empty() {
        store_cached(
            key.to_path_buf(),
            CachedWalk {
                head,
                // Either the walk saw a commit it did not cache, or the page ended
                // before the history did.
                has_more: has_more || walked > rows.len(),
                max_lanes: layout.max_lanes(),
                layout: layout.snapshot(),
                rows,
            },
        );
    }

    Ok(Some(page))
}

/// Takes the cached walk for this repository, keeping it only if it still
/// describes `head`. A stale entry is dropped on the way out.
fn take_cached(key: &Path, head: Oid) -> Option<CachedWalk> {
    let entry = lock_cache().remove(key)?;
    if entry.head == head { Some(entry) } else { None }
}

fn store_cached(key: PathBuf, walk: CachedWalk) {
    let mut store = lock_cache();
    if store.len() >= CACHE_REPOS && !store.contains_key(&key) {
        store.clear();
    }
    store.insert(key, walk);
}

/// Test hook: drops every cached walk so a scenario can be replayed cold.
#[cfg(test)]
fn reset_cache() {
    lock_cache().clear();
}

/// Test hook: how many pages were served without touching git.
#[cfg(test)]
fn cache_hits() -> usize {
    CACHE_HITS.load(std::sync::atomic::Ordering::Relaxed)
}

/// Test hook: how many walks resumed from a cached prefix.
#[cfg(test)]
fn cache_resumes() -> usize {
    CACHE_RESUMES.load(std::sync::atomic::Ordering::Relaxed)
}

#[cfg(test)]
static CACHE_HITS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
#[cfg(test)]
static CACHE_RESUMES: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

#[cfg(test)]
fn note_hit() {
    CACHE_HITS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}

#[cfg(not(test))]
fn note_hit() {}

#[cfg(test)]
fn note_resume() {
    CACHE_RESUMES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}

#[cfg(not(test))]
fn note_resume() {}

/// Resolved HEAD oid; `None` when HEAD is unborn or unreadable.
fn head_oid(repo: &Repository) -> Option<Oid> {
    repo.head().ok().and_then(|head| head.target())
}

/// Builds a row from the cache: only what is not cached (summary, author, badges)
/// needs a lookup, and only for the rows actually returned.
fn row_node(
    repo: &Repository,
    row: &CachedRow,
    decorations: &HashMap<String, Vec<CommitRef>>,
    head: Oid,
) -> IpcResult<CommitNode> {
    let commit = repo.find_commit(row.oid).map_err(internal)?;
    let parents: Vec<String> = row.parents.iter().map(ToString::to_string).collect();
    Ok(to_node(&commit, &parents, row, decorations, head))
}

fn to_node(
    commit: &git2::Commit<'_>,
    parents: &[String],
    row: &CachedRow,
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
        below: row.below.to_vec(),
        edges: row.edges.to_vec(),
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
    use std::sync::{Mutex as TestMutex, MutexGuard, OnceLock};

    use super::*;

    fn temp_repo(tag: &str) -> PathBuf {
        let mut path = std::env::temp_dir();
        path.push(format!("gitfrost-history-{}-{}", tag, std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("failed to create temp dir");
        Repository::init(&path).expect("init failed");
        path
    }

    /// The cache is process-wide, so a test that inspects it has to run alone.
    /// Tests that only check page contents do not take this lock.
    fn serial() -> MutexGuard<'static, ()> {
        static LOCK: OnceLock<TestMutex<()>> = OnceLock::new();
        let guard = LOCK
            .get_or_init(|| TestMutex::new(()))
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        reset_cache();
        guard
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

    /// Linear history of `count` commits, oldest first.
    fn linear(dir: &Path, count: usize) -> Vec<Oid> {
        let mut history: Vec<Oid> = Vec::new();
        for index in 0..count {
            let oid = match history.last().copied() {
                Some(parent) => commit(dir, &format!("commit {index}"), &[parent]),
                None => commit(dir, &format!("commit {index}"), &[]),
            };
            history.push(oid);
        }
        history
    }

    fn oid_list(page: &CommitPage) -> Vec<String> {
        page.commits.iter().map(|row| row.oid.clone()).collect()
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

    #[test]
    fn a_repeated_page_is_served_without_walking() {
        let _serial = serial();
        let dir = temp_repo("warm");
        let history = linear(&dir, 6);
        set_tip(&dir, *history.last().expect("history is not empty"));

        let first = history_page(&dir, 0, 3).expect("page failed");
        let hits = cache_hits();
        let second = history_page(&dir, 0, 3).expect("page failed");

        assert_eq!(oid_list(&first), oid_list(&second));
        assert_eq!(first.max_lanes, second.max_lanes);
        assert!(first.has_more && second.has_more);
        assert_eq!(
            cache_hits(),
            hits + 1,
            "a window inside the cached prefix must not walk the history again"
        );
    }

    #[test]
    fn appending_matches_a_cold_walk() {
        let _serial = serial();
        let dir = temp_repo("append");
        let history = linear(&dir, 9);
        set_tip(&dir, *history.last().expect("history is not empty"));

        // Warm a two-row prefix, then page forward from it: the second request
        // resumes from the cached layout instead of rebuilding it.
        // `prefetch = 0` so the first request caches exactly the two rows it
        // returned; with the normal look-ahead the whole fixture would already be
        // cached and this would exercise the fast path instead.
        let warm = page(&dir, 0, 2, 0).expect("page failed");
        let resumes = cache_resumes();
        let appended = page(&dir, 2, 3, 0).expect("page failed");
        assert!(
            cache_resumes() > resumes,
            "paging forward should resume from the cached prefix"
        );
        assert_eq!(appended.next_offset, 5);
        assert!(appended.has_more);

        // The same window with no cache at all: resume-and-replay has to produce
        // the same rows.
        reset_cache();
        let cold = page(&dir, 2, 3, 0).expect("page failed");
        assert_eq!(oid_list(&appended), oid_list(&cold));
        assert_eq!(appended.max_lanes, cold.max_lanes);
        assert_eq!(appended.next_offset, cold.next_offset);
        assert_eq!(appended.has_more, cold.has_more);
        for (warm_row, cold_row) in appended.commits.iter().zip(&cold.commits) {
            assert_eq!(warm_row.lane, cold_row.lane);
            assert_eq!(warm_row.color_index, cold_row.color_index);
            assert_eq!(warm_row.below, cold_row.below);
            assert_eq!(warm_row.edges, cold_row.edges);
            assert_eq!(warm_row.parents, cold_row.parents);
            assert_eq!(warm_row.summary, cold_row.summary);
        }

        // The joined pages are the same as one request for the whole range.
        let whole = page(&dir, 0, 5, 0).expect("page failed");
        let mut joined = oid_list(&warm);
        joined.extend(oid_list(&appended));
        assert_eq!(joined, oid_list(&whole));
    }

    #[test]
    fn paging_a_merged_history_one_row_at_a_time_matches_one_walk() {
        let _serial = serial();
        let dir = temp_repo("merged-pages");
        // root <- a <- merge <- c <- tip, and root <- b <- merge, a <- side <- tip
        let root = commit(&dir, "root", &[]);
        let a = commit(&dir, "a", &[root]);
        let b = commit(&dir, "b", &[root]);
        let merge = commit(&dir, "merge", &[a, b]);
        let c = commit(&dir, "c", &[merge]);
        let side = commit(&dir, "side", &[a]);
        let tip = commit(&dir, "tip", &[c, side]);
        set_tip(&dir, tip);

        // Every request after the first resumes from the prefix, so the lane state
        // is restored and continued six times in a row.
        let mut page_rows = Vec::new();
        for offset in 0..7 {
            let page = page(&dir, offset, 1, 0).expect("page failed");
            assert_eq!(page.commits.len(), 1, "row {offset} should exist");
            page_rows.extend(page.commits);
        }

        reset_cache();
        let whole = page(&dir, 0, 20, 0).expect("page failed");
        assert_eq!(whole.commits.len(), 7);
        assert!(!whole.has_more);

        for (index, (paged, cold)) in page_rows.iter().zip(&whole.commits).enumerate() {
            assert_eq!(paged.oid, cold.oid, "row {index} is a different commit");
            assert_eq!(paged.lane, cold.lane, "row {index} lane");
            assert_eq!(paged.color_index, cold.color_index, "row {index} colour");
            assert_eq!(paged.below, cold.below, "row {index} open lanes");
            assert_eq!(paged.edges, cold.edges, "row {index} edges");
        }
        // The merge really does fork: otherwise this test proves nothing.
        assert_eq!(whole.max_lanes, 2);
    }

    #[test]
    fn the_look_ahead_serves_the_next_page_from_memory() {
        let _serial = serial();
        let dir = temp_repo("prefetch");
        let history = linear(&dir, 9);
        set_tip(&dir, *history.last().expect("history is not empty"));

        let first = history_page(&dir, 0, 2).expect("page failed");
        assert!(first.has_more);
        let hits = cache_hits();

        // The look-ahead cached rows 2..8 as well, so asking for the next page is a
        // cache hit rather than another revwalk (and another whole-history prepass).
        let next = history_page(&dir, 2, 3).expect("page failed");
        assert_eq!(cache_hits(), hits + 1);
        assert_eq!(
            oid_list(&next),
            vec![
                history[6].to_string(),
                history[5].to_string(),
                history[4].to_string()
            ]
        );
        assert!(next.has_more);
    }

    #[test]
    fn moving_head_drops_the_stale_prefix() {
        let _serial = serial();
        let dir = temp_repo("moved");
        let history = linear(&dir, 5);
        set_tip(&dir, *history.last().expect("history is not empty"));

        let before = history_page(&dir, 0, 2).expect("page failed");
        assert_eq!(before.commits[0].oid, history[4].to_string());

        // A commit that is not a descendant: the graph reachable from HEAD has
        // nothing to do with the cached one.
        let side = commit(&dir, "side", &[history[1]]);
        set_tip(&dir, side);

        let after = history_page(&dir, 0, 2).expect("page failed");
        assert_eq!(after.commits[0].oid, side.to_string());
        assert_eq!(
            after.commits[1].oid,
            history[1].to_string(),
            "the new HEAD's history must be walked, not the cached one"
        );
    }

    #[test]
    fn a_new_ref_keeps_the_cached_rows() {
        let _serial = serial();
        let dir = temp_repo("refs");
        let history = linear(&dir, 4);
        set_tip(&dir, *history.last().expect("history is not empty"));

        let before = history_page(&dir, 0, 4).expect("page failed");
        let hits = cache_hits();

        {
            let repo = Repository::open(&dir).expect("open failed");
            let tagged = repo.find_commit(history[0]).expect("find_commit failed");
            repo.tag_lightweight("v0", tagged.as_object(), false)
                .expect("tag failed");
        }

        let after = history_page(&dir, 0, 4).expect("page failed");
        assert_eq!(
            cache_hits(),
            hits + 1,
            "adding a ref does not change the geometry, so the rows stay cached"
        );
        assert_eq!(oid_list(&before), oid_list(&after));

        let root = after
            .commits
            .iter()
            .find(|row| row.oid == history[0].to_string())
            .expect("root row missing");
        assert_eq!(
            root.refs.len(),
            1,
            "badges are recomputed per request, not taken from the cache"
        );
        assert_eq!(root.refs[0].kind, CommitRefKind::Tag);
    }

    #[test]
    fn the_last_page_reports_no_more_rows() {
        let _serial = serial();
        let dir = temp_repo("tail");
        let history = linear(&dir, 4);
        set_tip(&dir, *history.last().expect("history is not empty"));

        // Walking the whole history marks the prefix complete, so a page ending on
        // the last row can answer "no more" without walking again.
        let whole = history_page(&dir, 0, 4).expect("page failed");
        assert!(!whole.has_more);

        let hits = cache_hits();
        let tail = history_page(&dir, 3, 1).expect("page failed");
        assert_eq!(tail.commits.len(), 1);
        assert!(!tail.has_more);
        assert_eq!(tail.next_offset, 4);
        assert_eq!(cache_hits(), hits + 1, "served from the complete prefix");

        // A page that stops before the end still says there is more.
        let head = history_page(&dir, 0, 1).expect("page failed");
        assert!(head.has_more);
    }

    #[test]
    fn a_deep_offset_past_the_prefix_still_lands_on_the_right_rows() {
        let _serial = serial();
        let dir = temp_repo("deep");
        let history = linear(&dir, 8);
        set_tip(&dir, *history.last().expect("history is not empty"));

        history_page(&dir, 0, 2).expect("page failed");
        let deep = history_page(&dir, 5, 2).expect("page failed");

        assert_eq!(
            oid_list(&deep),
            vec![history[2].to_string(), history[1].to_string()]
        );
        assert!(deep.has_more);

        // And the cache now covers the deeper prefix, so the same window is free.
        let hits = cache_hits();
        let again = history_page(&dir, 5, 2).expect("page failed");
        assert_eq!(oid_list(&again), oid_list(&deep));
        assert_eq!(cache_hits(), hits + 1);
    }
}
