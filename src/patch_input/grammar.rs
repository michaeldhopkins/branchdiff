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
        self.old_left + self.new_left
    }
}

/// `@@ -a[,b] +c[,d] @@ …` → starts and counts.
pub(super) struct HunkHeader {
    old_start: usize,
    old_count: usize,
    new_start: usize,
    new_count: usize,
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
            h.old_line += 1;
            h.new_line += 1;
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
            h.old_line += 1;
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
            h.new_line += 1;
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

/// `diff --git a/x b/x` (quoted or not) → the `a/` and `b/` side paths.
pub(super) fn parse_diff_git_line(raw: &str) -> Option<(Option<String>, Option<String>)> {
    let rest = raw.strip_prefix("diff --git ")?;
    let (old, new) = if let Some(tail) = rest.strip_prefix('"') {
        let sep = tail.find("\" \"b/")?;
        let old = &tail[..sep];
        let new = &tail[sep + 5..];
        (old, new.strip_suffix('"').unwrap_or(new))
    } else {
        let sep = rest.find(" b/")?;
        (&rest[..sep], &rest[sep + 3..])
    };
    let to_path = |side: &str| match strip_side(side) {
        SideHeader::Path(path) => Some(path),
        SideHeader::Unseen | SideHeader::Null => None,
    };
    Some((to_path(old), to_path(new)))
}

/// A `--- PATH` or `+++ PATH` header → what that side is.
pub(super) fn parse_marker_line(raw: &str, marker: &str) -> Option<SideHeader> {
    let rest = raw.strip_prefix(marker)?.strip_prefix(' ')?;
    Some(strip_side(rest))
}

/// Strip a side marker from a header path: `a/` or `b/`, quotes, and the tab
/// + timestamp some producers append. `/dev/null` maps to [`SideHeader::Null`].
fn strip_side(value: &str) -> SideHeader {
    let value = value.split('\t').next().unwrap_or(value);
    let unquoted = value.strip_prefix('"').and_then(|v| v.strip_suffix('"')).unwrap_or(value);
    if unquoted == "/dev/null" {
        return SideHeader::Null;
    }
    let path =
        unquoted.strip_prefix("a/").or_else(|| unquoted.strip_prefix("b/")).unwrap_or(unquoted);
    SideHeader::Path(path.to_string())
}
