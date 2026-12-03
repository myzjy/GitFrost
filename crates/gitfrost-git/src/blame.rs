//! Per-line blame for a single file.
//!
//! Read path only (git2): blame is a history walk over one path, and libgit2
//! keeps it in process instead of paying a child process for every file the user
//! clicks.
//!
//! Two decisions shape this module:
//!
//! - **Blame a commit, not the working tree.** `blame_file` starts from
//!   `newest_commit` (HEAD by default), so uncommitted edits are attributed to
//!   nobody. libgit2 would happily blame the dirty file, but those lines come back
//!   owned by an all-zero oid — the exact noise the view exists to avoid. The
//!   report says which revision it describes instead.
//! - **Return hunks, not lines.** A hunk is a contiguous run of lines sharing one
//!   commit. Sending the author and subject once per hunk instead of once per line
//!   keeps a 20k-line file inside a few hundred kilobytes.

use std::path::Path;

use git2::{BlameOptions, Commit, Oid, Repository};
use gitfrost_ipc::{BlameHunk, BlameReport, ErrCode, IpcError, IpcResult};

use crate::diff::safe_rel_path;

/// Lines returned in one payload. Beyond this the UI is unreadable anyway and the
/// structured-clone message starts costing real memory.
const MAX_BLAME_LINES: usize = 20_000;
/// Blobs larger than this are not decoded: a 200 MB generated file is not
/// something the panel can render, and decoding it would stall the command.
const MAX_BLAME_BYTES: usize = 4 * 1024 * 1024;

/// Blames `file` at `rev` (HEAD when omitted).
pub fn blame_file(path: &Path, file: &str, rev: Option<&str>) -> IpcResult<BlameReport> {
    let repo = crate::discover(path)?;

    if repo.is_empty().unwrap_or(false) {
        return Err(IpcError::new(
            ErrCode::EmptyRepo,
            "the repository has no commits yet",
        )
        .with_hint("blame needs history: record a commit first"));
    }

    let file = safe_rel_path(file)?;
    let (commit, label) = resolve_rev(&repo, rev)?;
    let rev_short = crate::short_oid(commit.id());

    // Read the blamed copy from the commit's tree, not from disk: the working
    // tree may hold edits that this revision never contained, and a stale path
    // would then be numbered differently from what blame reports.
    let text = read_blob(&repo, &commit, file, &label)?;

    let Some(text) = text else {
        return Ok(BlameReport {
            path: file.to_string(),
            rev: label,
            rev_short,
            binary: true,
            truncated: false,
            total_lines: 0,
            commit_count: 0,
            hunks: Vec::new(),
        });
    };

    let lines = split_lines(&text);
    let total_lines = lines.len();

    let mut opts = BlameOptions::new();
    opts.newest_commit(commit.id());

    let blame = repo
        .blame_file(Path::new(file), Some(&mut opts))
        .map_err(|err| blame_error(err, file, &label))?;

    let mut hunks: Vec<BlameHunk> = Vec::new();
    let mut owners: Vec<Oid> = Vec::new();
    let mut produced = 0usize;
    let mut truncated = false;

    for hunk in blame.iter() {
        if produced >= MAX_BLAME_LINES {
            truncated = true;
            break;
        }

        let start = hunk.final_start_line();
        let count = hunk.lines_in_hunk();
        if count == 0 {
            continue;
        }

        let take = count.min(MAX_BLAME_LINES - produced);
        if take < count {
            truncated = true;
        }

        let text_lines: Vec<String> = (start..start + take)
            .map(|no| lines.get(no - 1).copied().unwrap_or_default())
            .map(str::to_string)
            .collect();

        let oid = hunk.orig_commit_id();
        if !owners.contains(&oid) {
            owners.push(oid);
        }

        let signature = hunk.orig_signature();
        let author = signature
            .as_ref()
            .and_then(|sig| sig.name().ok())
            .unwrap_or("")
            .to_string();
        let time = signature
            .as_ref()
            .map(|sig| sig.when().seconds())
            .unwrap_or_default();
        let summary = hunk
            .summary()
            .ok()
            .flatten()
            .unwrap_or_default()
            .to_string();

        hunks.push(BlameHunk {
            start_line: start as u32,
            oid: oid.to_string(),
            short_oid: crate::short_oid(oid),
            author,
            time,
            summary,
            lines: text_lines,
        });

        produced += take;
    }

    Ok(BlameReport {
        path: file.to_string(),
        rev: label,
        rev_short,
        binary: false,
        truncated,
        total_lines,
        commit_count: owners.len(),
        hunks,
    })
}

/// Resolves `rev`, defaulting to HEAD, and keeps the caller's spelling for the
/// header label.
fn resolve_rev<'repo>(
    repo: &'repo Repository,
    rev: Option<&str>,
) -> IpcResult<(Commit<'repo>, String)> {
    let label = rev
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or("HEAD");

    // A revision typed into a field would otherwise be read as an option.
    if label.starts_with('-') {
        return Err(IpcError::new(
            ErrCode::InvalidName,
            format!("invalid revision: {label}"),
        )
        .with_hint("revisions cannot start with `-`"));
    }

    let object = repo.revparse_single(label).map_err(|_| {
        IpcError::new(ErrCode::NotFound, format!("unknown revision: {label}"))
            .with_hint("blame a branch, a tag or a commit that exists in this repository")
    })?;

    let commit = object.peel_to_commit().map_err(|_| {
        IpcError::new(
            ErrCode::NotFound,
            format!("{label} does not point at a commit"),
        )
        .with_hint("pick a branch or a commit")
    })?;

    Ok((commit, label.to_string()))
}

/// Reads the file's content at `commit`.
///
/// `Ok(None)` means "binary": the caller reports that instead of pretending the
/// file has zero lines.
fn read_blob(
    repo: &Repository,
    commit: &Commit<'_>,
    file: &str,
    label: &str,
) -> IpcResult<Option<String>> {
    let tree = commit.tree().map_err(internal)?;

    let entry = tree.get_path(Path::new(file)).map_err(|_| {
        IpcError::new(
            ErrCode::NotFound,
            format!("{file} does not exist at {label}"),
        )
        .with_hint("the file may have been renamed or added after that revision")
    })?;

    let object = entry.to_object(repo).map_err(internal)?;
    let Some(blob) = object.as_blob() else {
        return Err(IpcError::new(
            ErrCode::NotFound,
            format!("{file} is not a file at {label}"),
        )
        .with_hint("blame works on files, not on directories or submodules"));
    };

    let data = blob.content();
    if data.len() > MAX_BLAME_BYTES || data.contains(&0) {
        return Ok(None);
    }

    Ok(Some(String::from_utf8_lossy(data).into_owned()))
}

/// Splits text into display lines, dropping the empty element a trailing newline
/// produces and the `\r` of CRLF files.
///
/// Line numbers have to line up with blame's 1-based numbering exactly, so this
/// must not "helpfully" normalize anything else.
fn split_lines(text: &str) -> Vec<&str> {
    let mut lines: Vec<&str> = text.split('\n').collect();
    if lines.last() == Some(&"") {
        lines.pop();
    }
    lines
        .into_iter()
        .map(|line| line.strip_suffix('\r').unwrap_or(line))
        .collect()
}

fn blame_error(err: git2::Error, file: &str, label: &str) -> IpcError {
    match err.code() {
        git2::ErrorCode::NotFound => {
            IpcError::new(ErrCode::NotFound, format!("{file} does not exist at {label}"))
        }
        _ => IpcError::new(
            ErrCode::Internal,
            format!("blame failed for {file}: {}", err.message()),
        ),
    }
}

fn internal(err: git2::Error) -> IpcError {
    IpcError::new(ErrCode::Internal, err.message().to_string())
}

#[cfg(test)]
mod tests {
    use std::fs;

    use crate::testutil::{commit_file, repo_with_commit};

    use super::*;

    fn two_commit_repo(tag: &str) -> std::path::PathBuf {
        let dir = repo_with_commit(tag);
        // `repo_with_commit` records a.txt as "hello\n"; the second commit keeps
        // line 1 and rewrites line 2, so the result has to be two hunks.
        commit_file(&dir, "a.txt", "hello\nworld\n", "second commit adds a line");
        dir
    }

    #[test]
    fn attributes_each_line_to_the_commit_that_wrote_it() {
        let dir = two_commit_repo("blame-basic");

        let report = blame_file(&dir, "a.txt", None).expect("blame should succeed");
        assert_eq!(report.rev, "HEAD");
        assert!(!report.binary);
        assert!(!report.truncated);
        assert_eq!(report.total_lines, 2);
        assert_eq!(report.hunks.len(), 2, "two commits own one line each");

        let first = &report.hunks[0];
        assert_eq!(first.start_line, 1);
        assert_eq!(first.lines, vec!["hello".to_string()]);
        assert_eq!(first.summary, "first commit");

        let second = &report.hunks[1];
        assert_eq!(second.start_line, 2);
        assert_eq!(second.lines, vec!["world".to_string()]);
        assert_eq!(second.summary, "second commit adds a line");
        assert_eq!(second.short_oid.len(), 7);
        assert_eq!(second.author, "gitfrost");
        assert_eq!(report.commit_count, 2);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn honours_an_explicit_revision() {
        let dir = two_commit_repo("blame-rev");

        let report = blame_file(&dir, "a.txt", Some("HEAD~1")).expect("blame should succeed");
        assert_eq!(report.rev, "HEAD~1");
        assert_eq!(report.total_lines, 1, "the first commit only had one line");
        assert_eq!(report.hunks.len(), 1);
        assert_eq!(report.hunks[0].summary, "first commit");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn reports_a_binary_file_instead_of_lines() {
        let dir = repo_with_commit("blame-binary");
        fs::write(dir.join("bin.dat"), b"a\0b").unwrap();
        crate::testutil::git(&dir, &["add", "bin.dat"]);
        crate::testutil::git(&dir, &["commit", "-q", "-m", "adds binary"]);

        let report = blame_file(&dir, "bin.dat", None).expect("blame should succeed");
        assert!(report.binary);
        assert!(report.hunks.is_empty());
        assert_eq!(report.total_lines, 0);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_a_path_outside_the_repository() {
        let dir = repo_with_commit("blame-escape");
        let err = blame_file(&dir, "../outside.txt", None).expect_err("must be rejected");
        assert!(matches!(err.code, ErrCode::InvalidName));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn reports_a_missing_file_as_not_found() {
        let dir = repo_with_commit("blame-missing");
        let err = blame_file(&dir, "nope.txt", None).expect_err("must be reported");
        assert!(matches!(err.code, ErrCode::NotFound));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_an_unknown_revision() {
        let dir = repo_with_commit("blame-badrev");
        let err = blame_file(&dir, "a.txt", Some("nope")).expect_err("must be reported");
        assert!(matches!(err.code, ErrCode::NotFound));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn splits_crlf_and_drops_the_trailing_newline() {
        assert_eq!(split_lines("a\r\nb\r\n"), vec!["a", "b"]);
        assert_eq!(split_lines("a\nb"), vec!["a", "b"]);
        assert_eq!(split_lines(""), Vec::<&str>::new());
        assert_eq!(split_lines("\n"), vec![""]);
    }
}
