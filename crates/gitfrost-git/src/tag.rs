//! Tags: reads through git2, writes through the CLI.
//!
//! A tag is a ref (`refs/tags/<name>`) that points either straight at a commit
//! (lightweight) or at a tag object carrying its own message, tagger and date
//! (annotated). Both forms resolve to a commit, and the UI has to tell them apart
//! because only an annotated tag can be pushed with a message and shown in a
//! release page.
//!
//! Creation goes through `git tag -F -` so the message travels on stdin: an
//! annotated tag message is multi-line by nature, and quoting it through a command
//! line breaks on the first `"` or newline.

use std::path::Path;

use gitfrost_ipc::{ErrCode, IpcError, IpcResult, TagInfo, TagList};

use crate::branch::repo_root;
use crate::cli::{ensure_write_ready, run_git, run_git_input};

/// Lists tags, newest first.
pub fn tag_list(path: &Path) -> IpcResult<TagList> {
    let repo = crate::discover(path)?;

    let head_oid = repo
        .head()
        .ok()
        .and_then(|head| head.peel_to_commit().ok())
        .map(|commit| commit.id());

    let names = repo
        .tag_names(None)
        .map_err(|err| IpcError::new(ErrCode::Internal, err.message().to_string()))?;

    let mut tags = Vec::new();
    for item in names.iter() {
        // git2 0.21: the iterator yields Result<Option<&str>, Error>
        let Some(name) = item.ok().flatten() else {
            continue;
        };

        let Ok(reference) = repo.find_reference(&format!("refs/tags/{name}")) else {
            continue;
        };
        let Some(oid) = reference.target() else {
            continue;
        };
        // A tag pointing at a blob or a tree cannot be shown in a commit list;
        // peel errors mean exactly that.
        let Ok(commit) = reference.peel_to_commit() else {
            continue;
        };

        // Only an annotated tag has a tag object behind the ref.
        let tag_object = repo.find_tag(oid).ok();
        let annotated = tag_object.is_some();

        let message = tag_object
            .as_ref()
            .and_then(|tag| tag.message().ok().flatten())
            .map(|text| text.lines().next().unwrap_or("").to_string())
            .filter(|text| !text.is_empty());

        let time = tag_object
            .as_ref()
            .and_then(|tag| tag.tagger())
            .map(|tagger| tagger.when().seconds())
            .or_else(|| Some(commit.time().seconds()));

        let full = commit.id().to_string();
        tags.push(TagInfo {
            name: name.to_string(),
            target_short: full[..7.min(full.len())].to_string(),
            annotated,
            message,
            time,
            at_head: head_oid == Some(commit.id()),
        });
    }

    // Newest first: version tags are almost always created in order, and the one
    // just pushed is the one the user wants to see.
    tags.sort_by(|a, b| {
        b.time
            .cmp(&a.time)
            .then_with(|| b.name.to_lowercase().cmp(&a.name.to_lowercase()))
    });

    Ok(TagList { tags })
}

/// Creates a tag on `target` (HEAD when omitted).
///
/// A message makes the tag annotated; without one it is lightweight. That is the
/// same rule the git CLI applies, so the UI does not need a separate switch.
pub fn tag_create(
    path: &Path,
    name: &str,
    message: Option<&str>,
    target: Option<&str>,
) -> IpcResult<TagList> {
    ensure_write_ready()?;
    let name = validate_name(name)?;
    let root = repo_root(path)?;

    let target = target.map(str::trim).filter(|text| !text.is_empty());
    if let Some(target) = target {
        if target.starts_with('-') {
            return Err(IpcError::new(
                ErrCode::InvalidName,
                format!("a tag target cannot begin with -: {target}"),
            ));
        }
    }

    let body = message.map(str::trim).filter(|text| !text.is_empty());

    let mut args = vec!["tag"];
    match body {
        Some(text) => {
            args.push("-a");
            args.push("-F");
            args.push("-");
            args.push(&name);
            if let Some(target) = target {
                args.push(target);
            }
            // Trailing newline: git treats the last line of a tag message as
            // unterminated otherwise, which shows up as a missing line break in
            // `git tag -n`.
            run_git_input(&root, &args, &format!("{text}\n"))?;
        }
        None => {
            args.push(&name);
            if let Some(target) = target {
                args.push(target);
            }
            run_git(&root, &args)?;
        }
    }

    tag_list(path)
}

/// Deletes a tag locally. The remote copy is untouched.
pub fn tag_delete(path: &Path, name: &str) -> IpcResult<TagList> {
    ensure_write_ready()?;
    let name = validate_name(name)?;
    let root = repo_root(path)?;

    run_git(&root, &["tag", "-d", &name])?;
    tag_list(path)
}

/// Pushes one tag to `remote` (`git push <remote> refs/tags/<name>`).
///
/// Deliberately one tag at a time: pushing every tag with `--tags` would publish
/// local experiments and fails wholesale when any single one is rejected.
pub fn tag_push(path: &Path, remote: &str, name: &str) -> IpcResult<TagList> {
    ensure_write_ready()?;
    let name = validate_name(name)?;
    let remote = remote.trim();
    if remote.is_empty() || remote.starts_with('-') {
        return Err(IpcError::new(
            ErrCode::InvalidName,
            "no usable remote name was given",
        ));
    }
    let root = repo_root(path)?;

    let reference = format!("refs/tags/{name}");
    run_git(&root, &["push", remote, &reference])?;
    tag_list(path)
}

/// Front-line tag name checks before git sees the value.
///
/// The authoritative rule is `git check-ref-format`, which `git tag` runs itself —
/// so this only rejects what would be misread as an option or is obviously empty.
/// Anything subtler comes back as `InvalidName` from the CLI mapping.
fn validate_name(name: &str) -> IpcResult<String> {
    let trimmed = name.trim();

    if trimmed.is_empty() {
        return Err(
            IpcError::new(ErrCode::InvalidName, "tag name cannot be empty")
                .with_hint("for example v1.2.0"),
        );
    }
    if trimmed.starts_with('-') {
        return Err(IpcError::new(
            ErrCode::InvalidName,
            format!("tag name cannot begin with -: {trimmed}"),
        ));
    }
    if trimmed.chars().any(char::is_whitespace) {
        return Err(IpcError::new(
            ErrCode::InvalidName,
            format!("tag name cannot contain spaces: {trimmed}"),
        )
        .with_hint("use a form like v1.2.0"));
    }

    Ok(trimmed.to_string())
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::testutil::repo_with_commit;

    #[test]
    fn creates_a_lightweight_tag() {
        let dir = repo_with_commit("tag-light");

        let list = tag_create(&dir, "v0.0.1", None, None).expect("tag create failed");
        assert_eq!(list.tags.len(), 1);

        let tag = &list.tags[0];
        assert_eq!(tag.name, "v0.0.1");
        assert!(!tag.annotated, "no message means a lightweight tag");
        assert!(tag.at_head, "it points at HEAD");
        assert_eq!(tag.target_short.len(), 7);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn creates_an_annotated_tag_with_a_multi_line_message() {
        let dir = repo_with_commit("tag-annotated");

        let list = tag_create(&dir, "v0.0.2", Some("First line\n\nBody line"), None)
            .expect("annotated tag create failed");
        let tag = &list.tags[0];

        assert!(tag.annotated);
        assert_eq!(
            tag.message.as_deref(),
            Some("First line"),
            "the list shows the annotation subject"
        );
        assert!(tag.time.is_some());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn deletes_a_tag() {
        let dir = repo_with_commit("tag-delete");
        tag_create(&dir, "v0.0.3", None, None).unwrap();

        let list = tag_delete(&dir, "v0.0.3").expect("tag delete failed");
        assert!(list.tags.is_empty());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn lists_newest_first() {
        let dir = repo_with_commit("tag-order");
        tag_create(&dir, "v0.0.1", None, None).unwrap();
        // Distinct timestamps: the sort is by time, and two tags created in the
        // same second would fall back to the name comparison.
        std::thread::sleep(std::time::Duration::from_millis(1100));
        tag_create(&dir, "v0.0.2", None, None).unwrap();

        let list = tag_list(&dir).unwrap();
        assert_eq!(list.tags[0].name, "v0.0.2");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_an_empty_name() {
        let dir = repo_with_commit("tag-invalid");
        let err = tag_create(&dir, "   ", None, None).expect_err("an empty name is invalid");
        assert!(matches!(err.code, ErrCode::InvalidName));

        let _ = fs::remove_dir_all(&dir);
    }
}
