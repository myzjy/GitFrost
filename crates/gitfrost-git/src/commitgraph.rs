//! Commit-graph maintenance.
//!
//! A commit-graph file lets a history walk read a commit's parents and timestamp
//! from one memory-mapped index instead of inflating every commit object, which
//! is the difference between a deep page taking milliseconds and taking seconds.
//! libgit2 uses the file by itself — `git_commit_list_parse` tries the graph
//! first and only falls back to the object database on a miss — so there is no
//! API to call: the work here is making the right file exist and reporting what
//! is on disk.
//!
//! Two facts shape the whole module, both verified against the vendored sources:
//!
//! - **libgit2 reads exactly one path**: `<objects>/info/commit-graph`
//!   (`commit_graph.c`, `git_str_joinpath(&cgraph->filename, objects_dir,
//!   "info/commit-graph")`). It has no notion of the split layout
//!   (`info/commit-graphs/commit-graph-chain`) that `git gc` writes, so a
//!   repository maintained only by `git gc` gets no acceleration at all. Telling
//!   those two cases apart is the main thing the status report is for.
//! - **Writing is a write path**, so it goes through the git CLI like every other
//!   write in this crate, and it is the plain `--reachable` form: the single-file
//!   layout is the one libgit2 can read. A split chain left over from `git gc` is
//!   not an obstacle — `git commit-graph write --reachable` writes the single
//!   file next to it and `git commit-graph verify` stays happy with both present
//!   (measured, not assumed).

use std::fs;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use gitfrost_ipc::{CommitGraphStatus, ErrCode, IpcError, IpcResult};

use crate::branch::repo_root;
use crate::cli::{ensure_write_ready, failure_of, run_git_allow_failure};

/// File magic at the start of every commit-graph file.
const SIGNATURE: &[u8; 4] = b"CGPH";
/// Signature, version, hash version, chunk count, base graph count.
const HEADER_LEN: usize = 8;
/// One chunk table entry: four bytes of id, eight bytes of offset.
const CHUNK_RECORD_LEN: usize = 12;
/// Chunk holding the 256-entry cumulative oid histogram.
const OID_FANOUT_CHUNK: &[u8; 4] = b"OIDF";
/// 256 big-endian counters.
const OID_FANOUT_LEN: usize = 256 * 4;

/// Reports what is on disk for this repository.
///
/// Read-only and side-effect free: a repository without a graph is a normal
/// repository, so the absence of the file is a field, not an error.
pub fn commit_graph_status(path: &Path) -> IpcResult<CommitGraphStatus> {
    let repo = crate::discover(path)?;
    Ok(read_status(&objects_dir(&repo)))
}

/// Writes a single-file commit-graph covering every ref and reports the result.
///
/// `--reachable` starts at all refs rather than at HEAD only: a graph that misses
/// the side branches makes the walks *over* those branches fall back to the object
/// database, and the cost of covering them once is paid here, where the user
/// explicitly asked for it.
pub fn write_commit_graph(path: &Path) -> IpcResult<CommitGraphStatus> {
    ensure_write_ready()?;
    let repo = crate::discover(path)?;
    let cwd = repo_root(path)?;

    // `--no-progress` keeps stderr empty on a slow repository: progress output
    // would arrive here as one unsplit line, not as something the UI can show.
    let run = run_git_allow_failure(
        &cwd,
        &["commit-graph", "write", "--reachable", "--no-progress"],
    )?;
    if !run.success {
        return Err(failure_of(&run));
    }

    // Re-read from disk instead of describing the command: the size and the
    // covered count are what the user is being shown.
    let status = read_status(&objects_dir(&repo));
    if status.problem.is_some() {
        return Err(IpcError::new(
            ErrCode::Internal,
            status
                .problem
                .clone()
                .unwrap_or_else(|| "the commit-graph file could not be read back".to_string()),
        )
        .with_hint("git wrote the file but it does not parse; run git commit-graph verify"));
    }
    Ok(status)
}

/// `<common-dir>/objects`, which is the shared object store for linked worktrees.
fn objects_dir(repo: &git2::Repository) -> PathBuf {
    repo.commondir().join("objects")
}

fn read_status(objects: &Path) -> CommitGraphStatus {
    let info = objects.join("info");
    let single = info.join("commit-graph");
    let chain = info
        .join("commit-graphs")
        .join("commit-graph-chain");

    let mut status = CommitGraphStatus {
        present: false,
        split_chain: chain.is_file(),
        commits: 0,
        size_bytes: 0,
        written_at: None,
        problem: None,
    };

    // `is_file` rather than `metadata().is_ok()`: a directory of that name must
    // not be reported as a usable graph.
    if !single.is_file() {
        return status;
    }
    status.present = true;

    if let Ok(meta) = fs::metadata(&single) {
        status.size_bytes = meta.len();
        status.written_at = meta
            .modified()
            .ok()
            .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
            .map(|delta| delta.as_secs() as i64);
    }

    match covered_commits(&single) {
        Ok(count) => status.commits = count,
        // A file that exists but does not parse is worse than no file: libgit2
        // refuses to open it and silently walks the slow path. Say so.
        Err(problem) => status.problem = Some(problem),
    }

    status
}

/// Number of commits the file covers, read from the oid fanout chunk.
///
/// The fanout is 256 cumulative counters — the last one is the commit count — so
/// this is a header read plus one page, not a walk. Parsing is worth the thirty
/// lines because the count is the only way to answer "does this graph cover my
/// history" without asking git to walk it again.
fn covered_commits(file: &Path) -> Result<u64, String> {
    let data = fs::read(file).map_err(|err| format!("cannot read the commit-graph file: {err}"))?;

    if data.len() < HEADER_LEN + CHUNK_RECORD_LEN {
        return Err("the commit-graph file is shorter than its header".to_string());
    }
    if &data[0..4] != SIGNATURE {
        return Err("the commit-graph file does not start with the CGPH signature".to_string());
    }

    let version = data[4];
    if version != 1 {
        return Err(format!("unsupported commit-graph version {version}"));
    }
    // 1 = sha1, 2 = sha256. GitFrost only handles sha1 repositories, and a sha256
    // graph cannot be looked up with the oids this crate compares.
    if data[5] != 1 {
        return Err(format!(
            "unsupported commit-graph hash version {}",
            data[5]
        ));
    }

    let chunks = data[6] as usize;
    // The table holds one record per chunk plus a terminator record whose id is
    // all zeros and whose offset points at the trailing checksum.
    let table_end = HEADER_LEN + (chunks + 1) * CHUNK_RECORD_LEN;
    if data.len() < table_end {
        return Err("the commit-graph chunk table is truncated".to_string());
    }

    let mut fanout_offset = None;
    for index in 0..=chunks {
        let at = HEADER_LEN + index * CHUNK_RECORD_LEN;
        if &data[at..at + 4] != OID_FANOUT_CHUNK {
            continue;
        }
        let mut offset = [0u8; 8];
        offset.copy_from_slice(&data[at + 4..at + 12]);
        fanout_offset = Some(u64::from_be_bytes(offset) as usize);
    }

    let Some(offset) = fanout_offset else {
        return Err("the commit-graph file has no OIDF chunk".to_string());
    };
    if data.len() < offset + OID_FANOUT_LEN {
        return Err("the commit-graph OIDF chunk is truncated".to_string());
    }

    let last = offset + OID_FANOUT_LEN - 4;
    let mut total = [0u8; 4];
    total.copy_from_slice(&data[last..last + 4]);
    Ok(u64::from(u32::from_be_bytes(total)))
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use git2::Repository;

    use super::*;

    fn temp_repo(tag: &str) -> PathBuf {
        let mut path = std::env::temp_dir();
        path.push(format!("gitfrost-cgraph-{}-{}", tag, std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("failed to create temp dir");
        Repository::init(&path).expect("init failed");
        path
    }

    /// Empty commits keep the fixture about topology, not about content.
    fn commit(dir: &Path, message: &str, parent: Option<git2::Oid>) -> git2::Oid {
        let repo = Repository::open(dir).expect("open failed");
        let mut index = repo.index().expect("index failed");
        let tree_id = index.write_tree().expect("write_tree failed");
        let tree = repo.find_tree(tree_id).expect("find_tree failed");
        let sig = git2::Signature::now("gitfrost", "test@gitfrost.local").expect("signature");
        let parents: Vec<git2::Commit> = parent
            .map(|oid| repo.find_commit(oid).expect("find_commit failed"))
            .into_iter()
            .collect();
        let parent_refs: Vec<&git2::Commit> = parents.iter().collect();
        repo.commit(Some("HEAD"), &sig, &sig, message, &tree, &parent_refs)
            .expect("commit failed")
    }

    #[test]
    fn a_repository_without_a_graph_reports_absence() {
        let dir = temp_repo("absent");
        commit(&dir, "first", None);

        let status = commit_graph_status(&dir).expect("status failed");
        assert!(!status.present);
        assert!(!status.split_chain);
        assert_eq!(status.commits, 0);
        assert_eq!(status.size_bytes, 0);
        assert!(status.written_at.is_none());
        assert!(status.problem.is_none(), "absence is not a defect");
    }

    #[test]
    fn writing_reports_a_usable_graph() {
        let dir = temp_repo("write");
        let first = commit(&dir, "first", None);
        let second = commit(&dir, "second", Some(first));
        commit(&dir, "third", Some(second));

        let status = write_commit_graph(&dir).expect("write failed");
        assert!(status.present, "the single-file graph must exist afterwards");
        assert_eq!(
            status.commits, 3,
            "every reachable commit is covered, read back from the fanout"
        );
        assert!(status.size_bytes > 0);
        assert!(status.written_at.is_some());
        assert!(status.problem.is_none());

        // The file has to be where libgit2 looks for it, and nowhere else.
        let expected = Repository::open(&dir)
            .expect("open failed")
            .commondir()
            .join("objects")
            .join("info")
            .join("commit-graph");
        assert!(expected.is_file(), "wrote {}", expected.display());
    }

    #[test]
    fn a_split_chain_is_reported_but_not_counted() {
        let dir = temp_repo("chain");
        commit(&dir, "first", None);

        // `git gc` produces this layout, and libgit2 cannot read it: the status
        // has to distinguish "no graph" from "a graph we cannot use".
        let chain_dir = dir.join(".git").join("objects").join("info").join("commit-graphs");
        fs::create_dir_all(&chain_dir).expect("create chain dir");
        fs::write(chain_dir.join("commit-graph-chain"), "0123456789abcdef").expect("write chain");

        let status = commit_graph_status(&dir).expect("status failed");
        assert!(!status.present);
        assert!(status.split_chain);
        assert_eq!(status.commits, 0);
    }

    #[test]
    fn a_corrupt_file_is_reported_instead_of_counted() {
        let dir = temp_repo("corrupt");
        commit(&dir, "first", None);

        let info = dir.join(".git").join("objects").join("info");
        fs::create_dir_all(&info).expect("create info dir");
        let file = info.join("commit-graph");
        fs::write(&file, b"not a commit-graph at all, really").expect("write file");

        let status = commit_graph_status(&dir).expect("status failed");
        assert!(status.present, "the file exists");
        assert_eq!(status.commits, 0);
        assert!(
            status.problem.is_some(),
            "an unreadable graph must not look like a working one"
        );
    }

    #[test]
    fn a_truncated_fanout_is_rejected() {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(SIGNATURE);
        bytes.extend_from_slice(&[1, 1, 1, 0]);
        // One chunk (OIDF) plus the terminator, then nothing where it points.
        bytes.extend_from_slice(OID_FANOUT_CHUNK);
        bytes.extend_from_slice(&0u64.to_be_bytes());
        bytes.extend_from_slice(&[0, 0, 0, 0]);
        bytes.extend_from_slice(&0u64.to_be_bytes());

        let path = std::env::temp_dir().join(format!(
            "gitfrost-cgraph-truncated-{}.graph",
            std::process::id()
        ));
        fs::write(&path, &bytes).expect("write file");
        let error = covered_commits(&path).expect_err("a truncated graph must not parse");
        assert!(error.contains("OIDF"), "unexpected message: {error}");
        let _ = fs::remove_file(&path);
    }
}
