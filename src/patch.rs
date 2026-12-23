//! Git unified patch format generation.
//!
//! Converts branchdiff's DiffLine representation into standard git patch format
//! suitable for `git apply` or GitHub `.diff` files.

use std::fmt;

use crate::diff::{DiffLine, LineSource};

/// Number of context lines to include around changes in hunks.
const CONTEXT_LINES: usize = 3;

/// A line in a patch with its prefix character.
#[derive(Debug, Clone)]
struct PatchLine {
    /// Prefix character: ' ' for context, '+' for addition, '-' for deletion
    prefix: char,
    /// Line content (without newline)
    content: String,
    /// Original line number in the old file (for context and deletions)
    old_line: Option<usize>,
    /// Line number in the new file (for context and additions)
    new_line: Option<usize>,
}

/// A hunk representing a contiguous section of changes.
#[derive(Debug)]
struct Hunk {
    /// Starting line number in the old file (1-based)
    old_start: usize,
    /// Number of lines from the old file in this hunk
    old_count: usize,
    /// Starting line number in the new file (1-based)
    new_start: usize,
    /// Number of lines from the new file in this hunk
    new_count: usize,
    /// Lines in this hunk
    lines: Vec<PatchLine>,
}

impl Hunk {
    /// Formats the hunk header per git spec: count is omitted when it equals 1.
    fn header(&self) -> String {
        let old_range = format_range(self.old_start, self.old_count);
        let new_range = format_range(self.new_start, self.new_count);
        format!("@@ -{} +{} @@", old_range, new_range)
    }
}

/// Formats a line range for hunk headers. Per git spec, count is omitted when 1.
fn format_range(start: usize, count: usize) -> String {
    if count == 1 { start.to_string() } else { format!("{},{}", start, count) }
}

impl fmt::Display for Hunk {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(f, "{}", self.header())?;
        for line in &self.lines {
            writeln!(f, "{}{}", line.prefix, line.content)?;
        }
        Ok(())
    }
}

/// A patch for a single file.
#[derive(Debug)]
struct FilePatch {
    path: String,
    old_path: Option<String>,
    hunks: Vec<Hunk>,
    is_new_file: bool,
    is_deleted_file: bool,
}

impl FilePatch {
    fn new(path: String, old_path: Option<String>, hunks: Vec<Hunk>) -> Self {
        let is_rename = old_path.is_some();
        // Detect new/deleted files only when this is not a rename.
        let is_new_file = !is_rename && !hunks.is_empty() && hunks.iter().all(|h| h.old_count == 0);
        let is_deleted_file =
            !is_rename && !hunks.is_empty() && hunks.iter().all(|h| h.new_count == 0);

        Self { path, old_path, hunks, is_new_file, is_deleted_file }
    }
}

impl fmt::Display for FilePatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.hunks.is_empty() {
            if let Some(old_path) = &self.old_path {
                writeln!(f, "diff --git a/{old_path} b/{}", self.path)?;
                writeln!(f, "similarity index 100%")?;
                writeln!(f, "rename from {old_path}")?;
                writeln!(f, "rename to {}", self.path)?;
            }
            return Ok(());
        }

        if let Some(old_path) = &self.old_path {
            writeln!(f, "diff --git a/{old_path} b/{}", self.path)?;
            writeln!(f, "rename from {old_path}")?;
            writeln!(f, "rename to {}", self.path)?;
            writeln!(f, "--- a/{old_path}")?;
            writeln!(f, "+++ b/{}", self.path)?;
        } else {
            writeln!(f, "diff --git a/{} b/{}", self.path, self.path)?;

            // Per git spec: new files use /dev/null for ---, deleted files use /dev/null for +++
            if self.is_new_file {
                writeln!(f, "new file mode 100644")?;
                writeln!(f, "--- /dev/null")?;
                writeln!(f, "+++ b/{}", self.path)?;
            } else if self.is_deleted_file {
                writeln!(f, "deleted file mode 100644")?;
                writeln!(f, "--- a/{}", self.path)?;
                writeln!(f, "+++ /dev/null")?;
            } else {
                writeln!(f, "--- a/{}", self.path)?;
                writeln!(f, "+++ b/{}", self.path)?;
            }
        }

        for hunk in &self.hunks {
            write!(f, "{}", hunk)?;
        }

        Ok(())
    }
}

/// Determines the patch prefix for a given LineSource.
/// Returns None for lines that should be skipped.
fn line_source_to_prefix(source: &LineSource) -> Option<char> {
    match source {
        // Context lines
        LineSource::Base => Some(' '),

        // Additions
        LineSource::Committed | LineSource::Staged | LineSource::Unstaged => Some('+'),

        // Deletions
        LineSource::DeletedBase | LineSource::DeletedCommitted | LineSource::DeletedStaged => {
            Some('-')
        }

        // Skip these
        LineSource::CanceledCommitted
        | LineSource::CanceledStaged
        | LineSource::FileHeader
        | LineSource::Elided => None,
    }
}

/// Converts DiffLines into PatchLines, filtering out non-patch lines.
fn diff_lines_to_patch_lines(lines: &[DiffLine]) -> Vec<PatchLine> {
    let mut patch_lines = Vec::new();
    let mut old_line_num = 0usize;
    let mut new_line_num = 0usize;

    for diff_line in lines {
        let Some(prefix) = line_source_to_prefix(&diff_line.source) else {
            continue;
        };

        // A base line modified on the branch is shown once: the new text, with
        // the base text in `old_content` for the inline highlight. In a patch it
        // is a deletion of the base text followed by an addition. Found by the
        // `diff_patch` fuzz target; emitting it as context gave an empty patch.
        if prefix == ' '
            && let Some(old) = &diff_line.old_content
        {
            old_line_num += 1;
            new_line_num += 1;
            patch_lines.push(PatchLine {
                prefix: '-',
                content: old.trim_end().to_string(),
                old_line: Some(old_line_num),
                new_line: None,
            });
            patch_lines.push(PatchLine {
                prefix: '+',
                content: diff_line.content.clone(),
                old_line: None,
                new_line: Some(new_line_num),
            });
            continue;
        }

        // Track line numbers based on prefix
        let (old_line, new_line) = match prefix {
            ' ' => {
                // Context: appears in both old and new
                old_line_num += 1;
                new_line_num += 1;
                (Some(old_line_num), Some(new_line_num))
            }
            '-' => {
                // Deletion: only in old
                old_line_num += 1;
                (Some(old_line_num), None)
            }
            '+' => {
                // Addition: only in new
                new_line_num += 1;
                (None, Some(new_line_num))
            }
            _ => (None, None),
        };

        patch_lines.push(PatchLine {
            prefix,
            content: diff_line.content.clone(),
            old_line,
            new_line,
        });
    }

    patch_lines
}

/// Identifies indices of lines that are changes (additions or deletions).
fn find_change_indices(lines: &[PatchLine]) -> Vec<usize> {
    lines
        .iter()
        .enumerate()
        .filter(|(_, line)| line.prefix == '+' || line.prefix == '-')
        .map(|(i, _)| i)
        .collect()
}

/// Builds hunks from patch lines with appropriate context.
fn build_hunks(lines: &[PatchLine]) -> Vec<Hunk> {
    if lines.is_empty() {
        return Vec::new();
    }

    let change_indices = find_change_indices(lines);
    if change_indices.is_empty() {
        return Vec::new();
    }

    // Determine which lines to include in hunks (changes + context)
    let mut included = vec![false; lines.len()];

    for &idx in &change_indices {
        // Include the change itself
        included[idx] = true;

        // Include context before
        let start = idx.saturating_sub(CONTEXT_LINES);
        for item in included.iter_mut().take(idx).skip(start) {
            *item = true;
        }

        // Include context after
        let end = (idx + CONTEXT_LINES + 1).min(lines.len());
        for item in included.iter_mut().take(end).skip(idx + 1) {
            *item = true;
        }
    }

    // Group consecutive included lines into hunks
    let mut hunks = Vec::new();
    let mut hunk_start: Option<usize> = None;

    for (i, &inc) in included.iter().enumerate() {
        match (inc, hunk_start) {
            (true, None) => {
                hunk_start = Some(i);
            }
            (false, Some(start)) => {
                hunks.push(create_hunk(&lines[start..i]));
                hunk_start = None;
            }
            _ => {}
        }
    }

    // Handle final hunk
    if let Some(start) = hunk_start {
        hunks.push(create_hunk(&lines[start..]));
    }

    hunks
}

/// Creates a Hunk from a slice of PatchLines.
fn create_hunk(lines: &[PatchLine]) -> Hunk {
    let mut old_count = 0;
    let mut new_count = 0;
    let mut old_start = None;
    let mut new_start = None;

    for line in lines {
        match line.prefix {
            ' ' => {
                old_count += 1;
                new_count += 1;
                if old_start.is_none() {
                    old_start = line.old_line;
                }
                if new_start.is_none() {
                    new_start = line.new_line;
                }
            }
            '-' => {
                old_count += 1;
                if old_start.is_none() {
                    old_start = line.old_line;
                }
            }
            '+' => {
                new_count += 1;
                if new_start.is_none() {
                    new_start = line.new_line;
                }
            }
            _ => {}
        }
    }

    // Per git spec:
    // - New files (no old lines): old_start = 0, old_count = 0
    // - Deleted files (no new lines): new_start = 0, new_count = 0
    // - Otherwise: start defaults to 1 if somehow unset
    let old_start = if old_count == 0 { 0 } else { old_start.unwrap_or(1) };
    let new_start = if new_count == 0 { 0 } else { new_start.unwrap_or(1) };

    Hunk { old_start, old_count, new_start, new_count, lines: lines.to_vec() }
}

/// Generates a git unified patch from DiffLines.
///
/// The output is suitable for `git apply` or as a `.diff` file.
/// Lines without a file_path are skipped since patches require file context.
pub fn generate_patch(lines: &[DiffLine]) -> String {
    // Group lines by file path, skipping lines without a path
    let mut files: Vec<(String, Vec<&DiffLine>)> = Vec::new();
    let mut current_path: Option<String> = None;

    for line in lines {
        let path = match &line.file_path {
            Some(p) if !p.is_empty() => p.clone(),
            _ => continue, // Skip lines without a valid file path
        };

        if current_path.as_ref() != Some(&path) {
            files.push((path.clone(), Vec::new()));
            current_path = Some(path);
        }

        if let Some((_, file_lines)) = files.last_mut() {
            file_lines.push(line);
        }
    }

    // Generate patch for each file
    let mut output = String::new();

    for (path, file_lines) in files {
        let old_path = file_lines.iter().find_map(|line| {
            (line.source == LineSource::FileHeader)
                .then(|| line.content.strip_suffix(&format!(" → {path}")))
                .flatten()
                .filter(|old| *old != path)
                .map(str::to_string)
        });
        let owned_lines: Vec<DiffLine> = file_lines.into_iter().cloned().collect();
        let patch_lines = diff_lines_to_patch_lines(&owned_lines);
        let hunks = build_hunks(&patch_lines);

        let file_patch = FilePatch::new(path, old_path, hunks);
        output.push_str(&file_patch.to_string());
    }

    output
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_diff_line(source: LineSource, content: &str, file_path: &str) -> DiffLine {
        let prefix = match source {
            LineSource::Base => ' ',
            LineSource::Committed | LineSource::Staged | LineSource::Unstaged => '+',
            LineSource::DeletedBase | LineSource::DeletedCommitted | LineSource::DeletedStaged => {
                '-'
            }
            _ => ' ',
        };
        DiffLine::new(source, content.to_string(), prefix, None).with_file_path(file_path)
    }

    #[test]
    fn test_simple_addition() {
        let lines = vec![
            make_diff_line(LineSource::Base, "line 1", "test.txt"),
            make_diff_line(LineSource::Base, "line 2", "test.txt"),
            make_diff_line(LineSource::Base, "line 3", "test.txt"),
            make_diff_line(LineSource::Committed, "new line", "test.txt"),
            make_diff_line(LineSource::Base, "line 4", "test.txt"),
            make_diff_line(LineSource::Base, "line 5", "test.txt"),
            make_diff_line(LineSource::Base, "line 6", "test.txt"),
        ];

        let patch = generate_patch(&lines);

        assert!(patch.contains("diff --git a/test.txt b/test.txt"));
        assert!(patch.contains("--- a/test.txt"));
        assert!(patch.contains("+++ b/test.txt"));
        assert!(patch.contains("+new line"));
        assert!(patch.contains("@@ -"));
    }

    #[test]
    fn test_simple_deletion() {
        let lines = vec![
            make_diff_line(LineSource::Base, "line 1", "test.txt"),
            make_diff_line(LineSource::Base, "line 2", "test.txt"),
            make_diff_line(LineSource::Base, "line 3", "test.txt"),
            make_diff_line(LineSource::DeletedCommitted, "deleted line", "test.txt"),
            make_diff_line(LineSource::Base, "line 4", "test.txt"),
            make_diff_line(LineSource::Base, "line 5", "test.txt"),
            make_diff_line(LineSource::Base, "line 6", "test.txt"),
        ];

        let patch = generate_patch(&lines);

        assert!(patch.contains("-deleted line"));
    }

    #[test]
    fn test_mixed_changes() {
        let lines = vec![
            make_diff_line(LineSource::Base, "context", "test.txt"),
            make_diff_line(LineSource::DeletedStaged, "old line", "test.txt"),
            make_diff_line(LineSource::Staged, "new line", "test.txt"),
            make_diff_line(LineSource::Base, "more context", "test.txt"),
        ];

        let patch = generate_patch(&lines);

        assert!(patch.contains("-old line"));
        assert!(patch.contains("+new line"));
    }

    #[test]
    fn test_multiple_files() {
        let lines = vec![
            make_diff_line(LineSource::Base, "file1 line", "file1.txt"),
            make_diff_line(LineSource::Committed, "file1 addition", "file1.txt"),
            make_diff_line(LineSource::Base, "file2 line", "file2.txt"),
            make_diff_line(LineSource::Unstaged, "file2 addition", "file2.txt"),
        ];

        let patch = generate_patch(&lines);

        assert!(patch.contains("diff --git a/file1.txt b/file1.txt"));
        assert!(patch.contains("diff --git a/file2.txt b/file2.txt"));
        assert!(patch.contains("+file1 addition"));
        assert!(patch.contains("+file2 addition"));
    }

    #[test]
    fn test_skips_canceled_lines() {
        let lines = vec![
            make_diff_line(LineSource::Base, "context", "test.txt"),
            make_diff_line(LineSource::CanceledCommitted, "canceled", "test.txt"),
            make_diff_line(LineSource::Committed, "actual change", "test.txt"),
        ];

        let patch = generate_patch(&lines);

        assert!(!patch.contains("canceled"));
        assert!(patch.contains("+actual change"));
    }

    #[test]
    fn test_skips_file_header() {
        let lines = vec![
            make_diff_line(LineSource::FileHeader, "src/test.txt", "test.txt"),
            make_diff_line(LineSource::Base, "context", "test.txt"),
            make_diff_line(LineSource::Committed, "change", "test.txt"),
        ];

        let patch = generate_patch(&lines);

        // FileHeader content should not appear as a change line
        let lines: Vec<&str> = patch.lines().collect();
        assert!(!lines.iter().any(|l| *l == "+src/test.txt" || *l == "-src/test.txt"));
    }

    #[test]
    fn test_empty_diff() {
        let lines: Vec<DiffLine> = vec![];
        let patch = generate_patch(&lines);
        assert!(patch.is_empty());
    }

    #[test]
    fn test_no_changes() {
        let lines = vec![
            make_diff_line(LineSource::Base, "line 1", "test.txt"),
            make_diff_line(LineSource::Base, "line 2", "test.txt"),
        ];

        let patch = generate_patch(&lines);

        // No hunks should be generated for files with no changes
        assert!(!patch.contains("@@"));
    }

    #[test]
    fn test_hunk_header_format_with_counts() {
        let hunk = Hunk { old_start: 10, old_count: 5, new_start: 12, new_count: 7, lines: vec![] };

        assert_eq!(hunk.header(), "@@ -10,5 +12,7 @@");
    }

    #[test]
    fn test_hunk_header_omits_count_when_one() {
        // Per git spec, count is omitted when it equals 1
        let hunk = Hunk { old_start: 5, old_count: 1, new_start: 7, new_count: 1, lines: vec![] };

        assert_eq!(hunk.header(), "@@ -5 +7 @@");
    }

    #[test]
    fn test_hunk_header_mixed_counts() {
        let hunk = Hunk { old_start: 10, old_count: 1, new_start: 12, new_count: 3, lines: vec![] };

        assert_eq!(hunk.header(), "@@ -10 +12,3 @@");
    }

    #[test]
    fn test_hunk_header_zero_counts() {
        // Zero counts for new/deleted files
        let hunk = Hunk { old_start: 0, old_count: 0, new_start: 1, new_count: 5, lines: vec![] };

        assert_eq!(hunk.header(), "@@ -0,0 +1,5 @@");
    }

    #[test]
    fn test_context_limiting() {
        // Create a file with many lines and one change in the middle
        let mut lines = Vec::new();
        for i in 1..=20 {
            lines.push(make_diff_line(LineSource::Base, &format!("line {}", i), "test.txt"));
        }
        // Insert a change at position 10
        lines.insert(10, make_diff_line(LineSource::Committed, "new line", "test.txt"));

        let patch = generate_patch(&lines);

        // Should have context but not all 20+ lines
        let line_count = patch.lines().count();
        // Header (3) + hunk header (1) + 3 context before + 1 change + 3 context after = 11
        assert!(line_count < 15, "Patch should be limited: {}", line_count);
    }

    #[test]
    fn test_all_change_types_combined() {
        let lines = vec![
            make_diff_line(LineSource::Base, "context 1", "test.txt"),
            make_diff_line(LineSource::DeletedBase, "deleted base", "test.txt"),
            make_diff_line(LineSource::Committed, "committed add", "test.txt"),
            make_diff_line(LineSource::Base, "context 2", "test.txt"),
            make_diff_line(LineSource::DeletedCommitted, "deleted committed", "test.txt"),
            make_diff_line(LineSource::Staged, "staged add", "test.txt"),
            make_diff_line(LineSource::Base, "context 3", "test.txt"),
            make_diff_line(LineSource::DeletedStaged, "deleted staged", "test.txt"),
            make_diff_line(LineSource::Unstaged, "unstaged add", "test.txt"),
        ];

        let patch = generate_patch(&lines);

        assert!(patch.contains("-deleted base"));
        assert!(patch.contains("+committed add"));
        assert!(patch.contains("-deleted committed"));
        assert!(patch.contains("+staged add"));
        assert!(patch.contains("-deleted staged"));
        assert!(patch.contains("+unstaged add"));
    }

    #[test]
    fn test_new_file_uses_dev_null() {
        // A new file has only additions (no context, no deletions)
        let lines = vec![
            make_diff_line(LineSource::Committed, "line 1", "new_file.txt"),
            make_diff_line(LineSource::Committed, "line 2", "new_file.txt"),
            make_diff_line(LineSource::Committed, "line 3", "new_file.txt"),
        ];

        let patch = generate_patch(&lines);

        assert!(patch.contains("new file mode 100644"));
        assert!(patch.contains("--- /dev/null"));
        assert!(patch.contains("+++ b/new_file.txt"));
        assert!(patch.contains("@@ -0,0 +1,3 @@"));
    }

    #[test]
    fn test_deleted_file_uses_dev_null() {
        // A deleted file has only deletions (no context, no additions)
        let lines = vec![
            make_diff_line(LineSource::DeletedCommitted, "line 1", "deleted.txt"),
            make_diff_line(LineSource::DeletedCommitted, "line 2", "deleted.txt"),
        ];

        let patch = generate_patch(&lines);

        assert!(patch.contains("deleted file mode 100644"));
        assert!(patch.contains("--- a/deleted.txt"));
        assert!(patch.contains("+++ /dev/null"));
        assert!(patch.contains("@@ -1,2 +0,0 @@"));
    }

    #[test]
    fn test_line_numbers_are_correct() {
        // Verify exact line numbers in the generated hunk header
        let lines = vec![
            make_diff_line(LineSource::Base, "line 1", "test.txt"),
            make_diff_line(LineSource::Base, "line 2", "test.txt"),
            make_diff_line(LineSource::Base, "line 3", "test.txt"),
            make_diff_line(LineSource::Committed, "inserted", "test.txt"),
            make_diff_line(LineSource::Base, "line 4", "test.txt"),
        ];

        let patch = generate_patch(&lines);

        // Hunk contains:
        // - Old file: 4 lines (line 1, 2, 3, 4 - context around insertion)
        // - New file: 5 lines (line 1, 2, 3, inserted, 4)
        assert!(patch.contains("@@ -1,4 +1,5 @@"), "Unexpected hunk header in:\n{}", patch);
    }

    #[test]
    fn test_deletion_line_numbers() {
        let lines = vec![
            make_diff_line(LineSource::Base, "keep 1", "test.txt"),
            make_diff_line(LineSource::Base, "keep 2", "test.txt"),
            make_diff_line(LineSource::DeletedCommitted, "removed", "test.txt"),
            make_diff_line(LineSource::Base, "keep 3", "test.txt"),
            make_diff_line(LineSource::Base, "keep 4", "test.txt"),
        ];

        let patch = generate_patch(&lines);

        // Old file: 5 lines (4 kept + 1 deleted)
        // New file: 4 lines (the kept ones)
        assert!(patch.contains("@@ -1,5 +1,4 @@"), "Unexpected hunk header in:\n{}", patch);
    }

    #[test]
    fn test_path_with_spaces() {
        // Git diff format doesn't escape spaces in paths
        let lines = vec![
            make_diff_line(LineSource::Base, "content", "path with spaces/file name.txt"),
            make_diff_line(LineSource::Committed, "new", "path with spaces/file name.txt"),
        ];

        let patch = generate_patch(&lines);

        assert!(patch.contains(
            "diff --git a/path with spaces/file name.txt b/path with spaces/file name.txt"
        ));
        assert!(patch.contains("--- a/path with spaces/file name.txt"));
        assert!(patch.contains("+++ b/path with spaces/file name.txt"));
    }

    #[test]
    fn test_lines_without_file_path_are_skipped() {
        fn make_line_no_path(source: LineSource, content: &str) -> DiffLine {
            DiffLine::new(source, content.to_string(), ' ', None)
        }

        let lines = vec![
            make_line_no_path(LineSource::Base, "orphan line"),
            make_diff_line(LineSource::Base, "context", "test.txt"),
            make_diff_line(LineSource::Committed, "change", "test.txt"),
        ];

        let patch = generate_patch(&lines);

        // Orphan line should not appear in output
        assert!(!patch.contains("orphan"));
        // But the file with path should be processed
        assert!(patch.contains("+change"));
    }

    #[test]
    fn test_lines_with_empty_file_path_are_skipped() {
        fn make_line_empty_path(source: LineSource, content: &str) -> DiffLine {
            DiffLine::new(source, content.to_string(), ' ', None).with_file_path("")
        }

        let lines = vec![
            make_line_empty_path(LineSource::Committed, "orphan"),
            make_diff_line(LineSource::Committed, "real change", "test.txt"),
        ];

        let patch = generate_patch(&lines);

        assert!(!patch.contains("orphan"));
        assert!(patch.contains("+real change"));
    }

    #[test]
    fn test_format_range_helper() {
        assert_eq!(format_range(1, 1), "1");
        assert_eq!(format_range(5, 1), "5");
        assert_eq!(format_range(1, 3), "1,3");
        assert_eq!(format_range(10, 0), "10,0");
        assert_eq!(format_range(0, 0), "0,0");
    }

    fn diff_to_patch(base: &str, working: &str) -> String {
        use crate::diff::{DiffInput, compute_four_way_diff};
        let diff = compute_four_way_diff(DiffInput {
            path: "f.rs",
            base: Some(base),
            head: Some(working),
            index: Some(working),
            working: Some(working),
            old_path: None,
        });
        generate_patch(&diff.lines)
    }

    #[test]
    fn a_modified_line_is_deleted_and_re_added() {
        // The diff shows a modified line once, as the new text with the old text
        // attached for the inline highlight. The patch must still delete the old
        // line; emitting it as context produced an empty patch.
        let patch = diff_to_patch("hello world\n", "hello world!\n");
        assert!(patch.contains("\n-hello world\n+hello world!\n"), "{patch}");
    }

    #[test]
    fn a_deletion_above_a_modified_line_comes_first() {
        // Base line 1 is deleted and base line 2 modified. The deletion was
        // emitted after the modification, so the patch did not apply.
        let patch = diff_to_patch("\n}ai(a}", "}ai(a");
        assert!(patch.contains("\n-\n-}ai(a}\n+}ai(a\n"), "{patch}");
    }

    #[test]
    fn a_committed_line_edited_in_the_index_is_only_an_addition() {
        use crate::diff::{DiffInput, compute_four_way_diff};
        // Base has nothing; HEAD adds "1n mai"; the index edits it to "n mai".
        // Against base that is one added line. The staged edit claimed to come
        // from base, so the patch also deleted "1n mai", which base never had.
        let diff = compute_four_way_diff(DiffInput {
            path: "f.rs",
            base: Some(""),
            head: Some("1n mai"),
            index: Some("n mai"),
            working: Some("n mai"),
            old_path: None,
        });
        let patch = generate_patch(&diff.lines);
        assert!(patch.contains("@@ -0,0 +1 @@\n+n mai\n"), "{patch}");
        assert!(!patch.contains("-1n mai"), "{patch}");
    }

    #[test]
    fn a_line_modified_twice_still_deletes_its_base_line() {
        use crate::diff::{DiffInput, compute_four_way_diff};
        // Base "= 3;3" is edited in HEAD and edited again in the index. The base
        // line must still be deleted: the working line traces back to it only
        // through two edits, which the patch cannot express as one modification.
        let diff = compute_four_way_diff(DiffInput {
            path: "f.rs",
            base: Some("= 3;3"),
            head: Some(" = 3;3"),
            index: Some(" = 3;"),
            working: Some(" = 3;"),
            old_path: None,
        });
        let patch = generate_patch(&diff.lines);
        assert!(patch.contains("-= 3;3\n"), "{patch}");
        assert!(patch.contains("+ = 3;\n"), "{patch}");
    }

    /// `@@ -a[,b] +c[,d] @@` -> `(old_start, old_count, new_start, new_count)`.
    fn parse_hunk_header(line: &str) -> (usize, usize, usize, usize) {
        let inner = line
            .strip_prefix("@@ -")
            .and_then(|s| s.strip_suffix(" @@"))
            .unwrap_or_else(|| panic!("malformed hunk header: {line:?}"));
        let (old, new) = inner.split_once(" +").expect("hunk header has +range");
        let parse_range = |r: &str| -> (usize, usize) {
            match r.split_once(',') {
                Some((s, c)) => (s.parse().unwrap(), c.parse().unwrap()),
                None => (r.parse().unwrap(), 1),
            }
        };
        let (old_start, old_count) = parse_range(old);
        let (new_start, new_count) = parse_range(new);
        (old_start, old_count, new_start, new_count)
    }

    #[test]
    fn modified_line_sets_both_old_and_new_hunk_starts() {
        let patch = diff_to_patch("hello world\n", "hello world!\n");
        assert_eq!(
            patch,
            concat!(
                "diff --git a/f.rs b/f.rs\n",
                "--- a/f.rs\n",
                "+++ b/f.rs\n",
                "@@ -1 +1 @@\n",
                "-hello world\n",
                "+hello world!\n",
            )
        );
    }

    #[test]
    fn hunk_starts_and_counts_track_context_deletions_additions_and_modifications() {
        let mut modified = make_diff_line(LineSource::Base, "mod new", "f.rs");
        modified.old_content = Some("mod old\n".to_string());

        let lines = vec![
            make_diff_line(LineSource::FileHeader, "f.rs", "f.rs"),
            make_diff_line(LineSource::Base, "ctx 1", "f.rs"),
            make_diff_line(LineSource::DeletedBase, "del 1", "f.rs"),
            make_diff_line(LineSource::DeletedCommitted, "del 2", "f.rs"),
            make_diff_line(LineSource::Committed, "add 1", "f.rs"),
            make_diff_line(LineSource::Staged, "add 2", "f.rs"),
            make_diff_line(LineSource::Unstaged, "add 3", "f.rs"),
            modified,
            make_diff_line(LineSource::CanceledCommitted, "canceled", "f.rs"),
            make_diff_line(LineSource::Base, "ctx 2", "f.rs"),
            make_diff_line(LineSource::Base, "ctx 3", "f.rs"),
            make_diff_line(LineSource::Base, "ctx 4", "f.rs"),
            make_diff_line(LineSource::Base, "ctx 5", "f.rs"),
            make_diff_line(LineSource::Base, "ctx 6", "f.rs"),
            make_diff_line(LineSource::Base, "ctx 7", "f.rs"),
            make_diff_line(LineSource::Base, "ctx 8", "f.rs"),
            make_diff_line(LineSource::Base, "ctx 9", "f.rs"),
            make_diff_line(LineSource::DeletedStaged, "tail del", "f.rs"),
            make_diff_line(LineSource::Committed, "tail add 1", "f.rs"),
            make_diff_line(LineSource::Committed, "tail add 2", "f.rs"),
        ];

        let patch_lines = diff_lines_to_patch_lines(&lines);
        let summary: Vec<(char, &str, Option<usize>, Option<usize>)> = patch_lines
            .iter()
            .map(|l| (l.prefix, l.content.as_str(), l.old_line, l.new_line))
            .collect();
        assert_eq!(
            summary,
            vec![
                (' ', "ctx 1", Some(1), Some(1)),
                ('-', "del 1", Some(2), None),
                ('-', "del 2", Some(3), None),
                ('+', "add 1", None, Some(2)),
                ('+', "add 2", None, Some(3)),
                ('+', "add 3", None, Some(4)),
                ('-', "mod old", Some(4), None),
                ('+', "mod new", None, Some(5)),
                (' ', "ctx 2", Some(5), Some(6)),
                (' ', "ctx 3", Some(6), Some(7)),
                (' ', "ctx 4", Some(7), Some(8)),
                (' ', "ctx 5", Some(8), Some(9)),
                (' ', "ctx 6", Some(9), Some(10)),
                (' ', "ctx 7", Some(10), Some(11)),
                (' ', "ctx 8", Some(11), Some(12)),
                (' ', "ctx 9", Some(12), Some(13)),
                ('-', "tail del", Some(13), None),
                ('+', "tail add 1", None, Some(14)),
                ('+', "tail add 2", None, Some(15)),
            ]
        );

        let patch = generate_patch(&lines);
        assert_eq!(
            patch,
            concat!(
                "diff --git a/f.rs b/f.rs\n",
                "--- a/f.rs\n",
                "+++ b/f.rs\n",
                "@@ -1,7 +1,8 @@\n",
                " ctx 1\n",
                "-del 1\n",
                "-del 2\n",
                "+add 1\n",
                "+add 2\n",
                "+add 3\n",
                "-mod old\n",
                "+mod new\n",
                " ctx 2\n",
                " ctx 3\n",
                " ctx 4\n",
                "@@ -10,4 +11,5 @@\n",
                " ctx 7\n",
                " ctx 8\n",
                " ctx 9\n",
                "-tail del\n",
                "+tail add 1\n",
                "+tail add 2\n",
            )
        );
    }

    #[derive(Debug, Clone, Copy)]
    enum SpecOp {
        Context,
        ContextRun(usize),
        Modified,
        Removed(LineSource),
        Added(LineSource),
        Skipped(LineSource),
    }

    fn build_spec_lines(ops: &[SpecOp]) -> (Vec<DiffLine>, Vec<String>, Vec<String>) {
        let mut lines = Vec::new();
        let mut old_file = Vec::new();
        let mut new_file = Vec::new();
        let mut seq = 0usize;

        for &op in ops {
            match op {
                SpecOp::Context => {
                    seq += 1;
                    let text = format!("ctx-{seq}");
                    old_file.push(text.clone());
                    new_file.push(text.clone());
                    lines.push(make_diff_line(LineSource::Base, &text, "f.rs"));
                }
                SpecOp::ContextRun(n) => {
                    for _ in 0..n {
                        seq += 1;
                        let text = format!("ctx-{seq}");
                        old_file.push(text.clone());
                        new_file.push(text.clone());
                        lines.push(make_diff_line(LineSource::Base, &text, "f.rs"));
                    }
                }
                SpecOp::Modified => {
                    seq += 1;
                    let old_text = format!("old-{seq}");
                    let new_text = format!("new-{seq}");
                    old_file.push(old_text.clone());
                    new_file.push(new_text.clone());
                    let mut dl = make_diff_line(LineSource::Base, &new_text, "f.rs");
                    dl.old_content = Some(format!("{old_text}  \n"));
                    lines.push(dl);
                }
                SpecOp::Removed(source) => {
                    seq += 1;
                    let text = format!("rem-{seq}");
                    old_file.push(text.clone());
                    lines.push(make_diff_line(source, &text, "f.rs"));
                }
                SpecOp::Added(source) => {
                    seq += 1;
                    let text = format!("add-{seq}");
                    new_file.push(text.clone());
                    lines.push(make_diff_line(source, &text, "f.rs"));
                }
                SpecOp::Skipped(source) => {
                    seq += 1;
                    let text = format!("skip-{seq}");
                    lines.push(make_diff_line(source, &text, "f.rs"));
                }
            }
        }

        (lines, old_file, new_file)
    }

    proptest::proptest! {
        #![proptest_config(proptest::prelude::ProptestConfig {
            cases: 64,
            failure_persistence: None,
            .. proptest::prelude::ProptestConfig::default()
        })]

        #[test]
        fn patch_hunks_match_line_kinds_counts_and_starts(
            ops in proptest::collection::vec(
                proptest::sample::select(vec![
                    SpecOp::Context,
                    SpecOp::ContextRun(5),
                    SpecOp::ContextRun(8),
                    SpecOp::Modified,
                    SpecOp::Removed(LineSource::DeletedBase),
                    SpecOp::Removed(LineSource::DeletedCommitted),
                    SpecOp::Removed(LineSource::DeletedStaged),
                    SpecOp::Added(LineSource::Committed),
                    SpecOp::Added(LineSource::Staged),
                    SpecOp::Added(LineSource::Unstaged),
                    SpecOp::Skipped(LineSource::CanceledCommitted),
                    SpecOp::Skipped(LineSource::CanceledStaged),
                    SpecOp::Skipped(LineSource::FileHeader),
                    SpecOp::Skipped(LineSource::Elided),
                ]),
                1..24usize,
            )
        ) {
            let (lines, old_file, new_file) = build_spec_lines(&ops);
            let patch_lines = diff_lines_to_patch_lines(&lines);

            let mut exp_old = 0usize;
            let mut exp_new = 0usize;
            for pl in &patch_lines {
                match pl.prefix {
                    ' ' => {
                        exp_old += 1;
                        exp_new += 1;
                        proptest::prop_assert_eq!(pl.old_line, Some(exp_old));
                        proptest::prop_assert_eq!(pl.new_line, Some(exp_new));
                    }
                    '-' => {
                        exp_old += 1;
                        proptest::prop_assert_eq!(pl.old_line, Some(exp_old));
                        proptest::prop_assert_eq!(pl.new_line, None);
                    }
                    '+' => {
                        exp_new += 1;
                        proptest::prop_assert_eq!(pl.old_line, None);
                        proptest::prop_assert_eq!(pl.new_line, Some(exp_new));
                    }
                    other => panic!("unexpected patch prefix {other:?}"),
                }
            }
            proptest::prop_assert_eq!(exp_old, old_file.len());
            proptest::prop_assert_eq!(exp_new, new_file.len());

            let patch = generate_patch(&lines);
            let has_changes = patch_lines.iter().any(|l| l.prefix == '-' || l.prefix == '+');
            if !has_changes {
                proptest::prop_assert!(patch.is_empty(), "unchanged file produced patch:\n{patch}");
                return Ok(());
            }

            let mut old_pos = 0usize;
            let mut rebuilt = Vec::new();
            let mut raw_lines = patch.lines().peekable();
            let mut saw_hunk = false;

            while let Some(line) = raw_lines.next() {
                if !line.starts_with("@@ ") {
                    continue;
                }
                saw_hunk = true;
                let (old_start, old_count, new_start, new_count) = parse_hunk_header(line);
                let hunk_old_idx = if old_count == 0 {
                    old_start
                } else {
                    old_start.checked_sub(1).expect("non-empty old range starts >= 1")
                };
                proptest::prop_assert!(hunk_old_idx >= old_pos && hunk_old_idx <= old_file.len());
                rebuilt.extend_from_slice(&old_file[old_pos..hunk_old_idx]);
                old_pos = hunk_old_idx;

                let expected_new_start = if new_count == 0 { 0 } else { rebuilt.len() + 1 };
                proptest::prop_assert_eq!(new_start, expected_new_start, "patch:\n{}", patch);

                let mut ctx = 0usize;
                let mut rem = 0usize;
                let mut add = 0usize;
                while let Some(&body) = raw_lines.peek() {
                    let Some(prefix) = body.chars().next() else { break };
                    if !matches!(prefix, ' ' | '-' | '+') {
                        break;
                    }
                    let body = raw_lines.next().unwrap();
                    let text = &body[1..];
                    match prefix {
                        ' ' => {
                            ctx += 1;
                            proptest::prop_assert_eq!(&old_file[old_pos], text);
                            old_pos += 1;
                            rebuilt.push(text.to_string());
                        }
                        '-' => {
                            rem += 1;
                            proptest::prop_assert_eq!(&old_file[old_pos], text);
                            old_pos += 1;
                        }
                        '+' => {
                            add += 1;
                            rebuilt.push(text.to_string());
                        }
                        _ => unreachable!(),
                    }
                }
                proptest::prop_assert_eq!(old_count, ctx + rem, "old_count != ctx + rem in:\n{}", patch);
                proptest::prop_assert_eq!(new_count, ctx + add, "new_count != ctx + add in:\n{}", patch);
            }

            proptest::prop_assert!(saw_hunk);
            rebuilt.extend_from_slice(&old_file[old_pos..]);
            proptest::prop_assert_eq!(rebuilt, new_file);
        }
    }

    #[test]
    fn pure_rename_emits_git_rename_patch() {
        use crate::diff::{DiffInput, compute_four_way_diff};
        let diff = compute_four_way_diff(DiffInput {
            path: "new/path.txt",
            base: Some("line 1\nline 2\n"),
            head: Some("line 1\nline 2\n"),
            index: Some("line 1\nline 2\n"),
            working: Some("line 1\nline 2\n"),
            old_path: Some("old/path.txt"),
        });
        let patch = generate_patch(&diff.lines);
        assert!(patch.contains("diff --git a/old/path.txt b/new/path.txt"), "{patch}");
        assert!(patch.contains("rename from old/path.txt"), "{patch}");
        assert!(patch.contains("rename to new/path.txt"), "{patch}");
    }

    #[test]
    fn modified_rename_emits_old_and_new_paths_in_patch() {
        use crate::diff::{DiffInput, compute_four_way_diff};
        let diff = compute_four_way_diff(DiffInput {
            path: "new/path.txt",
            base: Some("line 1\nline 2\n"),
            head: Some("line 1\nline 2 edited\n"),
            index: Some("line 1\nline 2 edited\n"),
            working: Some("line 1\nline 2 edited\n"),
            old_path: Some("old/path.txt"),
        });
        let patch = generate_patch(&diff.lines);
        assert!(patch.contains("diff --git a/old/path.txt b/new/path.txt"), "{patch}");
        assert!(patch.contains("rename from old/path.txt"), "{patch}");
        assert!(patch.contains("rename to new/path.txt"), "{patch}");
        assert!(patch.contains("--- a/old/path.txt"), "{patch}");
        assert!(patch.contains("+++ b/new/path.txt"), "{patch}");
        assert!(patch.contains("-line 2\n+line 2 edited\n"), "{patch}");
    }
}
