//! The line-level grammar of a unified diff: hunk headers and bodies, file
//! header lines, and the counters that track position inside a hunk.

use crate::diff::{DiffLine, LineSource};

use super::PatchError;
use super::state::SideHeader;

/// The counters of a hunk currently being read.
pub(super) struct HunkState {
    pub(super) old_line: usize,
    pub(super) new_line: usize,
    old_left: usize,
    new_left: usize,
}

impl HunkState {
    pub(super) fn new(header: HunkHeader) -> Self {
        Self {
            old_line: header.old_start,
            new_line: header.new_start,
            old_left: header.old_count,
            new_left: header.new_count,
        }
    }

    pub(super) fn complete(&self) -> bool {
        self.old_left == 0 && self.new_left == 0
    }

    /// Body lines the hunk header promised but the input did not deliver.
    pub(super) fn missing_lines(&self) -> usize {
        self.old_left.saturating_add(self.new_left)
    }
}

/// `@@ -a[,b] +c[,d] @@ …` → starts and counts.
pub(super) struct HunkHeader {
    old_start: usize,
    old_count: usize,
    new_start: usize,
    new_count: usize,
}

impl HunkHeader {
    /// Refuse headers whose numbers cannot be real: a count the remaining
    /// input could never deliver, or a start so large that `start + count`
    /// overflows. The message names the offending header line.
    pub(super) fn validate(&self, lines_left: usize, raw: &str) -> Result<(), String> {
        for (side, start, count) in
            [("old", self.old_start, self.old_count), ("new", self.new_start, self.new_count)]
        {
            if start.checked_add(count).is_none() {
                return Err(format!(
                    "impossible hunk header: {side} start {start} plus count {count} \
                     overflows a line number: {raw}"
                ));
            }
            if count > lines_left {
                return Err(format!(
                    "impossible hunk header: {side} count {count} cannot fit in the {lines_left} \
                     lines after it in the patch: {raw}"
                ));
            }
        }
        Ok(())
    }
}

/// Step a hunk's line counter, refusing rather than overflowing.
fn bump(current: usize, line_no: usize) -> Result<usize, PatchError> {
    current.checked_add(1).ok_or_else(|| PatchError::at(line_no, "hunk line number overflow"))
}

/// Read one hunk body line into a `DiffLine`, updating the hunk counters.
///
/// Returns `Ok(None)` for the `\ No newline at end of file` annotation.
pub(super) fn classify_body_line(
    raw: &str,
    line_no: usize,
    h: &mut HunkState,
) -> Result<Option<DiffLine>, PatchError> {
    match raw.chars().next() {
        // A truly empty line is a context line whose space some tools drop.
        None | Some(' ') => {
            if h.old_left == 0 || h.new_left == 0 {
                return Err(PatchError::at(line_no, "context line exceeds the hunk's line counts"));
            }
            h.old_left -= 1;
            h.new_left -= 1;
            let (old, new) = (h.old_line, h.new_line);
            h.old_line = bump(h.old_line, line_no)?;
            h.new_line = bump(h.new_line, line_no)?;
            let content = raw.get(1..).unwrap_or_default();
            Ok(Some(
                DiffLine::new(LineSource::Base, content.to_string(), ' ', Some(new))
                    .with_old_line_number(old),
            ))
        }
        Some('-') => {
            if h.old_left == 0 {
                return Err(PatchError::at(line_no, "deletion exceeds the hunk's line counts"));
            }
            h.old_left -= 1;
            let old = h.old_line;
            h.old_line = bump(h.old_line, line_no)?;
            Ok(Some(
                DiffLine::new(LineSource::DeletedBase, raw[1..].to_string(), '-', None)
                    .with_old_line_number(old),
            ))
        }
        Some('+') => {
            if h.new_left == 0 {
                return Err(PatchError::at(line_no, "addition exceeds the hunk's line counts"));
            }
            h.new_left -= 1;
            let new = h.new_line;
            h.new_line = bump(h.new_line, line_no)?;
            Ok(Some(DiffLine::new(LineSource::Committed, raw[1..].to_string(), '+', Some(new))))
        }
        Some('\\') => Ok(None),
        Some(_) => Err(PatchError::at(
            line_no,
            format!("expected ' ', '+', '-' or '\\' inside a hunk, found: {raw}"),
        )),
    }
}

/// `@@ -a[,b] +c[,d] @@ …` → starts and counts, or `None` when malformed.
pub(super) fn parse_hunk_header(raw: &str) -> Option<HunkHeader> {
    let rest = raw.strip_prefix("@@ -")?;
    let (old, rest) = rest.split_once(' ')?;
    let rest = rest.strip_prefix('+')?;
    let (new, _) = rest.split_once(" @@")?;
    let (old_start, old_count) = parse_hunk_range(old)?;
    let (new_start, new_count) = parse_hunk_range(new)?;
    Some(HunkHeader { old_start, old_count, new_start, new_count })
}

/// `-a[,b]` with the count omitted when it equals 1.
fn parse_hunk_range(range: &str) -> Option<(usize, usize)> {
    match range.split_once(',') {
        Some((start, count)) => Some((start.parse().ok()?, count.parse().ok()?)),
        None => range.parse().ok().map(|start| (start, 1)),
    }
}

/// What a side header in `diff --git`, `---`, or `+++` parsed to in raw bytes.
pub(crate) enum SideHeaderBytes {
    Null,
    Path(Vec<u8>),
}

fn trim_quoted_outer_ws(raw: &[u8]) -> &[u8] {
    let stripped = raw.strip_suffix(b"\r").unwrap_or(raw);
    let ws = stripped.trim_ascii();
    if ws.starts_with(b"\"") && ws.ends_with(b"\"") && ws.len() >= 2 { ws } else { stripped }
}

/// Unquote a git C-style quoted path (`"a/caf\303\251.txt"` -> `b"a/caf\xc3\xa9.txt"`),
/// returning raw bytes. Unquoted paths are returned verbatim (apart from a trailing `\r`).
pub(crate) fn unquote_git_path_bytes(raw: &[u8]) -> Vec<u8> {
    let trimmed = trim_quoted_outer_ws(raw);
    let Some(mut rest) = trimmed.strip_prefix(b"\"").and_then(|s| s.strip_suffix(b"\"")) else {
        return trimmed.to_vec();
    };
    let mut out = Vec::with_capacity(rest.len());
    loop {
        match rest {
            [b'\\', b'a', tail @ ..] => {
                out.push(0x07);
                rest = tail;
            }
            [b'\\', b'b', tail @ ..] => {
                out.push(0x08);
                rest = tail;
            }
            [b'\\', b'f', tail @ ..] => {
                out.push(0x0c);
                rest = tail;
            }
            [b'\\', b'n', tail @ ..] => {
                out.push(b'\n');
                rest = tail;
            }
            [b'\\', b'r', tail @ ..] => {
                out.push(b'\r');
                rest = tail;
            }
            [b'\\', b't', tail @ ..] => {
                out.push(b'\t');
                rest = tail;
            }
            [b'\\', b'v', tail @ ..] => {
                out.push(0x0b);
                rest = tail;
            }
            [b'\\', a @ b'0'..=b'3', b @ b'0'..=b'7', c @ b'0'..=b'7', tail @ ..] => {
                out.push((a - b'0') * 64 + (b - b'0') * 8 + (c - b'0'));
                rest = tail;
            }
            // `\\`, `\"`, and any other escaped byte emit the second byte literally.
            [b'\\', other, tail @ ..] => {
                out.push(*other);
                rest = tail;
            }
            [byte, tail @ ..] => {
                out.push(*byte);
                rest = tail;
            }
            [] => break,
        }
    }
    out
}

/// Convenience UTF-8 wrapper around [`unquote_git_path_bytes`] for parsed string fields.
pub(crate) fn unquote_git_path(raw: &str) -> String {
    String::from_utf8_lossy(&unquote_git_path_bytes(raw.as_bytes())).into_owned()
}

fn scan_quoted_token(bytes: &[u8]) -> Option<(&[u8], &[u8])> {
    if !bytes.starts_with(b"\"") {
        return None;
    }
    let mut i = 1;
    while i < bytes.len() {
        if bytes[i] == b'\\' {
            i = i.checked_add(2)?;
            continue;
        }
        if bytes[i] == b'"' {
            return Some((&bytes[..=i], &bytes[i + 1..]));
        }
        i += 1;
    }
    None
}

fn split_unquoted_diff_git(rest: &[u8]) -> Option<(&[u8], &[u8])> {
    // Prefer a split where the `a/` and `b/` sides match, so a path containing
    // `" b/"` inside an unrenamed file still splits at the real separator.
    for (idx, window) in rest.windows(3).enumerate() {
        if window == b" b/" && rest[..idx].strip_prefix(b"a/") == Some(&rest[idx + 3..]) {
            return Some((&rest[..idx], &rest[idx + 1..]));
        }
    }
    let sep = rest.windows(3).position(|w| w == b" b/")?;
    Some((&rest[..sep], &rest[sep + 1..]))
}

fn strip_git_prefix(bytes: Vec<u8>, primary: &[u8], secondary: &[u8]) -> Vec<u8> {
    bytes
        .strip_prefix(primary)
        .or_else(|| bytes.strip_prefix(secondary))
        .map(Vec::from)
        .unwrap_or(bytes)
}

/// Unquoted old/new path bytes extracted from a `diff --git` header.
pub(crate) struct DiffGitPaths {
    pub(crate) old: Option<Vec<u8>>,
    pub(crate) new: Option<Vec<u8>>,
}

/// Parse `diff --git <a_side> <b_side>` into raw unquoted path bytes (with `a/` / `b/` stripped).
pub(crate) fn parse_diff_git_bytes(raw: &[u8]) -> Option<DiffGitPaths> {
    let rest = raw.strip_prefix(b"diff --git ")?;
    let rest = rest.strip_suffix(b"\r").unwrap_or(rest);
    let (old_tok, new_tok) = if rest.starts_with(b"\"") {
        let (old, after) = scan_quoted_token(rest)?;
        let new = after.strip_prefix(b" ")?;
        (old, new)
    } else if rest.ends_with(b"\"") {
        // Only the destination side is quoted: the unquoted source never contains `"`.
        let sep = rest.windows(2).position(|w| w == b" \"")?;
        let (old, new) = rest.split_at(sep);
        (old, new.strip_prefix(b" ")?)
    } else {
        split_unquoted_diff_git(rest)?
    };
    let old = match strip_side_bytes(old_tok, b"a/", b"b/") {
        SideHeaderBytes::Path(p) => Some(p),
        SideHeaderBytes::Null => None,
    };
    let new = match strip_side_bytes(new_tok, b"b/", b"a/") {
        SideHeaderBytes::Path(p) => Some(p),
        SideHeaderBytes::Null => None,
    };
    Some(DiffGitPaths { old, new })
}

/// Parse a `--- PATH` or `+++ PATH` marker line into raw unquoted bytes.
pub(crate) fn parse_marker_bytes(raw: &[u8], marker: &[u8]) -> Option<SideHeaderBytes> {
    let rest = raw.strip_prefix(marker)?.strip_prefix(b" ")?;
    Some(strip_side_bytes(rest, b"a/", b"b/"))
}

fn strip_side_bytes(value: &[u8], primary: &[u8], secondary: &[u8]) -> SideHeaderBytes {
    let value = value.strip_suffix(b"\r").unwrap_or(value);
    let token = if value.starts_with(b"\"") {
        scan_quoted_token(value).map_or(value, |(tok, _)| tok)
    } else {
        value.split(|&b| b == b'\t').next().unwrap_or(value)
    };
    let unquoted = unquote_git_path_bytes(token);
    if unquoted == b"/dev/null" {
        return SideHeaderBytes::Null;
    }
    SideHeaderBytes::Path(strip_git_prefix(unquoted, primary, secondary))
}

/// `diff --git a/x b/x` (quoted or not) → the `a/` and `b/` side paths.
pub(super) fn parse_diff_git_line(raw: &str) -> Option<(Option<String>, Option<String>)> {
    let paths = parse_diff_git_bytes(raw.as_bytes())?;
    Some((
        paths.old.map(|b| String::from_utf8_lossy(&b).into_owned()),
        paths.new.map(|b| String::from_utf8_lossy(&b).into_owned()),
    ))
}

/// A `--- PATH` or `+++ PATH` header → what that side is.
pub(super) fn parse_marker_line(raw: &str, marker: &str) -> Option<SideHeader> {
    match parse_marker_bytes(raw.as_bytes(), marker.as_bytes())? {
        SideHeaderBytes::Null => Some(SideHeader::Null),
        SideHeaderBytes::Path(bytes) => {
            Some(SideHeader::Path(String::from_utf8_lossy(&bytes).into_owned()))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::process::{Command, Stdio};

    #[test]
    fn a_quoted_name_that_never_closes_is_not_a_token() {
        for open in [&b"\""[..], b"\"a/file", b"\"a/file\\\"", b"\"a/file\\"] {
            assert_eq!(scan_quoted_token(open), None, "{}", String::from_utf8_lossy(open));
        }
        assert_eq!(scan_quoted_token(b"\"a\" rest"), Some((&b"\"a\""[..], &b" rest"[..])));
    }

    #[test]
    fn an_unquoted_header_splits_between_its_two_sides() {
        let cases: &[(&[u8], &[u8], &[u8])] = &[
            (b"a/old.txt b/new.txt", b"a/old.txt", b"b/new.txt"),
            (b"a/same b/same", b"a/same", b"b/same"),
            // The name itself holds " b/": only the split with matching sides is right.
            (b"a/x b/y b/x b/y", b"a/x b/y", b"b/x b/y"),
        ];
        for (rest, old, new) in cases {
            let shown = String::from_utf8_lossy(rest);
            assert_eq!(split_unquoted_diff_git(rest), Some((*old, *new)), "{shown}");
        }
        assert_eq!(split_unquoted_diff_git(b"a/only-one-side"), None);
    }

    #[test]
    fn a_header_with_only_the_new_name_quoted_keeps_both_names() {
        let paths = parse_diff_git_bytes(b"diff --git a/old name.txt \"b/caf\\303\\251.txt\"")
            .expect("a header git writes");
        assert_eq!(paths.old.as_deref(), Some(&b"old name.txt"[..]));
        assert_eq!(paths.new.as_deref(), Some("café.txt".as_bytes()));
    }

    #[test]
    fn unquote_git_path_bytes_table() {
        let cases: &[(&[u8], &[u8])] = &[
            // Unquoted paths preserve internal/outer whitespace and strip trailing CR.
            (b"", b""),
            (b"plain.txt", b"plain.txt"),
            (b"plain.txt\r", b"plain.txt"),
            (b"  unquoted spaces  ", b"  unquoted spaces  "),
            (b" \"leading", b" \"leading"),
            (b"trailing\" ", b"trailing\" "),
            (b" \"", b" \""),
            (b"\\", b"\\"),
            // Quoted outer whitespace + CR.
            (b"\"\"", b""),
            (b"  \"quoted.txt\"  \r", b"quoted.txt"),
            // Every C escape letter at start, middle, and end.
            (b"\"\\a\"", b"\x07"),
            (b"\"p\\aq\"", b"p\x07q"),
            (b"\"\\b\"", b"\x08"),
            (b"\"p\\bq\"", b"p\x08q"),
            (b"\"\\f\"", b"\x0c"),
            (b"\"p\\fq\"", b"p\x0cq"),
            (b"\"\\n\"", b"\n"),
            (b"\"p\\nq\"", b"p\nq"),
            (b"\"\\r\"", b"\r"),
            (b"\"p\\rq\"", b"p\rq"),
            (b"\"\\t\"", b"\t"),
            (b"\"p\\tq\"", b"p\tq"),
            (b"\"\\v\"", b"\x0b"),
            (b"\"p\\vq\"", b"p\x0bq"),
            (b"\"\\\\\"", b"\\"),
            (b"\"p\\\\q\"", b"p\\q"),
            (b"\"\\\"\"", b"\""),
            (b"\"p\\\"q\"", b"p\"q"),
            (b"\"\\z\"", b"z"),
            (b"\"p\\zq\"", b"pzq"),
            (b"\"\\a\\b\\f\\n\\r\\t\\v\\\\\\\"\\z\"", b"\x07\x08\x0c\n\r\t\x0b\\\"z"),
            // Octal escapes at start, middle, and end, plus non-zero digits & bounds.
            (b"\"\\123bc\"", b"Sbc"),
            (b"\"a\\123c\"", b"aSc"),
            (b"\"ab\\123\"", b"abS"),
            (b"\"\\000\\303\\251\\377\"", b"\x00\xc3\xa9\xff"),
            // Non-octal / out-of-range fallback.
            (b"\"\\400\"", b"400"),
            (b"\"\\190\"", b"190"),
            (b"\"\\108\"", b"108"),
            // Backslash alone and truncated escapes at the end.
            (b"\"\\\"", b"\\"),
            (b"\"abc\\\"", b"abc\\"),
            (b"\"\\1\"", b"1"),
            (b"\"abc\\1\"", b"abc1"),
            (b"\"\\12\"", b"12"),
            (b"\"abc\\12\"", b"abc12"),
        ];
        for (input, expected) in cases {
            assert_eq!(
                unquote_git_path_bytes(input),
                *expected,
                "input: {:?}",
                String::from_utf8_lossy(input)
            );
        }
    }

    fn git_c_quote(bytes: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(bytes.len() + 2);
        out.push(b'"');
        for &b in bytes {
            match b {
                0x07 => out.extend_from_slice(b"\\a"),
                0x08 => out.extend_from_slice(b"\\b"),
                0x0c => out.extend_from_slice(b"\\f"),
                b'\n' => out.extend_from_slice(b"\\n"),
                b'\r' => out.extend_from_slice(b"\\r"),
                b'\t' => out.extend_from_slice(b"\\t"),
                0x0b => out.extend_from_slice(b"\\v"),
                b'\\' => out.extend_from_slice(b"\\\\"),
                b'"' => out.extend_from_slice(b"\\\""),
                0x00..=0x1f | 0x7f..=0xff => {
                    out.push(b'\\');
                    out.push(b'0' + (b >> 6));
                    out.push(b'0' + ((b >> 3) & 7));
                    out.push(b'0' + (b & 7));
                }
                _ => out.push(b),
            }
        }
        out.push(b'"');
        out
    }

    #[test]
    fn unquote_git_path_bytes_round_trips_real_git_quoting() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let dir = tmp.path();
        let git = |args: &[&str]| {
            let mut cmd = Command::new("git");
            cmd.args(args)
                .current_dir(dir)
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_CONFIG_NOSYSTEM", "1");
            cmd
        };
        let init = git(&["init", "-q"]).output().expect("git");
        assert!(init.status.success());

        let mut hash_child = git(&["hash-object", "-w", "--stdin"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("git hash-object");
        drop(hash_child.stdin.take());
        let hash_out = hash_child.wait_with_output().expect("wait");
        assert!(hash_out.status.success());
        let blob = String::from_utf8(hash_out.stdout).unwrap().trim().to_string();

        // Paths git quotes (control chars, quotes, backslashes, UTF-8, raw non-UTF-8)
        // plus unquoted spaces. Index entries omit NUL.
        let mut samples: Vec<Vec<u8>> = vec![
            b"plain space name.txt".to_vec(),
            b"\\".to_vec(),
            b"\"".to_vec(),
            b"\\123".to_vec(),
            b"caf\xc3\xa9.txt".to_vec(),
            b"\xffstart.bin".to_vec(),
            b"mid\x80\xff.bin".to_vec(),
            b"end\xfe".to_vec(),
            b"a\"b\\c\x07\x08\x0c\n\r\t\x0b\x7f".to_vec(),
        ];
        for byte in 0x01u8..=0x1f {
            samples.push(vec![byte, b'x', byte]);
        }

        let mut index_input = Vec::new();
        for path in &samples {
            index_input.extend_from_slice(format!("100644 {blob}\t").as_bytes());
            index_input.extend_from_slice(path);
            index_input.push(0);
        }

        let mut update = git(&["update-index", "-z", "--index-info"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("git update-index");
        update.stdin.take().expect("stdin").write_all(&index_input).unwrap();
        let upd_out = update.wait_with_output().expect("wait update-index");
        assert!(upd_out.status.success(), "{}", String::from_utf8_lossy(&upd_out.stderr));

        let ls = git(&["-c", "core.quotePath=true", "ls-files"]).output().expect("git ls-files");
        assert!(ls.status.success(), "{}", String::from_utf8_lossy(&ls.stderr));

        let mut got: Vec<Vec<u8>> = ls
            .stdout
            .split(|&b| b == b'\n')
            .filter(|line| !line.is_empty())
            .map(unquote_git_path_bytes)
            .collect();
        let mut expected = samples;
        got.sort();
        expected.sort();
        assert_eq!(got, expected);
    }

    proptest::proptest! {
        #![proptest_config(proptest::prelude::ProptestConfig {
            cases: 256,
            failure_persistence: None,
            .. proptest::prelude::ProptestConfig::default()
        })]

        #[test]
        fn unquote_git_path_bytes_inverts_git_c_quoting(bytes in proptest::collection::vec(proptest::num::u8::ANY, 0..64)) {
            let quoted = git_c_quote(&bytes);
            proptest::prop_assert_eq!(unquote_git_path_bytes(&quoted), bytes);
        }
    }
}
