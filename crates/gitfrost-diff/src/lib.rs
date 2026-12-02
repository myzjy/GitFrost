//! Unified diff parsing and patch reassembly.
//!
//! Principle (see section 6 of the technical design): **the Rust side only
//! produces structured data — no string assembly and no syntax highlighting**.
//! Highlighting belongs to the frontend.
//!
//! The parser exists for two reasons:
//! 1. The diff panel needs line numbers and add/remove markers, not raw text.
//! 2. Hunk-level staging needs the *exact* patch text back. `git add -p` works
//!    by re-applying a subset of hunks, so the original header and the raw body
//!    of every hunk are kept verbatim and re-concatenated on demand.
//!
//! Degradation thresholds are hard-coded here on purpose: letting the UI decide
//! would make different views behave inconsistently.
//! - Single file > 2 MB or > 20000 diff lines -> stats only, no hunks
//! - Binary file -> no hunks at all
//! - More than 500 changed files -> the frontend keeps them collapsed

/// Line threshold for a single-file diff; above it we degrade to stats only.
pub const MAX_DIFF_LINES: usize = 20_000;

/// Byte threshold for a single-file diff.
pub const MAX_DIFF_BYTES: usize = 2 * 1024 * 1024;

/// Maximum number of files expanded by default within one changeset.
pub const MAX_EXPANDED_FILES: usize = 500;

/// What a diff line means to the reader.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineKind {
    Context,
    Added,
    Removed,
}

/// One line inside a hunk, with the numbers shown in the two gutters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffLine {
    pub kind: LineKind,
    /// 1-based line number in the old side; None for added lines
    pub old_no: Option<u32>,
    /// 1-based line number in the new side; None for removed lines
    pub new_no: Option<u32>,
    /// Line content without the leading marker and without the line ending
    pub text: String,
}

/// One `@@ ... @@` block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hunk {
    pub old_start: u32,
    pub old_lines: u32,
    pub new_start: u32,
    pub new_lines: u32,
    /// Text after the closing `@@`, usually the enclosing function signature
    pub heading: String,
    /// Verbatim hunk text including the `@@` line — replayed when staging
    pub raw: String,
    pub lines: Vec<DiffLine>,
}

/// A whole single-file patch.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ParsedDiff {
    /// Everything before the first hunk: `diff --git`, `index`, `---`, `+++`
    pub header: String,
    pub hunks: Vec<Hunk>,
    pub additions: u32,
    pub deletions: u32,
}

impl ParsedDiff {
    /// Total number of body lines across every hunk.
    pub fn line_count(&self) -> usize {
        self.hunks.iter().map(|hunk| hunk.lines.len()).sum()
    }

    /// True when the patch replaces the file content wholesale (git summarizes
    /// binaries as "Binary files a/x and b/x differ" instead of emitting hunks).
    pub fn is_binary(&self) -> bool {
        is_binary(&self.header)
    }

    /// True for a patch that creates the file.
    pub fn is_new_file(&self) -> bool {
        self.header.contains("new file mode ")
    }

    /// True for a patch that removes the file.
    pub fn is_deleted_file(&self) -> bool {
        self.header.contains("deleted file mode ")
    }
}

/// Detects a binary patch by its header alone.
///
/// Two shapes have to be recognized: the human summary emitted without
/// `--binary`, and the literal base85 payload emitted with it.
pub fn is_binary(text: &str) -> bool {
    text.contains("GIT binary patch") || (text.contains("Binary files ") && text.contains("differ"))
}

/// Parses a single-file unified diff.
///
/// Lenient by design: unknown lines outside a hunk go into the header, unknown
/// lines inside a hunk go into `raw` only. A malformed hunk header drops the
/// rest of that hunk instead of failing the whole view — a partially readable
/// diff beats an error dialog.
pub fn parse(text: &str) -> ParsedDiff {
    let mut parsed = ParsedDiff::default();
    let mut current: Option<Hunk> = None;
    let mut old_cursor = 0u32;
    let mut new_cursor = 0u32;

    for raw in text.split_inclusive('\n') {
        let body = trim_eol(raw);

        if body.starts_with("@@") {
            if let Some(hunk) = current.take() {
                parsed.hunks.push(hunk);
            }

            if let Some((os, ol, ns, nl, heading)) = parse_hunk_header(body) {
                old_cursor = os;
                new_cursor = ns;
                current = Some(Hunk {
                    old_start: os,
                    old_lines: ol,
                    new_start: ns,
                    new_lines: nl,
                    heading,
                    raw: raw.to_string(),
                    lines: Vec::new(),
                });
            } else {
                // Unparsable header: keep it verbatim in the header block so the
                // patch stays re-appliable, and treat the body as untrusted.
                parsed.header.push_str(raw);
            }
            continue;
        }

        match current.as_mut() {
            Some(hunk) => {
                // "\ No newline at end of file" belongs to the previous line and
                // carries no content of its own.
                if body.starts_with('\\') {
                    hunk.raw.push_str(raw);
                    continue;
                }

                let mut chars = body.chars();
                let marker = chars.next().unwrap_or(' ');
                let text = chars.as_str();

                let (kind, old_no, new_no) = match marker {
                    '+' => {
                        parsed.additions += 1;
                        let no = new_cursor;
                        new_cursor += 1;
                        (LineKind::Added, None, Some(no))
                    }
                    '-' => {
                        parsed.deletions += 1;
                        let no = old_cursor;
                        old_cursor += 1;
                        (LineKind::Removed, Some(no), None)
                    }
                    // ' ' is context. An empty body is treated as context too:
                    // some editors strip the single trailing space on blank lines.
                    ' ' => {
                        let no_old = old_cursor;
                        let no_new = new_cursor;
                        old_cursor += 1;
                        new_cursor += 1;
                        (LineKind::Context, Some(no_old), Some(no_new))
                    }
                    // Unknown marker inside a hunk: keep it for patch fidelity
                    // but do not consume line numbers.
                    _ => {
                        hunk.raw.push_str(raw);
                        continue;
                    }
                };

                hunk.raw.push_str(raw);
                hunk.lines.push(DiffLine {
                    kind,
                    old_no,
                    new_no,
                    text: text.to_string(),
                });
            }
            None => parsed.header.push_str(raw),
        }
    }

    if let Some(hunk) = current.take() {
        parsed.hunks.push(hunk);
    }

    parsed
}

/// Rebuilds a patch that keeps only the selected hunks.
///
/// `git apply` tolerates the line offsets that appear when a middle hunk is
/// skipped, so no header rewriting is needed. Indices are taken in the given
/// order and out-of-range ones are ignored.
pub fn build_patch(parsed: &ParsedDiff, selected: &[usize]) -> String {
    let mut out = parsed.header.clone();
    for &index in selected {
        if let Some(hunk) = parsed.hunks.get(index) {
            out.push_str(&hunk.raw);
        }
    }
    // A patch must end with a newline or `git apply` drops the last line.
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
    out
}

/// Builds an all-added patch for an untracked file.
///
/// Untracked files produce no `git diff` output, but the diff panel still has to
/// show what is about to be added. The synthesized text is fed back through
/// [`parse`], so the very same line-numbering rules apply.
pub fn synthetic_add(path: &str, content: &str) -> String {
    let mut out = String::new();
    out.push_str("diff --git a/");
    out.push_str(path);
    out.push_str(" b/");
    out.push_str(path);
    out.push('\n');
    out.push_str("new file mode 100644\n");
    out.push_str("index 0000000..0000000\n");
    out.push_str("--- /dev/null\n");
    out.push_str("+++ b/");
    out.push_str(path);
    out.push('\n');

    if content.is_empty() {
        return out;
    }

    let mut lines: Vec<&str> = content.split('\n').collect();
    let trailing_newline = lines.last() == Some(&"");
    if trailing_newline {
        lines.pop();
    }

    out.push_str(&format!("@@ -0,0 +1,{} @@\n", lines.len()));
    for (index, line) in lines.iter().enumerate() {
        out.push('+');
        out.push_str(line);
        out.push('\n');
        if !trailing_newline && index + 1 == lines.len() {
            out.push_str("\\ No newline at end of file\n");
        }
    }
    out
}

/// Strips the line ending. `\r` is removed too: a CRLF file must not render a
/// stray carriage return at the end of every line.
fn trim_eol(raw: &str) -> &str {
    let body = raw.strip_suffix('\n').unwrap_or(raw);
    body.strip_suffix('\r').unwrap_or(body)
}

/// Parses `@@ -12,3 +12,4 @@ heading`.
///
/// The count segment may be omitted (`@@ -1 +1 @@` means one line), and the
/// heading may be empty.
fn parse_hunk_header(line: &str) -> Option<(u32, u32, u32, u32, String)> {
    let rest = line.strip_prefix("@@ ")?;
    let end = rest.find(" @@")?;
    let ranges = &rest[..end];
    let heading = rest[end + 3..].trim().to_string();

    let mut parts = ranges.split(' ');
    let old = parts.next()?.strip_prefix('-')?;
    let new = parts.next()?.strip_prefix('+')?;

    let (old_start, old_lines) = parse_range(old)?;
    let (new_start, new_lines) = parse_range(new)?;
    Some((old_start, old_lines, new_start, new_lines, heading))
}

fn parse_range(text: &str) -> Option<(u32, u32)> {
    let mut parts = text.splitn(2, ',');
    let start = parts.next()?.parse().ok()?;
    let count = match parts.next() {
        Some(value) => value.parse().ok()?,
        None => 1,
    };
    Some((start, count))
}

#[cfg(test)]
mod tests {
    use super::*;

    // Built with `concat!` on purpose: a trailing `\` inside a string literal
    // strips the leading whitespace of the next source line, which would eat the
    // single space that marks a context line.
    const TWO_HUNKS: &str = concat!(
        "diff --git a/src/a.rs b/src/a.rs\n",
        "index 1111111..2222222 100644\n",
        "--- a/src/a.rs\n",
        "+++ b/src/a.rs\n",
        "@@ -1,3 +1,3 @@ fn main() {\n",
        " let a = 1;\n",
        "-let b = 2;\n",
        "+let b = 3;\n",
        " let c = 4;\n",
        "@@ -20,3 +20,4 @@ impl Foo {\n",
        " context\n",
        "+added line\n",
        " context\n",
    );

    #[test]
    fn parses_header_and_hunks() {
        let diff = parse(TWO_HUNKS);

        assert!(
            diff.header
                .starts_with("diff --git a/src/a.rs b/src/a.rs\n")
        );
        assert!(diff.header.contains("--- a/src/a.rs"));
        assert_eq!(diff.hunks.len(), 2);
        assert_eq!(diff.additions, 2);
        assert_eq!(diff.deletions, 1);
        assert!(!diff.is_binary());
        assert!(!diff.is_new_file());
    }

    #[test]
    fn numbers_lines_on_both_sides() {
        let diff = parse(TWO_HUNKS);
        let first = &diff.hunks[0];

        assert_eq!(first.heading, "fn main() {");
        assert_eq!(
            first
                .lines
                .iter()
                .map(|line| (line.kind, line.old_no, line.new_no))
                .collect::<Vec<_>>(),
            vec![
                (LineKind::Context, Some(1), Some(1)),
                (LineKind::Removed, Some(2), None),
                (LineKind::Added, None, Some(2)),
                (LineKind::Context, Some(3), Some(3)),
            ]
        );
        assert_eq!(first.lines[1].text, "let b = 2;");

        let second = &diff.hunks[1];
        assert_eq!(second.old_start, 20);
        assert_eq!(second.lines[1].kind, LineKind::Added);
        assert_eq!(second.lines[1].new_no, Some(21));
    }

    #[test]
    fn rebuilds_patch_with_a_subset_of_hunks() {
        let diff = parse(TWO_HUNKS);
        let patch = build_patch(&diff, &[1]);

        assert!(patch.starts_with("diff --git a/src/a.rs b/src/a.rs\n"));
        assert!(patch.contains("@@ -20,3 +20,4 @@ impl Foo {"));
        assert!(
            !patch.contains("@@ -1,3 +1,3 @@"),
            "the skipped hunk must not be replayed"
        );
        assert!(patch.ends_with('\n'));
    }

    #[test]
    fn build_patch_ignores_out_of_range_indices() {
        let diff = parse(TWO_HUNKS);
        let patch = build_patch(&diff, &[0, 9]);

        assert_eq!(patch, format!("{}{}", diff.header, diff.hunks[0].raw));
    }

    #[test]
    fn keeps_no_newline_marker_out_of_the_lines() {
        let text = "diff --git a/a.txt b/a.txt\n\
--- a/a.txt\n\
+++ b/a.txt\n\
@@ -1 +1 @@\n\
-old\n\
\\ No newline at end of file\n\
+new\n\
\\ No newline at end of file\n";
        let diff = parse(text);

        assert_eq!(diff.hunks.len(), 1);
        assert_eq!(diff.hunks[0].lines.len(), 2);
        assert_eq!(diff.hunks[0].old_lines, 1, "omitted count means one line");
        assert!(diff.hunks[0].raw.contains("\\ No newline at end of file"));
        assert!(build_patch(&diff, &[0]).contains("\\ No newline at end of file"));
    }

    #[test]
    fn detects_binary_summary() {
        let text = "diff --git a/logo.png b/logo.png\n\
index 1111111..2222222 100644\n\
Binary files a/logo.png and b/logo.png differ\n";
        let diff = parse(text);

        assert!(diff.is_binary());
        assert!(diff.hunks.is_empty());
    }

    #[test]
    fn detects_new_and_deleted_files() {
        let added = parse(
            "diff --git a/new.txt b/new.txt\nnew file mode 100644\n--- /dev/null\n+++ b/new.txt\n@@ -0,0 +1 @@\n+x\n",
        );
        assert!(added.is_new_file());

        let deleted = parse(
            "diff --git a/old.txt b/old.txt\ndeleted file mode 100644\n--- a/old.txt\n+++ /dev/null\n@@ -1 +0,0 @@\n-x\n",
        );
        assert!(deleted.is_deleted_file());
    }

    #[test]
    fn synthesizes_untracked_file_patch() {
        let text = synthetic_add("docs/new file.txt", "one\ntwo\n");
        let diff = parse(&text);

        assert!(diff.is_new_file());
        assert_eq!(diff.hunks.len(), 1);
        assert_eq!(diff.hunks[0].lines.len(), 2);
        assert_eq!(diff.hunks[0].lines[0].text, "one");
        assert_eq!(diff.hunks[0].lines[1].new_no, Some(2));
        assert_eq!(diff.additions, 2);
        assert_eq!(diff.deletions, 0);
    }

    #[test]
    fn synthesized_patch_marks_missing_trailing_newline() {
        let text = synthetic_add("a.txt", "one\ntwo");
        let diff = parse(&text);

        assert_eq!(diff.hunks[0].lines.len(), 2);
        assert!(diff.hunks[0].raw.contains("\\ No newline at end of file"));
    }

    #[test]
    fn synthesized_empty_file_has_no_hunks() {
        let text = synthetic_add("empty.txt", "");
        let diff = parse(&text);

        assert!(diff.is_new_file());
        assert!(diff.hunks.is_empty());
    }

    #[test]
    fn strips_carriage_returns() {
        let text =
            "diff --git a/a.txt b/a.txt\n--- a/a.txt\n+++ b/a.txt\n@@ -1 +1 @@\n-old\r\n+new\r\n";
        let diff = parse(text);

        assert_eq!(diff.hunks[0].lines[0].text, "old");
        assert_eq!(diff.hunks[0].lines[1].text, "new");
    }

    #[test]
    fn keeps_unknown_lines_in_raw_for_patch_fidelity() {
        // Used by `git diff --submodule=log` and diff drivers that append
        // free-form text; it must survive a rebuild untouched.
        let text = "diff --git a/a.txt b/a.txt\n--- a/a.txt\n+++ b/a.txt\n@@ -1 +1 @@\n-x\n+y\nSubmodule notes here\n";
        let diff = parse(text);

        assert_eq!(diff.hunks.len(), 1);
        assert!(build_patch(&diff, &[0]).contains("Submodule notes here"));
    }

    #[test]
    fn empty_input_yields_empty_diff() {
        let diff = parse("");
        assert!(diff.hunks.is_empty());
        assert!(diff.header.is_empty());
        assert_eq!(build_patch(&diff, &[0]), "");
    }
}
