//! Unified-diff input: parse standard patch text (git diff, `jj diff --git`,
//! GitHub `.diff` output) into the per-file `DiffLine` data every renderer
//! consumes.
//!
//! This is the input direction of [`crate::patch`]: that module turns
//! branchdiff lines *into* a patch; this one turns a patch *back* into lines,
//! so `--patch -` can render an arbitrary diff in the TUI, `--print` and
//! `--html` without a repository.

mod grammar;
mod state;

use std::fmt;
use std::io::Read;

use crate::diff::{DiffLine, FileDiff, LineSource};

use grammar::{
    HunkState, classify_body_line, parse_diff_git_line, parse_hunk_header, parse_marker_line,
};
pub(crate) use grammar::{
    SideHeaderBytes, parse_diff_git_bytes, parse_marker_bytes, unquote_git_path_bytes,
};
use state::{
    ExtResult, FileState, handle_extended_header, handle_new_marker, handle_old_marker, push_file,
    record_body_line,
};

/// Maximum patch input accepted, in bytes. Larger input is refused rather
/// than read, so a stray `--patch - < /dev/zero` cannot exhaust memory.
pub const MAX_PATCH_BYTES: usize = 16 * 1024 * 1024;

/// An error reading or parsing a patch. Line numbers are 1-based and refer to
/// the input text.
#[derive(Debug)]
pub struct PatchError {
    pub line: Option<usize>,
    pub message: String,
}

impl PatchError {
    pub(super) fn at(line: usize, message: impl Into<String>) -> Self {
        Self { line: Some(line), message: message.into() }
    }

    pub(super) fn plain(message: impl Into<String>) -> Self {
        Self { line: None, message: message.into() }
    }
}

impl fmt::Display for PatchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.line {
            Some(line) => write!(f, "line {line}: {}", self.message),
            None => f.write_str(&self.message),
        }
    }
}

impl std::error::Error for PatchError {}

/// A parsed patch: the per-file diffs the renderers take, plus the flat line
/// list `App` consumes (file lines with a separator blank line after each,
/// matching how VCS refreshes are assembled).
#[derive(Debug)]
pub struct ParsedPatch {
    pub files: Vec<FileDiff>,
    pub lines: Vec<DiffLine>,
}

/// Read patch text from `reader`, refusing input past [`MAX_PATCH_BYTES`].
pub fn read_patch<R: Read>(mut reader: R) -> Result<String, PatchError> {
    let mut bytes = Vec::new();
    let mut chunk = [0u8; 64 * 1024];
    loop {
        let n = reader
            .read(&mut chunk)
            .map_err(|e| PatchError::plain(format!("failed reading patch input: {e}")))?;
        if n == 0 {
            break;
        }
        if bytes.len() + n > MAX_PATCH_BYTES {
            return Err(PatchError::plain(format!(
                "patch input exceeds the {} byte limit",
                MAX_PATCH_BYTES
            )));
        }
        bytes.extend_from_slice(&chunk[..n]);
    }
    String::from_utf8(bytes).map_err(|_| PatchError::plain("patch input is not valid UTF-8"))
}

/// Read patch text from `-` (stdin) or the file at `path`.
pub fn read_patch_source(path: &str) -> Result<String, PatchError> {
    if path == "-" {
        return read_patch(std::io::stdin());
    }
    let file = std::fs::File::open(path)
        .map_err(|e| PatchError::plain(format!("cannot read patch file '{path}': {e}")))?;
    read_patch(file)
}

/// Parse unified diff `text` into per-file diff data.
///
/// Accepts `diff --git a/x b/x` headers with their extended headers (index,
/// modes, new/deleted file, rename from/to, `Binary files … differ`,
/// `GIT binary patch`) and bare `---`/`+++` headers. Malformed input is an
/// error naming the line number; it never panics.
pub fn parse_patch(text: &str) -> Result<ParsedPatch, PatchError> {
    let mut files: Vec<FileDiff> = Vec::new();
    let mut current: Option<FileState> = None;
    let mut hunk: Option<HunkState> = None;
    let mut binary_skip = false;
    let mut last_line = 0usize;
    let line_count = text.lines().count();

    for (idx, raw) in text.lines().enumerate() {
        let line_no = idx + 1;
        last_line = line_no;

        // After a `GIT binary patch` the base85 payload follows; skip it up to
        // the next file.
        if binary_skip {
            if let Some(paths) = parse_diff_git_line(raw) {
                current = Some(FileState::git(paths));
                binary_skip = false;
            }
            continue;
        }

        // An open hunk consumes every line as body.
        match hunk.as_mut() {
            Some(h) if !h.complete() => {
                if let Some(line) = classify_body_line(raw, line_no, h)? {
                    record_body_line(&mut current, line)?;
                }
                continue;
            }
            _ => {}
        }

        if raw.is_empty() {
            continue;
        }

        // A hunk whose counts are spent: a body-prefixed line here exceeds
        // them (file and hunk headers below still start the next section).
        if let Some(err) = spent_hunk_line(hunk.as_ref(), raw, line_no) {
            return Err(err);
        }

        if let Some(paths) = parse_diff_git_line(raw) {
            push_file(&mut current, &mut files);
            current = Some(FileState::git(paths));
            continue;
        }

        if let Some(side) = parse_marker_line(raw, "---") {
            handle_old_marker(side, &mut current, &mut files);
            continue;
        }

        if let Some(side) = parse_marker_line(raw, "+++") {
            handle_new_marker(side, line_no, &mut current)?;
            continue;
        }

        if raw.starts_with("@@") {
            hunk = Some(open_hunk(raw, line_no, line_count, &mut current)?);
            continue;
        }

        // Anything else is an extended header — or an error.
        let ext = match current.as_mut() {
            Some(c) => handle_extended_header(raw, line_no, c)?,
            None => {
                return Err(PatchError::at(
                    line_no,
                    format!("expected a patch header (diff --git or ---), found: {raw}"),
                ));
            }
        };
        if ext == ExtResult::BinaryStub {
            if let Some(c) = current.as_mut() {
                c.note_binary();
            }
            push_file(&mut current, &mut files);
            binary_skip = raw == "GIT binary patch";
        }
    }

    if hunk.as_ref().is_some_and(|h| !h.complete()) {
        let missing = hunk.as_ref().map(HunkState::missing_lines).unwrap_or_default();
        let plural = if missing == 1 { "" } else { "s" };
        return Err(PatchError::at(
            last_line,
            format!("unexpected end of input inside a hunk ({missing} more line{plural} expected)"),
        ));
    }
    push_file(&mut current, &mut files);

    let mut lines = Vec::new();
    for file in &files {
        lines.extend(file.lines.iter().cloned());
        lines.push(DiffLine::new(LineSource::Base, String::new(), ' ', None));
    }

    Ok(ParsedPatch { files, lines })
}

/// Parse and validate a `@@` hunk header line, opening it on the current file.
///
/// Headers whose numbers cannot be real — a count the remaining input could
/// never deliver, or a start so large that `start + count` overflows — are
/// refused here, so hostile numbers can never reach the hunk counters.
fn open_hunk(
    raw: &str,
    line_no: usize,
    line_count: usize,
    current: &mut Option<FileState>,
) -> Result<HunkState, PatchError> {
    let Some(header) = parse_hunk_header(raw) else {
        return Err(PatchError::at(line_no, format!("malformed hunk header: {raw}")));
    };
    if let Err(message) = header.validate(line_count.saturating_sub(line_no), raw) {
        return Err(PatchError::at(line_no, message));
    }
    let Some(c) = current.as_mut() else {
        return Err(PatchError::at(line_no, "hunk header before any file header"));
    };
    c.note_hunk_started();
    Ok(HunkState::new(header))
}

/// A body-prefixed line after a hunk's counts are spent: it exceeds them.
///
/// `---` and `+++` markers may still open the next file, so they pass through.
fn spent_hunk_line(hunk: Option<&HunkState>, raw: &str, line_no: usize) -> Option<PatchError> {
    if !hunk.is_some_and(HunkState::complete) {
        return None;
    }
    if parse_marker_line(raw, "---").is_some() || parse_marker_line(raw, "+++").is_some() {
        return None;
    }
    let what = match raw.chars().next() {
        Some(' ') => "context line",
        Some('-') => "deletion",
        Some('+') => "addition",
        _ => return None,
    };
    Some(PatchError::at(line_no, format!("{what} exceeds the hunk's line counts")))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// (prefix, content) pairs for a file's non-header lines.
    fn body(lines: &[DiffLine]) -> Vec<(char, String)> {
        lines
            .iter()
            .filter(|l| l.source != LineSource::FileHeader)
            .map(|l| (l.prefix, l.content.clone()))
            .collect()
    }

    /// (prefix, content, old line, new line) for a file's non-header lines.
    fn body_with_numbers(lines: &[DiffLine]) -> Vec<(char, String, Option<usize>, Option<usize>)> {
        lines
            .iter()
            .filter(|l| l.source != LineSource::FileHeader)
            .map(|l| (l.prefix, l.content.clone(), l.old_line(), l.line_number))
            .collect()
    }

    fn one_file(text: &str) -> FileDiff {
        let parsed = parse_patch(text).unwrap();
        assert_eq!(parsed.files.len(), 1, "expected one file in: {text}");
        parsed.files.into_iter().next().unwrap()
    }

    #[test]
    fn a_simple_modification_round_trips_lines_and_numbers() {
        let file = one_file(
            "diff --git a/hello.txt b/hello.txt\n\
             index 1234567..89abcde 100644\n\
             --- a/hello.txt\n\
             +++ b/hello.txt\n\
             @@ -1,3 +1,4 @@\n\
             \x20line one\n\
             -line two\n\
             +line two changed\n\
             \x20line three\n\
             +line four\n",
        );
        assert_eq!(file.lines[0].source, LineSource::FileHeader);
        assert_eq!(file.lines[0].content, "hello.txt");
        assert_eq!(file.lines[0].file_path.as_deref(), Some("hello.txt"));
        assert_eq!(
            body(&file.lines),
            vec![
                (' ', "line one".to_string()),
                ('-', "line two".to_string()),
                ('+', "line two changed".to_string()),
                (' ', "line three".to_string()),
                ('+', "line four".to_string()),
            ]
        );

        let deleted = file.lines.iter().find(|l| l.prefix == '-').unwrap();
        assert_eq!(deleted.source, LineSource::DeletedBase);
        assert_eq!(deleted.old_line(), Some(2));
        assert_eq!(deleted.line_number, None);

        let added = file.lines.iter().find(|l| l.content == "line four").unwrap();
        assert_eq!(added.source, LineSource::Committed);
        assert_eq!(added.line_number, Some(4));
        assert_eq!(added.old_line(), None);

        let ctx = file.lines.iter().find(|l| l.content == "line one").unwrap();
        assert_eq!(ctx.source, LineSource::Base);
        assert_eq!(ctx.line_number, Some(1));
        assert_eq!(ctx.old_line(), Some(1));
    }

    #[test]
    fn multiple_files_are_split_correctly() {
        let parsed = parse_patch(
            "diff --git a/a.txt b/a.txt\n--- a/a.txt\n+++ b/a.txt\n\
             @@ -1 +1 @@\n-a\n+b\n\
             diff --git a/b.txt b/b.txt\n--- b/b.txt\n+++ b/b.txt\n\
             @@ -1 +1 @@\n-c\n+d\n",
        )
        .unwrap();
        assert_eq!(parsed.files.len(), 2);
        assert_eq!(parsed.files[0].lines[0].content, "a.txt");
        assert_eq!(parsed.files[1].lines[0].content, "b.txt");
        // Flat lines carry each file plus a separator blank line.
        assert_eq!(parsed.lines.len(), 4 + 4);
    }

    #[test]
    fn bare_headers_without_diff_git_are_accepted() {
        let file = one_file("--- old.txt\n+++ new.txt\n@@ -1 +1 @@\n-a\n+b\n");
        // Different --- and +++ paths read as a rename.
        assert_eq!(file.lines[0].content, "old.txt → new.txt");
        assert_eq!(file.old_path.as_deref(), Some("old.txt"));
    }

    #[test]
    fn an_added_file_is_marked_new() {
        let file = one_file(
            "diff --git a/new.txt b/new.txt\n\
             new file mode 100644\n\
             index 0000000..e69de29\n\
             --- /dev/null\n\
             +++ b/new.txt\n\
             @@ -0,0 +1,2 @@\n\
             +hello\n\
             +world\n",
        );
        assert_eq!(file.lines[0].content, "new.txt");
        assert_eq!(body(&file.lines), vec![('+', "hello".to_string()), ('+', "world".to_string())]);
        let first = &file.lines[1];
        assert_eq!(first.line_number, Some(1));
        assert_eq!(first.old_line(), None);
    }

    #[test]
    fn a_deleted_file_header_counts_deletions() {
        let file = one_file(
            "diff --git a/gone.txt b/gone.txt\n\
             deleted file mode 100644\n\
             index 8d4a1f2..0000000\n\
             --- a/gone.txt\n\
             +++ /dev/null\n\
             @@ -1,2 +0,0 @@\n\
             -bye\n\
             -now\n",
        );
        assert_eq!(file.lines[0].content, "gone.txt (deleted, -2)");
        assert_eq!(body(&file.lines), vec![('-', "bye".to_string()), ('-', "now".to_string())]);
        let first = &file.lines[1];
        assert_eq!(first.old_line(), Some(1));
        assert_eq!(first.line_number, None);
    }

    #[test]
    fn a_renamed_file_keeps_both_paths() {
        let file = one_file(
            "diff --git a/old.txt b/new.txt\n\
             similarity index 95%\n\
             rename from old.txt\n\
             rename to new.txt\n\
             --- a/old.txt\n\
             +++ b/new.txt\n\
             @@ -1 +1 @@\n\
             -same\n\
             +same but changed\n",
        );
        assert_eq!(file.lines[0].content, "old.txt → new.txt");
        assert_eq!(file.old_path.as_deref(), Some("old.txt"));
        assert_eq!(file.lines[0].file_path.as_deref(), Some("new.txt"));
        assert!(file.is_rename());
    }

    #[test]
    fn a_pure_rename_survives_with_only_a_header() {
        let file = one_file(
            "diff --git a/old.txt b/new.txt\n\
             similarity index 100%\n\
             rename from old.txt\n\
             rename to new.txt\n",
        );
        assert_eq!(file.lines.len(), 1);
        assert_eq!(file.lines[0].content, "old.txt → new.txt");
        assert!(file.is_rename());
    }

    #[test]
    fn no_newline_markers_are_ignored() {
        let file = one_file(
            "--- a/x.txt\n+++ b/x.txt\n@@ -1 +1 @@\n\
             -old\n\
             \\ No newline at end of file\n\
             +new\n\
             \\ No newline at end of file\n",
        );
        assert_eq!(body(&file.lines), vec![('-', "old".to_string()), ('+', "new".to_string())]);
    }

    #[test]
    fn binary_files_differ_becomes_a_one_line_notice() {
        let file = one_file(
            "diff --git a/logo.png b/logo.png\n\
             index 1234567..89abcde 100644\n\
             Binary files a/logo.png and b/logo.png differ\n",
        );
        assert_eq!(file.lines[0].content, "logo.png");
        assert_eq!(file.lines[1].content, "[binary file]");
        assert_eq!(file.lines.len(), 2);
    }

    #[test]
    fn git_binary_patch_becomes_a_one_line_notice_and_skips_its_data() {
        let parsed = parse_patch(
            "diff --git a/data.bin b/data.bin\n\
             index 1234567..89abcde 100644\n\
             GIT binary patch\n\
             literal 123\n\
             zc${Vn!somebase85data\n\
             diff --git a/after.txt b/after.txt\n\
             --- a/after.txt\n\
             +++ b/after.txt\n\
             @@ -1 +1 @@\n\
             -a\n\
             +b\n",
        )
        .unwrap();
        assert_eq!(parsed.files.len(), 2);
        assert_eq!(parsed.files[0].lines[1].content, "[binary file]");
        assert_eq!(parsed.files[1].lines[0].content, "after.txt");
        assert_eq!(parsed.files[1].lines[2].content, "b");
    }

    #[test]
    fn hunks_with_a_zero_length_side_are_parsed() {
        // Zero old side: a pure addition at the top of a file.
        let parsed =
            parse_patch("--- a/x.txt\n+++ b/x.txt\n@@ -0,0 +1 @@\n+top\n@@ -2 +3 @@\n-mid\n+mid\n")
                .unwrap();
        let lines = &parsed.files[0].lines;
        assert_eq!(lines[1].content, "top");
        assert_eq!(lines[1].line_number, Some(1));

        // Zero new side: a pure deletion.
        let parsed = parse_patch("--- a/y.txt\n+++ b/y.txt\n@@ -5 +0,0 @@\n-gone\n").unwrap();
        let lines = &parsed.files[0].lines;
        assert_eq!(lines[1].content, "gone");
        assert_eq!(lines[1].old_line(), Some(5));
    }

    #[test]
    fn paths_with_spaces_and_timestamps_are_kept() {
        let file = one_file(
            "--- a/dir with space/file name.txt\t2024-01-01 10:00:00\n\
             +++ b/dir with space/file name.txt\t2024-01-02 10:00:00\n\
             @@ -1 +1 @@\n\
             -a\n\
             +b\n",
        );
        assert_eq!(file.lines[0].content, "dir with space/file name.txt");
    }

    #[test]
    fn a_malformed_hunk_header_names_its_line() {
        let err = parse_patch("--- a/x\n+++ b/x\n@@ garbage @@\n").unwrap_err();
        assert_eq!(err.line, Some(3), "{err}");
        let err = parse_patch("--- a/x\n+++ b/x\n@@ -1,2 @@\n").unwrap_err();
        assert_eq!(err.line, Some(3), "{err}");
    }

    #[test]
    fn a_truncated_hunk_names_the_end_of_input() {
        let err = parse_patch("--- a/x\n+++ b/x\n@@ -1,2 +1,2 @@\n-a\n").unwrap_err();
        assert!(err.line.is_some(), "{err}");
        assert!(err.message.contains("hunk"), "{err}");
    }

    #[test]
    fn lines_outside_any_file_are_an_error() {
        let err = parse_patch("hello there\n").unwrap_err();
        assert_eq!(err.line, Some(1), "{err}");
        assert!(err.message.contains("header"), "{err}");
    }

    #[test]
    fn body_lines_with_a_bad_prefix_are_an_error() {
        let err = parse_patch("--- a/x\n+++ b/x\n@@ -1 +1 @@\n>bad\n").unwrap_err();
        assert_eq!(err.line, Some(4), "{err}");
    }

    #[test]
    fn more_body_lines_than_the_header_counts_is_an_error() {
        let err = parse_patch("--- a/x\n+++ b/x\n@@ -1 +1 @@\n-a\n+b\n-extra\n").unwrap_err();
        assert_eq!(err.line, Some(6), "{err}");
    }

    #[test]
    fn hostile_hunk_header_numbers_are_refused_with_a_line_number() {
        // A start at usize::MAX: start + count overflows on the first body line.
        let err = parse_patch(
            "--- a/x\n+++ b/x\n@@ -18446744073709551615 +18446744073709551615 @@\n-x\n",
        )
        .unwrap_err();
        assert_eq!(err.line, Some(3), "{err}");
        assert!(err.message.contains("impossible hunk header"), "{err}");

        // Counts at usize::MAX: no input could ever deliver them.
        let err = parse_patch(
            "--- a/x\n+++ b/x\n@@ -1,18446744073709551615 +1,18446744073709551615 @@\n-a\n",
        )
        .unwrap_err();
        assert_eq!(err.line, Some(3), "{err}");
        assert!(err.message.contains("impossible hunk header"), "{err}");

        // A start + count that overflows by exactly one.
        let err = parse_patch("--- a/x\n+++ b/x\n@@ -18446744073709551614,2 +1,2 @@\n-x\n-y\n")
            .unwrap_err();
        assert_eq!(err.line, Some(3), "{err}");
        assert!(err.message.contains("impossible hunk header"), "{err}");

        // A count larger than the whole input, with no overflow at all.
        let err = parse_patch("--- a/x\n+++ b/x\n@@ -1,5 +1,5 @@\n-a\n+b\n").unwrap_err();
        assert_eq!(err.line, Some(3), "{err}");
        assert!(err.message.contains("impossible hunk header"), "{err}");
    }

    #[test]
    fn a_body_line_beyond_a_zero_count_hunk_exceeds_its_counts() {
        let err = parse_patch("--- a/x\n+++ b/x\n@@ -0,0 +0,0 @@\n+x\n").unwrap_err();
        assert_eq!(err.line, Some(4), "{err}");
        assert!(err.message.contains("addition exceeds"), "{err}");
        let err = parse_patch("--- a/x\n+++ b/x\n@@ -0,0 +0,0 @@\n-x\n").unwrap_err();
        assert_eq!(err.line, Some(4), "{err}");
        assert!(err.message.contains("deletion exceeds"), "{err}");
        let err = parse_patch("--- a/x\n+++ b/x\n@@ -0,0 +0,0 @@\n\x20x\n").unwrap_err();
        assert_eq!(err.line, Some(4), "{err}");
        assert!(err.message.contains("context line exceeds"), "{err}");
    }

    #[test]
    fn an_unrecognized_header_line_is_an_error() {
        let err = parse_patch("diff --git a/x b/x\nfrobnicate yes\n").unwrap_err();
        assert_eq!(err.line, Some(2), "{err}");
    }

    #[test]
    fn empty_input_is_an_empty_diff() {
        let parsed = parse_patch("").unwrap();
        assert!(parsed.files.is_empty());
        assert!(parsed.lines.is_empty());
    }

    #[test]
    fn the_input_size_cap_refuses_oversized_patches() {
        let big = "x".repeat(MAX_PATCH_BYTES + 1);
        let err = read_patch(big.as_bytes()).unwrap_err();
        assert!(err.message.contains("limit"), "{err}");
        assert!(err.line.is_none());
    }

    #[test]
    fn read_patch_accepts_input_at_the_cap() {
        let text = "diff --git a/x b/x\n";
        let padded = format!("{text}{}", "\n".repeat(MAX_PATCH_BYTES - text.len()));
        assert!(read_patch(padded.as_bytes()).is_ok());
    }

    /// Exactly `MAX_PATCH_BYTES` is the whole patch; one more byte is the size
    /// error. Inputs are built from the constant, so this stays green if the
    /// constant's factors change. `max_patch_bytes_is_sixteen_mib` pins them.
    #[test]
    fn read_patch_accepts_exactly_the_cap_and_refuses_one_byte_over() {
        let at_cap = "a".repeat(MAX_PATCH_BYTES);
        assert_eq!(read_patch(at_cap.as_bytes()).unwrap(), at_cap);

        let over = "b".repeat(MAX_PATCH_BYTES + 1);
        let err = read_patch(over.as_bytes()).unwrap_err();
        assert!(err.line.is_none());
        assert!(err.message.contains(&format!("{MAX_PATCH_BYTES} byte limit")), "{err}");
    }

    /// 16 MiB. `--help` and the README describe `--patch` without a second
    /// figure; the comments source is the documented "16 MiB" cap
    /// (`README.md`), and `16 * 1024 * 1024` is that same size: 16_777_216.
    /// Either `*` replaced by `+` is a different number.
    #[test]
    fn max_patch_bytes_is_sixteen_mib() {
        assert_eq!(MAX_PATCH_BYTES, 16_777_216);
    }

    #[test]
    fn read_patch_source_reads_a_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("change.diff");
        std::fs::write(&path, "--- a/x\n+++ b/x\n@@ -1 +1 @@\n-a\n+b\n").unwrap();
        let text = read_patch_source(path.to_str().unwrap()).unwrap();
        let parsed = parse_patch(&text).unwrap();
        assert_eq!(parsed.files.len(), 1);
        assert_eq!(parsed.files[0].lines[0].content, "x");
        assert_eq!(
            body(&parsed.files[0].lines),
            vec![('-', "a".to_string()), ('+', "b".to_string())]
        );

        let err = read_patch_source(dir.path().join("missing.diff").to_str().unwrap()).unwrap_err();
        assert!(err.message.contains("missing.diff"), "{err}");
    }

    /// Short reads must be concatenated. A reader that returns a few bytes at a
    /// time still yields the whole patch.
    #[test]
    fn read_patch_assembles_short_reads() {
        struct Chunks<'a> {
            data: &'a [u8],
            size: usize,
        }
        impl Read for Chunks<'_> {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                if self.data.is_empty() {
                    return Ok(0);
                }
                let n = self.size.min(self.data.len()).min(buf.len());
                buf[..n].copy_from_slice(&self.data[..n]);
                self.data = &self.data[n..];
                Ok(n)
            }
        }
        let text = "--- a/x\n+++ b/x\n@@ -1 +1 @@\n-a\n+b\n";
        let got = read_patch(Chunks { data: text.as_bytes(), size: 3 }).unwrap();
        assert_eq!(got, text);
    }

    /// A hunk that ends early names how many body lines are still missing,
    /// pluralized, and the 1-based line of the last input line.
    #[test]
    fn a_truncated_hunk_names_how_many_lines_are_missing() {
        // `\` annotations count toward the header's "lines left" check but do
        // not fill the hunk, so the counts are legal and the early end is real.
        let err = parse_patch(
            "--- a/x\n\
             +++ b/x\n\
             @@ -1,2 +1,2 @@\n\
             -a\n\
             \\ No newline at end of file\n\
             \\ No newline at end of file\n\
             \\ No newline at end of file\n",
        )
        .unwrap_err();
        assert_eq!(err.line, Some(7), "{err}");
        assert!(err.message.contains("3 more lines"), "{err}");
    }

    #[test]
    fn a_second_bare_file_follows_a_finished_hunk() {
        let parsed = parse_patch(
            "--- a/a.txt\n+++ b/a.txt\n@@ -1 +1 @@\n-a\n+b\n\
             --- a/b.txt\n+++ b/b.txt\n@@ -1 +1 @@\n-c\n+d\n",
        )
        .unwrap();
        assert_eq!(parsed.files.len(), 2);
        assert_eq!(parsed.files[0].lines[0].content, "a.txt");
        assert_eq!(parsed.files[1].lines[0].content, "b.txt");
        assert_eq!(parsed.files[1].lines.last().unwrap().content, "d");
    }

    #[test]
    fn quoted_diff_git_paths_keep_their_spaces() {
        let parsed = parse_patch("diff --git \"a/old name.txt\" \"b/new name.txt\"\n").unwrap();
        assert_eq!(parsed.files.len(), 1);
        assert_eq!(parsed.files[0].lines[0].content, "old name.txt → new name.txt");
    }

    #[test]
    fn a_context_line_on_a_spent_side_is_refused() {
        // Old side is already spent by the deletion; the context line still
        // has to fit the new side. Both sides being zero is a different error.
        let err = parse_patch("--- a/x\n+++ b/x\n@@ -1 +1,2 @@\n-old\n new\n").unwrap_err();
        assert_eq!(err.line, Some(5), "{err}");
        assert!(err.message.contains("context line exceeds"), "{err}");
    }

    #[test]
    fn a_dev_null_old_side_is_a_new_file_even_when_git_names_differ() {
        let file = one_file(
            "diff --git a/oldname b/newname\n\
             --- /dev/null\n\
             +++ b/newname\n\
             @@ -0,0 +1 @@\n\
             +hi\n",
        );
        assert_eq!(file.lines[0].content, "newname");
        assert!(!file.is_rename(), "a new file is not a rename");
    }

    #[test]
    fn a_dev_null_new_side_is_a_deletion_and_not_a_rename() {
        let file = one_file(
            "diff --git a/oldname b/newname\n\
             --- a/oldname\n\
             +++ /dev/null\n\
             @@ -1 +0,0 @@\n\
             -bye\n",
        );
        assert_eq!(file.lines[0].content, "oldname (deleted, -1)");
        assert!(!file.is_rename(), "a deletion is not a rename");
    }

    #[test]
    fn a_bare_dash_without_a_new_side_is_not_a_file() {
        let parsed = parse_patch("--- only\n").unwrap();
        assert!(parsed.files.is_empty());
    }

    #[test]
    fn a_second_dash_while_headers_are_open_starts_another_file() {
        let parsed = parse_patch(
            "diff --git a/a.txt b/a.txt\n\
             --- a/a.txt\n\
             --- a/b.txt\n\
             +++ b/b.txt\n\
             @@ -1 +1 @@\n\
             -a\n\
             +b\n",
        )
        .unwrap();
        assert_eq!(parsed.files.len(), 2);
        assert_eq!(parsed.files[0].lines[0].content, "a.txt");
        assert_eq!(parsed.files[1].lines[0].content, "b.txt");
    }

    #[test]
    fn an_empty_hunk_ends_the_file_so_the_next_header_starts_another() {
        let parsed = parse_patch(
            "diff --git a/a.txt b/a.txt\n\
             @@ -0,0 +0,0 @@\n\
             --- a/b.txt\n\
             +++ b/b.txt\n\
             @@ -1 +1 @@\n\
             -x\n\
             +y\n",
        )
        .unwrap();
        assert_eq!(parsed.files.len(), 2);
        assert_eq!(parsed.files[0].lines[0].content, "a.txt");
        assert_eq!(parsed.files[1].lines[0].content, "b.txt");
        assert_eq!(parsed.files[1].lines.last().unwrap().content, "y");
    }

    #[test]
    fn a_second_plus_header_is_refused() {
        let err = parse_patch("--- a/x\n+++ b/x\n+++ b/y\n@@ -1 +1 @@\n-a\n+b\n").unwrap_err();
        assert_eq!(err.line, Some(3), "{err}");
        assert!(err.message.contains("duplicate +++"), "{err}");
    }

    #[test]
    fn mode_and_dissimilarity_headers_stay_with_the_file() {
        let file = one_file(
            "diff --git a/x.txt b/x.txt\n\
             old mode 100644\n\
             new mode 100755\n\
             dissimilarity index 1%\n\
             --- a/x.txt\n\
             +++ b/x.txt\n\
             @@ -1 +1 @@\n\
             -a\n\
             +b\n",
        );
        assert_eq!(file.lines[0].content, "x.txt");
        assert_eq!(body(&file.lines), vec![('-', "a".to_string()), ('+', "b".to_string())]);
    }

    #[test]
    fn git_c_quoted_and_asymmetric_rename_headers_unquote_cleanly() {
        let file = one_file(
            "diff --git a/plain_old.txt \"b/caf\\303\\251\\t\\\"renamed\\\".txt\"\n\
             similarity index 90%\n\
             rename from plain_old.txt\n\
             rename to \"caf\\303\\251\\t\\\"renamed\\\".txt\"\n\
             --- a/plain_old.txt\n\
             +++ \"b/caf\\303\\251\\t\\\"renamed\\\".txt\"\n\
             @@ -1 +1 @@\n\
             -old\n\
             +new\n",
        );
        assert_eq!(file.old_path.as_deref(), Some("plain_old.txt"));
        assert_eq!(file.lines[0].file_path.as_deref(), Some("café\t\"renamed\".txt"));
    }

    /// The expected (prefix, content, old line, new line) tuples a set of
    /// DiffLines yields after a round trip through `crate::patch::generate_patch`
    /// — mirroring its mapping (a modified line becomes `-old` then `+new`;
    /// header, canceled and elided lines are skipped) and its hunk inclusion
    /// rule (a line survives only as a change or within 3 lines of one). The
    /// line numbers mirror the running counters the generator assigns to its
    /// patch lines, which its hunk headers then preserve.
    fn expected_round_trip(
        lines: &[DiffLine],
    ) -> Vec<(char, String, Option<usize>, Option<usize>)> {
        let mut patch_lines: Vec<(char, String, Option<usize>, Option<usize>)> = Vec::new();
        let (mut old_num, mut new_num) = (0usize, 0usize);
        for line in lines {
            match line.source {
                LineSource::Base => {
                    if let Some(old) = &line.old_content {
                        old_num += 1;
                        new_num += 1;
                        patch_lines.push(('-', old.trim_end().to_string(), Some(old_num), None));
                        patch_lines.push(('+', line.content.clone(), None, Some(new_num)));
                    } else {
                        old_num += 1;
                        new_num += 1;
                        patch_lines.push((' ', line.content.clone(), Some(old_num), Some(new_num)));
                    }
                }
                LineSource::Committed | LineSource::Staged | LineSource::Unstaged => {
                    new_num += 1;
                    patch_lines.push(('+', line.content.clone(), None, Some(new_num)));
                }
                LineSource::DeletedBase
                | LineSource::DeletedCommitted
                | LineSource::DeletedStaged => {
                    old_num += 1;
                    patch_lines.push(('-', line.content.clone(), Some(old_num), None));
                }
                _ => {}
            }
        }

        let is_change = |p: &(char, String, Option<usize>, Option<usize>)| p.0 == '+' || p.0 == '-';
        let mut included = vec![false; patch_lines.len()];
        for (i, p) in patch_lines.iter().enumerate() {
            if is_change(p) {
                for item in included
                    .iter_mut()
                    .take((i + 4).min(patch_lines.len()))
                    .skip(i.saturating_sub(3))
                {
                    *item = true;
                }
            }
        }

        patch_lines.into_iter().zip(included).filter(|(_, inc)| *inc).map(|(p, _)| p).collect()
    }

    fn make_line(source: LineSource, content: &str, old: Option<&str>) -> DiffLine {
        let prefix = match source {
            LineSource::Base => ' ',
            LineSource::Committed | LineSource::Staged | LineSource::Unstaged => '+',
            LineSource::DeletedBase | LineSource::DeletedCommitted | LineSource::DeletedStaged => {
                '-'
            }
            _ => ' ',
        };
        let mut line =
            DiffLine::new(source, content.to_string(), prefix, None).with_file_path("f.rs");
        if let Some(old) = old {
            line.old_content = Some(old.to_string());
        }
        line
    }

    /// One line kind the round-trip property can draw.
    #[derive(Clone, Copy, Debug)]
    enum SpecOp {
        Context,
        Modified,
        Added(LineSource),
        Removed(LineSource),
        Skipped(LineSource),
        Header,
    }

    fn build_spec_lines(ops: &[SpecOp]) -> Vec<DiffLine> {
        let mut lines = Vec::new();
        let mut seq = 0usize;
        for &op in ops {
            seq += 1;
            match op {
                SpecOp::Context => {
                    lines.push(make_line(LineSource::Base, &format!("ctx-{seq}"), None));
                }
                SpecOp::Modified => {
                    let mut line = make_line(
                        LineSource::Base,
                        &format!("new-{seq}"),
                        Some(&format!("old-{seq}")),
                    );
                    line.change_source = Some(LineSource::Committed);
                    lines.push(line);
                }
                SpecOp::Added(source) => {
                    lines.push(make_line(source, &format!("add-{seq}"), None));
                }
                SpecOp::Removed(source) => {
                    lines.push(make_line(source, &format!("rem-{seq}"), None));
                }
                SpecOp::Skipped(source) => {
                    lines.push(make_line(source, &format!("skip-{seq}"), None));
                }
                SpecOp::Header => {
                    lines.push(DiffLine::file_header("f.rs"));
                }
            }
        }
        lines
    }

    proptest::proptest! {
        #![proptest_config(proptest::prelude::ProptestConfig {
            cases: 64,
            failure_persistence: None,
            .. proptest::prelude::ProptestConfig::default()
        })]

        /// branchdiff's own patch output parsed back gives the same lines.
        #[test]
        fn own_patch_output_parses_back_to_the_same_lines(
            ops in proptest::collection::vec(
                proptest::sample::select(vec![
                    SpecOp::Context,
                    SpecOp::Modified,
                    SpecOp::Added(LineSource::Committed),
                    SpecOp::Added(LineSource::Staged),
                    SpecOp::Added(LineSource::Unstaged),
                    SpecOp::Removed(LineSource::DeletedBase),
                    SpecOp::Removed(LineSource::DeletedCommitted),
                    SpecOp::Removed(LineSource::DeletedStaged),
                    SpecOp::Skipped(LineSource::CanceledCommitted),
                    SpecOp::Skipped(LineSource::CanceledStaged),
                    SpecOp::Header,
                ]),
                1..24usize,
            )
        ) {
            let lines = build_spec_lines(&ops);
            let patch = crate::patch::generate_patch(&lines);
            let expected = expected_round_trip(&lines);
            if expected.is_empty() {
                proptest::prop_assert!(patch.is_empty(), "patch: {}", patch);
                return Ok(());
            }

            match parse_patch(&patch) {
                Ok(parsed) => {
                    proptest::prop_assert_eq!(parsed.files.len(), 1, "patch: {}", patch);
                    let got = body_with_numbers(&parsed.files[0].lines);
                    proptest::prop_assert_eq!(got, expected, "patch: {}", patch);
                }
                Err(e) => {
                    proptest::prop_assert!(
                        false,
                        "failed to parse our own patch: {} in: {}", e, patch
                    );
                }
            }
        }
    }
}
