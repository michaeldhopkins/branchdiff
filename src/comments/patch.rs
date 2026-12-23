//! Review comments in `--diff` output.
//!
//! A unified patch has no place for comments inside a hunk, but `git apply`
//! and `patch` skip any text before a file's `diff --git` header. So each
//! file's comments are written as `#` lines just before that file's patch,
//! and the patch still applies.

use std::fmt::Write as _;
use std::ops::Range;

use crate::diff::{DiffLine, FileDiff, LineSource};
use crate::patch::generate_patch;
use crate::patch_input::{
    SideHeaderBytes, parse_diff_git_bytes, parse_marker_bytes, unquote_git_path_bytes,
};

use super::anchor::anchor_comments_for_single_file;
use super::render::body_rows;
use super::sanitize::printable;
use super::{AnchoredComments, ReviewComment, anchor_comments, ensure_commented_files};

/// The `--diff` patch for `lines`, with the comments anchored to each file
/// written before that file's patch. Without comments it is `generate_patch`.
pub fn generate_patch_with_comments(lines: &[DiffLine], comments: &AnchoredComments) -> String {
    if comments.is_empty() {
        return generate_patch(lines);
    }
    let mut out = String::new();
    for range in file_ranges(lines) {
        write_comment_block(&mut out, lines, comments, range.clone());
        out.push_str(&generate_patch(&lines[range]));
    }
    out
}

/// Index ranges of `lines`, one per file, each starting at its header.
fn file_ranges(lines: &[DiffLine]) -> Vec<Range<usize>> {
    let mut starts: Vec<usize> = lines
        .iter()
        .enumerate()
        .filter(|(_, line)| line.source == LineSource::FileHeader)
        .map(|(idx, _)| idx)
        .collect();
    if starts.first() != Some(&0) {
        starts.insert(0, 0);
    }
    let ends = starts.iter().skip(1).copied().chain(std::iter::once(lines.len()));
    starts
        .iter()
        .copied()
        .zip(ends)
        .map(|(start, end)| start..end)
        .filter(|r| !r.is_empty())
        .collect()
}

fn write_comment_block(
    out: &mut String,
    lines: &[DiffLine],
    comments: &AnchoredComments,
    range: Range<usize>,
) {
    let header = &lines[range.start];
    let path = header.file_path.as_deref().unwrap_or(&header.content);
    for idx in range {
        let Some(list) = comments.for_line(idx) else { continue };
        for anchored in list {
            let _ =
                writeln!(out, "# 💬 {} · {}", printable(path), printable(&anchored.header_label()));
            for row in body_rows(anchored) {
                let _ = writeln!(out, "# │ {row}");
            }
        }
    }
}

/// Anchor `comments` onto raw `git diff` bytes split at `diff --git ` file
/// boundaries, prepending `#` comment lines before each matching file while
/// preserving every patch byte verbatim.
pub fn prepend_comments_to_raw_patch(raw_patch: &[u8], comments: &[ReviewComment]) -> Vec<u8> {
    if comments.is_empty() {
        return raw_patch.to_vec();
    }

    let (prefix, sections) = split_raw_diff_sections(raw_patch);
    let section_paths: Vec<RawSectionPaths> =
        sections.iter().map(|s| extract_raw_section_paths(s)).collect();
    let files: Vec<FileDiff> = sections
        .iter()
        .zip(section_paths.iter())
        .map(|(s, paths)| file_diff_for_section(s, paths))
        .collect();

    let mut per_section: Vec<Vec<ReviewComment>> = vec![Vec::new(); sections.len()];
    let mut unmatched: Vec<ReviewComment> = Vec::new();
    for comment in comments {
        let c_bytes = comment.path.as_bytes();
        let matched = section_paths
            .iter()
            .position(|p| p.matches(c_bytes, false))
            .or_else(|| section_paths.iter().position(|p| p.matches(c_bytes, true)));
        match matched {
            Some(idx) => per_section[idx].push(comment.clone()),
            None => unmatched.push(comment.clone()),
        }
    }

    let mut out = Vec::with_capacity(raw_patch.len() + comments.len() * 64);
    out.extend_from_slice(prefix);

    let mut block = String::new();
    for (idx, section) in sections.iter().enumerate() {
        if !per_section[idx].is_empty() {
            let file_lines = &files[idx].lines;
            let anchored = anchor_comments_for_single_file(file_lines, &per_section[idx]);
            block.clear();
            write_comment_block(&mut block, file_lines, &anchored, 0..file_lines.len());
            out.extend_from_slice(block.as_bytes());
        }
        out.extend_from_slice(section);
    }

    if !unmatched.is_empty() {
        let mut extra_files = Vec::new();
        ensure_commented_files(&mut extra_files, &unmatched);
        let mut all_lines = Vec::new();
        let mut ranges = Vec::with_capacity(extra_files.len());
        for file in &extra_files {
            let start = all_lines.len();
            all_lines.extend(file.lines.iter().cloned());
            ranges.push(start..all_lines.len());
        }
        let anchored = anchor_comments(&all_lines, &unmatched);
        for range in ranges {
            block.clear();
            write_comment_block(&mut block, &all_lines, &anchored, range);
            out.extend_from_slice(block.as_bytes());
        }
    }

    out
}

fn split_raw_diff_sections(raw: &[u8]) -> (&[u8], Vec<&[u8]>) {
    let mut starts = Vec::new();
    let mut offset = 0;
    for line in raw.split_inclusive(|&b| b == b'\n') {
        if line.starts_with(b"diff --git ") {
            starts.push(offset);
        }
        offset += line.len();
    }
    if starts.is_empty() {
        return (raw, Vec::new());
    }
    let prefix = &raw[..starts[0]];
    let mut sections = Vec::with_capacity(starts.len());
    for i in 0..starts.len() {
        let end = starts.get(i + 1).copied().unwrap_or(raw.len());
        sections.push(&raw[starts[i]..end]);
    }
    (prefix, sections)
}

struct RawSectionPaths {
    old: Option<Vec<u8>>,
    new: Vec<u8>,
}

impl RawSectionPaths {
    fn matches(&self, comment_bytes: &[u8], normalize_backslashes: bool) -> bool {
        paths_match_bytes(&self.new, comment_bytes, normalize_backslashes)
            || self
                .old
                .as_deref()
                .is_some_and(|old| paths_match_bytes(old, comment_bytes, normalize_backslashes))
    }
}

fn trim_leading_ws(b: &[u8]) -> &[u8] {
    let start = b.iter().position(|c| !c.is_ascii_whitespace()).unwrap_or(b.len());
    &b[start..]
}

fn normalize_path_bytes(raw: &[u8], normalize_backslashes: bool) -> Vec<u8> {
    let owned;
    let buf = if normalize_backslashes {
        owned = raw.iter().map(|&b| if b == b'\\' { b'/' } else { b }).collect::<Vec<_>>();
        owned.as_slice()
    } else {
        raw
    };
    let mut s = trim_leading_ws(buf);
    while let Some(rest) = s.strip_prefix(b"./").or_else(|| s.strip_prefix(b"/")) {
        s = trim_leading_ws(rest);
    }
    s.to_vec()
}

fn paths_match_bytes(diff_bytes: &[u8], comment_bytes: &[u8], normalize_backslashes: bool) -> bool {
    let d = normalize_path_bytes(diff_bytes, normalize_backslashes);
    let c = normalize_path_bytes(comment_bytes, normalize_backslashes);
    if d == c {
        return true;
    }
    if c.strip_prefix(b"a/").or_else(|| c.strip_prefix(b"b/")) == Some(d.as_slice()) {
        return true;
    }
    if d.strip_prefix(b"a/").or_else(|| d.strip_prefix(b"b/")) == Some(c.as_slice()) {
        return true;
    }
    false
}

fn extract_raw_section_paths(section: &[u8]) -> RawSectionPaths {
    let mut old_path: Option<Vec<u8>> = None;
    let mut new_path: Option<Vec<u8>> = None;
    let mut git_old: Option<Vec<u8>> = None;
    let mut git_new: Option<Vec<u8>> = None;

    for raw_line in section.split(|&b| b == b'\n') {
        let line = raw_line.strip_suffix(b"\r").unwrap_or(raw_line);
        if line.starts_with(b"@@ ") || line == b"GIT binary patch" {
            break;
        }
        if let Some(paths) = parse_diff_git_bytes(line) {
            git_old = paths.old;
            git_new = paths.new;
        } else if let Some(rest) =
            line.strip_prefix(b"rename from ").or_else(|| line.strip_prefix(b"copy from "))
        {
            old_path = Some(unquote_git_path_bytes(rest));
        } else if let Some(rest) =
            line.strip_prefix(b"rename to ").or_else(|| line.strip_prefix(b"copy to "))
        {
            new_path = Some(unquote_git_path_bytes(rest));
        } else if let Some(SideHeaderBytes::Path(p)) = parse_marker_bytes(line, b"---") {
            old_path.get_or_insert(p);
        } else if let Some(SideHeaderBytes::Path(p)) = parse_marker_bytes(line, b"+++") {
            new_path.get_or_insert(p);
        }
    }

    let old_resolved = old_path.or(git_old);
    let new_resolved = new_path.or(git_new).or_else(|| old_resolved.clone()).unwrap_or_default();
    RawSectionPaths { old: old_resolved, new: new_resolved }
}

fn file_diff_for_section(section: &[u8], paths: &RawSectionPaths) -> FileDiff {
    let lossy = String::from_utf8_lossy(section);
    if let Ok(parsed) = crate::patch_input::parse_patch(&lossy)
        && let Some(file) = parsed.files.into_iter().next()
    {
        return file;
    }
    let new_str = String::from_utf8_lossy(&paths.new).into_owned();
    FileDiff::new(vec![DiffLine::file_header(&new_str)])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::comments::{CommentSide, ReviewComment, anchor_comments, ensure_commented_files};
    use crate::diff::{DiffInput, FileDiff, compute_four_way_diff};

    fn comment(path: &str, line: Option<usize>, side: CommentSide, body: &str) -> ReviewComment {
        ReviewComment {
            path: path.into(),
            start_line: line,
            end_line: line,
            side,
            body: body.into(),
            author: None,
            suggestion: None,
            outdated: false,
        }
    }

    fn two_file_lines(comments: &[ReviewComment]) -> Vec<DiffLine> {
        let mut files: Vec<FileDiff> = ["a.txt", "b.txt"]
            .iter()
            .map(|path| {
                compute_four_way_diff(DiffInput {
                    path,
                    base: Some("one\ntwo\nthree\n"),
                    head: Some("one\ntwo\nthree\n"),
                    index: Some("one\ntwo\nthree\n"),
                    working: Some("one\nTWO\nthree\n"),
                    old_path: None,
                })
            })
            .collect();
        ensure_commented_files(&mut files, comments);
        files.into_iter().flat_map(|f| f.lines).collect()
    }

    fn without_comment_lines(patch: &str) -> String {
        patch.lines().filter(|l| !l.starts_with("# ")).map(|l| format!("{l}\n")).collect()
    }

    #[test]
    fn comments_go_before_their_files_patch_and_leave_the_patch_unchanged() {
        let comments = vec![
            comment("b.txt", Some(2), CommentSide::New, "on b\nsecond line"),
            comment("a.txt", Some(2), CommentSide::Old, "on a"),
            comment("c.txt", Some(9), CommentSide::New, "untouched"),
        ];
        let lines = two_file_lines(&comments);
        let anchored = anchor_comments(&lines, &comments);
        let patch = generate_patch_with_comments(&lines, &anchored);

        assert_eq!(without_comment_lines(&patch), generate_patch(&lines), "{patch}");
        let a_comment = patch.find("# 💬 a.txt · old line 2").expect(&patch);
        let a_diff = patch.find("diff --git a/a.txt").expect(&patch);
        let b_comment = patch.find("# 💬 b.txt · new line 2").expect(&patch);
        let b_diff = patch.find("diff --git a/b.txt").expect(&patch);
        assert!(a_comment < a_diff && a_diff < b_comment && b_comment < b_diff, "{patch}");
        assert!(patch.contains("# │ on b\n# │ second line\n"), "{patch}");
        assert!(
            patch.contains("# 💬 c.txt · new line 9, outside diff\n# │ untouched\n"),
            "{patch}"
        );
    }

    #[test]
    fn without_comments_the_patch_is_the_plain_patch() {
        let lines = two_file_lines(&[]);
        let patch = generate_patch_with_comments(&lines, &AnchoredComments::default());
        assert_eq!(patch, generate_patch(&lines));
        assert!(!patch.is_empty());
    }

    #[test]
    fn control_characters_in_comments_never_reach_the_patch() {
        let comments = vec![comment(
            "a.txt\x1b[2J",
            None,
            CommentSide::New,
            "x\x1b]0;t\x07\rdiff --git a/z b/z",
        )];
        let lines = two_file_lines(&comments);
        let anchored = anchor_comments(&lines, &comments);
        let patch = generate_patch_with_comments(&lines, &anchored);
        assert!(!patch.contains('\x1b') && !patch.contains('\x07') && !patch.contains('\r'));
        assert!(patch.lines().all(|l| !l.starts_with("diff --git a/z")), "{patch}");
    }

    #[test]
    fn file_ranges_split_at_headers_and_keep_leading_lines() {
        let lines = vec![
            DiffLine::new(LineSource::Base, "orphan".into(), ' ', Some(1)),
            DiffLine::file_header("a"),
            DiffLine::new(LineSource::Base, "x".into(), ' ', Some(1)),
            DiffLine::file_header("b"),
        ];
        assert_eq!(file_ranges(&lines), vec![0..1, 1..3, 3..4]);
        assert!(file_ranges(&[]).is_empty());
    }

    #[test]
    fn prepend_comments_preserves_raw_bytes_and_handles_quoted_paths() {
        let mut raw = Vec::new();
        raw.extend_from_slice(
            b"diff --git \"a/q\\\"caf\\303\\251.txt\" \"b/q\\\"caf\\303\\251.txt\"\n\
              new file mode 100644\n\
              index 0000000..1111111\n\
              --- /dev/null\n\
              +++ \"b/q\\\"caf\\303\\251.txt\"\n\
              @@ -0,0 +1,2 @@\n\
              +raw\xff\n\
              +second\r\n",
        );
        let comments = vec![
            comment("q\"café.txt", None, CommentSide::New, "quoted file note"),
            comment("untouched.txt", Some(3), CommentSide::New, "unmatched note"),
        ];
        let out = prepend_comments_to_raw_patch(&raw, &comments);
        assert!(
            out.windows(b"# \xf0\x9f\x92\xac q\"caf".len()).any(|w| w == "# 💬 q\"caf".as_bytes()),
            "{}",
            String::from_utf8_lossy(&out)
        );
        assert!(out.windows(6).any(|w| w == b"+raw\xff\n"));
        assert!(out.windows(9).any(|w| w == b"+second\r\n"));
        assert!(String::from_utf8_lossy(&out).contains("# 💬 untouched.txt"));
    }

    #[test]
    fn line_anchored_comment_and_suggestion_anchor_on_git_quoted_path() {
        let raw = b"diff --git \"a/caf\\303\\251.txt\" \"b/caf\\303\\251.txt\"\n\
                    index 1111111..2222222 100644\n\
                    --- \"a/caf\\303\\251.txt\"\n\
                    +++ \"b/caf\\303\\251.txt\"\n\
                    @@ -1,3 +1,3 @@\n\
                    \x20one\n\
                    -two\n\
                    +two_changed\n\
                    \x20three\n";
        let mut c = comment("café.txt", Some(2), CommentSide::New, "NOTE_ON_LINE_2");
        c.suggestion = Some("two_suggested".into());
        let out = prepend_comments_to_raw_patch(raw, &[c]);
        let txt = String::from_utf8_lossy(&out);
        assert!(!txt.contains("outside diff"), "must anchor inside diff, got:\n{txt}");
        assert!(txt.starts_with("# 💬 café.txt · new line 2\n"), "{txt}");
        assert!(txt.contains("# │ Suggested change\n"), "{txt}");
    }

    #[test]
    fn raw_non_utf8_paths_do_not_match_utf8_replacement_character() {
        let raw = b"diff --git \"a/bad_\\377.txt\" \"b/bad_\\377.txt\"\n\
                    new file mode 100644\n\
                    index 0000000..1111111\n\
                    --- /dev/null\n\
                    +++ \"b/bad_\\377.txt\"\n\
                    @@ -0,0 +1 @@\n\
                    +hi\n";
        let comments =
            [comment("bad_\u{FFFD}.txt", None, CommentSide::New, "should not match raw 0xff")];
        let out = prepend_comments_to_raw_patch(raw, &comments);
        let txt = String::from_utf8_lossy(&out);
        let diff_at = txt.find("diff --git").expect(&txt);
        let comment_at = txt.find("should not match raw 0xff").expect(&txt);
        assert!(
            comment_at > diff_at,
            "literal U+FFFD comment must not match raw 0xff path bytes:\n{txt}"
        );

        let raw_unquoted = b"diff --git a/bad_\xff.txt b/bad_\xff.txt\n\
                             new file mode 100644\n\
                             index 0000000..1111111\n\
                             --- /dev/null\n\
                             +++ b/bad_\xff.txt\n\
                             @@ -0,0 +1 @@\n\
                             +hi\n";
        let out2 = prepend_comments_to_raw_patch(raw_unquoted, &comments);
        let txt2 = String::from_utf8_lossy(&out2);
        let diff_at2 = txt2.find("diff --git").expect(&txt2);
        let comment_at2 = txt2.find("should not match raw 0xff").expect(&txt2);
        assert!(
            comment_at2 > diff_at2,
            "literal U+FFFD comment must not match unquoted raw 0xff path bytes:\n{txt2}"
        );
    }

    #[test]
    fn multi_file_prefix_hunk_fake_header_and_renames_anchor_before_their_sections() {
        let raw = b"preamble line\n\
                    diff --git a/first.txt b/first.txt\n\
                    --- a/first.txt\n\
                    +++ b/first.txt\n\
                    @@ -1 +1,2 @@\n\
                    \x20stay\n\
                    +diff --git a/fake.txt b/fake.txt\n\
                    diff --git a/old_name.txt b/sub/new_name.txt\n\
                    similarity index 90%\n\
                    rename from old_name.txt\n\
                    rename to sub/new_name.txt\n\
                    --- a/old_name.txt\n\
                    +++ b/sub/new_name.txt\n\
                    @@ -1 +1 @@\n\
                    -old\n\
                    +new\n";
        let comments = vec![
            comment("./first.txt", Some(2), CommentSide::New, "on first"),
            comment("old_name.txt", Some(1), CommentSide::Old, "on old side"),
            comment("/sub\\new_name.txt", Some(1), CommentSide::New, "on new side"),
            comment("fake.txt", None, CommentSide::New, "not a section"),
        ];
        let out = prepend_comments_to_raw_patch(raw, &comments);
        let txt = String::from_utf8_lossy(&out);
        assert!(txt.starts_with("preamble line\n# 💬 first.txt · new line 2\n"), "{txt}");

        let first_note = txt.find("# │ on first\n").expect(&txt);
        let first_diff = txt.find("diff --git a/first.txt").expect(&txt);
        let old_note = txt.find("# │ on old side\n").expect(&txt);
        let new_note = txt.find("# │ on new side\n").expect(&txt);
        let ren_diff = txt.find("diff --git a/old_name.txt b/sub/new_name.txt").expect(&txt);
        let fake_note = txt.find("# │ not a section\n").expect(&txt);
        assert!(first_note < first_diff, "{txt}");
        assert!(first_diff < old_note && old_note < ren_diff, "{txt}");
        assert!(first_diff < new_note && new_note < ren_diff, "{txt}");
        assert!(fake_note > ren_diff, "{txt}");
        assert!(!txt.contains("outside diff"), "{txt}");
    }

    #[test]
    fn extract_raw_section_paths_stops_at_hunk_even_without_file_markers() {
        let raw = b"diff --git a/doc.md b/doc.md\n\
                    @@ -1 +1 @@\n\
                    --- deleted_hr\n\
                    +++ added_hr\n";
        let comments = [comment("doc.md", None, CommentSide::New, "matches doc")];
        let out = prepend_comments_to_raw_patch(raw, &comments);
        let txt = String::from_utf8_lossy(&out);
        let note_at = txt.find("# 💬 doc.md · file-level\n").expect(&txt);
        let diff_at = txt.find("diff --git a/doc.md b/doc.md").expect(&txt);
        assert!(note_at < diff_at, "{txt}");
    }

    #[test]
    fn fallback_file_header_anchors_comment_when_parse_patch_rejects_section() {
        let raw = b"diff --git a/sub b/sub\n\
                    index 1111111..2222222 160000\n\
                    Subproject commit abcdef\n";
        let comments = [comment("sub", None, CommentSide::New, "submodule note")];
        let out = prepend_comments_to_raw_patch(raw, &comments);
        let txt = String::from_utf8_lossy(&out);
        let note_at = txt.find("# 💬 sub · file-level\n").expect(&txt);
        let diff_at = txt.find("diff --git a/sub b/sub").expect(&txt);
        assert!(note_at < diff_at, "{txt}");
    }
}
