use std::io::{self, Write};

use anyhow::Result;
use ratatui::style::{Color, Modifier, Style};

use crate::comments::render::write_print_comments;
use crate::diff::LineSource;
use crate::highlight::{format_badge_text, print_highlight_marker};
use crate::output::{OutputData, OutputFile};
use crate::ui::colors::print_line_style as line_style;
use crate::ui::gutter::Gutter;
use crate::ui::spans::coalesce_spans;

const RESET: &str = "\x1b[0m";

fn color_to_ansi(color: Color) -> Option<&'static str> {
    match color {
        Color::Black => Some("\x1b[30m"),
        Color::Red => Some("\x1b[31m"),
        Color::Green => Some("\x1b[32m"),
        Color::Yellow => Some("\x1b[33m"),
        Color::Blue => Some("\x1b[34m"),
        Color::Magenta => Some("\x1b[35m"),
        Color::Cyan => Some("\x1b[36m"),
        Color::Gray => Some("\x1b[37m"),
        Color::DarkGray => Some("\x1b[90m"),
        Color::LightRed => Some("\x1b[91m"),
        Color::LightGreen => Some("\x1b[92m"),
        Color::LightYellow => Some("\x1b[93m"),
        Color::LightBlue => Some("\x1b[94m"),
        Color::LightMagenta => Some("\x1b[95m"),
        Color::LightCyan => Some("\x1b[96m"),
        Color::White => Some("\x1b[97m"),
        _ => None,
    }
}

fn style_to_ansi(style: Style) -> String {
    let mut codes = Vec::new();

    if let Some(fg) = style.fg
        && let Some(code) = color_to_ansi(fg)
    {
        codes.push(code);
    }

    if style.add_modifier.contains(Modifier::BOLD) {
        codes.push("\x1b[1m");
    }
    if style.add_modifier.contains(Modifier::DIM) {
        codes.push("\x1b[2m");
    }

    codes.join("")
}

pub fn print_diff(data: &OutputData) -> Result<()> {
    write_diff(&mut io::stdout().lock(), data)
}

/// Render `--print` output to `stdout`. Public so the `patch` bench can print
/// into a buffer instead of the process stdout.
pub fn write_diff(stdout: &mut impl Write, data: &OutputData) -> Result<()> {
    let branch_info = format!("{} | {} vs {}", data.repo_name, data.to_label, data.from_label);
    let file_count = data.files.len();
    let line_count = data.total_additions + data.total_deletions;

    let status = format!(
        "{} | {} file{} | {} line{}",
        branch_info,
        file_count,
        if file_count == 1 { "" } else { "s" },
        line_count,
        if line_count == 1 { "" } else { "s" },
    );

    writeln!(stdout, "\x1b[36m{}{}", status, RESET)?;
    if let Some(legend) = data.highlight_legend() {
        writeln!(stdout, "\x1b[33m{legend}{RESET}")?;
    }
    writeln!(stdout)?;

    let gutter = Gutter::measure(data.files.iter().flat_map(|f| &f.lines), None);

    for file in &data.files {
        print_file(stdout, file, gutter)?;
    }

    Ok(())
}

fn print_file(stdout: &mut impl Write, file: &OutputFile, gutter: Gutter) -> Result<()> {
    let highlight_active = file.highlight.is_active();
    let raw_ln_width = gutter.print_width();
    let line_num_width =
        if raw_ln_width > 0 { raw_ln_width + usize::from(highlight_active) } else { 0 };
    for (line_idx, line) in file.lines.iter().enumerate() {
        let is_moved = line.move_target.is_some();
        let style = if is_moved {
            // Moved lines use magenta (same as canceled — lateral changes)
            Style::default().fg(Color::Magenta)
        } else {
            line_style(line.source)
        };
        let ansi = style_to_ansi(style);

        let line_num_str = gutter.print_cell(line);

        if line.source == LineSource::FileHeader {
            if !line_num_str.is_empty() {
                write!(stdout, "\x1b[90m{} {}", line_num_str, RESET)?;
                if highlight_active {
                    write!(stdout, " ")?;
                }
            }
            if let Some(badge) = format_badge_text(&file.highlight) {
                writeln!(stdout, "{}── {} [{}] ──{}", ansi, line.content, badge, RESET)?;
            } else {
                writeln!(stdout, "{}── {} ──{}", ansi, line.content, RESET)?;
            }
            write_print_comments(stdout, &file.comments, line_idx, line_num_width)?;
            continue;
        }

        if line.source == LineSource::Elided {
            if !line_num_str.is_empty() {
                write!(stdout, "\x1b[90m{} {}", line_num_str, RESET)?;
                if highlight_active {
                    write!(stdout, " ")?;
                }
            }
            writeln!(stdout, "{}┈┈ ⋮ {} ⋮ ┈┈{}", ansi, line.content, RESET)?;
            continue;
        }

        if !line_num_str.is_empty() {
            write!(stdout, "\x1b[90m{} {}", line_num_str, RESET)?;
        }

        let hl_marker = print_highlight_marker(&file.highlight, line_idx);
        let prefix = if is_moved { 'M' } else { line.prefix };
        write!(stdout, "{hl_marker}{ansi}{prefix} ")?;

        if !line.inline_spans.is_empty() {
            let display_spans = coalesce_spans(&line.inline_spans);
            for span in display_spans {
                let span_style = match span.source {
                    Some(source) => line_style(source),
                    None => style,
                };
                let span_ansi = style_to_ansi(span_style);
                write!(stdout, "{}{}{}", span_ansi, span.text, RESET)?;
            }
            writeln!(stdout)?;
        } else {
            writeln!(stdout, "{}{}", line.content, RESET)?;
        }
        write_print_comments(stdout, &file.comments, line_idx, line_num_width)?;
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diff::DiffLine;

    #[test]
    fn test_color_to_ansi_basic_colors() {
        let named = [
            (Color::Black, "\x1b[30m"),
            (Color::Red, "\x1b[31m"),
            (Color::Green, "\x1b[32m"),
            (Color::Yellow, "\x1b[33m"),
            (Color::Blue, "\x1b[34m"),
            (Color::Magenta, "\x1b[35m"),
            (Color::Cyan, "\x1b[36m"),
            (Color::Gray, "\x1b[37m"),
            (Color::DarkGray, "\x1b[90m"),
            (Color::LightRed, "\x1b[91m"),
            (Color::LightGreen, "\x1b[92m"),
            (Color::LightYellow, "\x1b[93m"),
            (Color::LightBlue, "\x1b[94m"),
            (Color::LightMagenta, "\x1b[95m"),
            (Color::LightCyan, "\x1b[96m"),
            (Color::White, "\x1b[97m"),
        ];
        for (color, code) in named {
            assert_eq!(color_to_ansi(color), Some(code), "{color:?}");
        }
    }

    #[test]
    fn test_color_to_ansi_unnamed_colors_have_no_code() {
        assert_eq!(color_to_ansi(Color::Rgb(1, 2, 3)), None);
        assert_eq!(color_to_ansi(Color::Indexed(5)), None);
        assert_eq!(color_to_ansi(Color::Reset), None);
    }

    fn plain_file(lines: Vec<DiffLine>, highlight: bool) -> OutputFile {
        use crate::highlight::FileHighlight;
        let highlight = if highlight {
            FileHighlight {
                label: Some("origin/feat..feat".into()),
                touched: false,
                highlighted_lines: Vec::new(),
                highlighted_hunk_lines: Vec::new(),
            }
        } else {
            Default::default()
        };
        OutputFile {
            path: "a.rs".into(),
            lines,
            additions: 0,
            deletions: 0,
            collapsed: false,
            comments: Default::default(),
            highlight,
        }
    }

    fn print_raw(file: &OutputFile) -> String {
        let mut buf = Vec::new();
        print_file(&mut buf, file, Gutter::measure(&file.lines, None)).unwrap();
        String::from_utf8(buf).unwrap()
    }

    fn print_rows(file: &OutputFile) -> Vec<String> {
        strip_ansi(&print_raw(file)).lines().map(String::from).collect()
    }

    #[test]
    fn write_diff_status_line_sums_additions_and_deletions() {
        let file = |path: &str| OutputFile {
            path: path.into(),
            ..plain_file(vec![DiffLine::file_header(path)], false)
        };
        let data = OutputData {
            repo_name: "r".into(),
            to_label: "feat".into(),
            from_label: "main".into(),
            files: vec![file("a.rs"), file("b.rs")],
            total_additions: 2,
            total_deletions: 1,
        };
        let mut buf = Vec::new();
        write_diff(&mut buf, &data).unwrap();
        let text = String::from_utf8(buf).unwrap();
        assert_eq!(
            text.lines().next().unwrap(),
            "\x1b[36mr | feat vs main | 2 files | 3 lines\x1b[0m",
            "{text:?}"
        );
    }

    #[test]
    fn file_header_without_line_numbers_has_no_gutter_padding() {
        let lines = vec![
            DiffLine::file_header("a.rs"),
            DiffLine::new(LineSource::Committed, "added".into(), '+', None),
        ];
        assert_eq!(print_rows(&plain_file(lines.clone(), false)), ["── a.rs ──", "+ added"]);
        assert_eq!(print_rows(&plain_file(lines, true))[0], "── a.rs ──");
    }

    #[test]
    fn file_header_with_line_numbers_is_padded_to_the_gutter() {
        let lines = vec![
            DiffLine::file_header("a.rs"),
            DiffLine::new(LineSource::Committed, "added".into(), '+', Some(10)),
        ];
        assert_eq!(print_rows(&plain_file(lines.clone(), false)), ["   ── a.rs ──", "10 + added"]);
        assert_eq!(print_rows(&plain_file(lines, true))[0], "    ── a.rs ──");
    }

    #[test]
    fn elided_line_follows_the_gutter() {
        let numbered = vec![
            DiffLine::new(LineSource::Committed, "added".into(), '+', Some(10)),
            DiffLine::elided(5),
        ];
        assert_eq!(
            print_rows(&plain_file(numbered.clone(), false)),
            ["10 + added", "   ┈┈ ⋮ 5 lines ⋮ ┈┈"]
        );
        assert_eq!(print_rows(&plain_file(numbered, true))[1], "    ┈┈ ⋮ 5 lines ⋮ ┈┈");

        let bare = vec![
            DiffLine::new(LineSource::Committed, "added".into(), '+', None),
            DiffLine::elided(5),
        ];
        assert_eq!(print_rows(&plain_file(bare.clone(), false)), ["+ added", "┈┈ ⋮ 5 lines ⋮ ┈┈"]);
        assert_eq!(print_rows(&plain_file(bare, true))[1], "┈┈ ⋮ 5 lines ⋮ ┈┈");
    }

    #[test]
    fn lines_without_numbers_print_no_gutter() {
        let lines = vec![DiffLine::new(LineSource::Committed, "added".into(), '+', None)];
        assert_eq!(print_raw(&plain_file(lines, false)), "\x1b[36m+ added\x1b[0m\n");
    }

    #[test]
    fn inline_spans_are_colored_by_their_own_source() {
        use crate::diff::InlineSpan;
        let mut line = DiffLine::new(LineSource::Unstaged, "abcd".into(), '+', None);
        line.inline_spans = vec![
            InlineSpan { text: "ab".into(), source: None, is_deletion: false },
            InlineSpan {
                text: "cd".into(),
                source: Some(LineSource::Committed),
                is_deletion: false,
            },
        ];
        assert_eq!(
            print_raw(&plain_file(vec![line], false)),
            "\x1b[33m+ \x1b[33mab\x1b[0m\x1b[36mcd\x1b[0m\n"
        );
    }

    #[test]
    fn test_style_to_ansi_with_color() {
        let style = Style::default().fg(Color::Cyan);
        assert_eq!(style_to_ansi(style), "\x1b[36m");
    }

    #[test]
    fn test_style_to_ansi_with_modifiers() {
        let style = Style::default().fg(Color::Red).add_modifier(Modifier::BOLD);
        let ansi = style_to_ansi(style);
        assert!(ansi.contains("\x1b[31m"));
        assert!(ansi.contains("\x1b[1m"));
    }

    #[test]
    fn test_style_to_ansi_with_dim() {
        let style = Style::default().fg(Color::Red).add_modifier(Modifier::DIM);
        let ansi = style_to_ansi(style);
        assert!(ansi.contains("\x1b[31m"));
        assert!(ansi.contains("\x1b[2m"));
    }

    #[test]
    fn test_style_to_ansi_empty() {
        let style = Style::default();
        assert_eq!(style_to_ansi(style), "");
    }

    #[test]
    fn test_print_diff_produces_output() {
        let data = OutputData {
            repo_name: "test".to_string(),
            to_label: "feature".to_string(),
            from_label: "main".to_string(),
            files: vec![OutputFile {
                path: "test.rs".to_string(),
                lines: vec![
                    DiffLine::file_header("test.rs"),
                    DiffLine::new(LineSource::Base, "unchanged".to_string(), ' ', Some(1)),
                    DiffLine::new(LineSource::Committed, "added".to_string(), '+', Some(2)),
                ],
                additions: 1,
                deletions: 0,
                collapsed: false,
                comments: Default::default(),
                highlight: Default::default(),
            }],
            total_additions: 1,
            total_deletions: 0,
        };

        let mut buf = Vec::new();
        write_diff(&mut buf, &data).unwrap();
        let text = String::from_utf8(buf).unwrap();
        assert!(text.starts_with("\x1b[36mtest | feature vs main | 1 file | 1 line"), "{text:?}");
        assert!(text.contains("unchanged"), "{text:?}");
        assert!(text.contains("added"), "{text:?}");
    }

    #[test]
    fn test_print_file_writes_comments_under_anchored_lines() {
        use crate::comments::{CommentSide, ReviewComment, anchor_comments};

        let lines = vec![
            DiffLine::file_header("src/lib.rs"),
            DiffLine::new(LineSource::DeletedBase, "old_call()".to_string(), '-', None)
                .with_old_line_number(4)
                .with_file_path("src/lib.rs"),
            DiffLine::new(LineSource::Committed, "new_call()".to_string(), '+', Some(4))
                .with_file_path("src/lib.rs"),
        ];
        let comments = anchor_comments(
            &lines,
            &[
                ReviewComment {
                    path: "src/lib.rs".into(),
                    start_line: None,
                    end_line: None,
                    side: CommentSide::New,
                    body: "Header comment body".into(),
                    author: Some("alice".into()),
                    suggestion: None,
                    outdated: false,
                },
                ReviewComment {
                    path: "src/lib.rs".into(),
                    start_line: Some(4),
                    end_line: Some(4),
                    side: CommentSide::Old,
                    body: "Deleted line comment".into(),
                    author: None,
                    suggestion: None,
                    outdated: false,
                },
                ReviewComment {
                    path: "src/lib.rs".into(),
                    start_line: Some(4),
                    end_line: Some(4),
                    side: CommentSide::New,
                    body: "Added line comment".into(),
                    author: Some("bob".into()),
                    suggestion: None,
                    outdated: false,
                },
            ],
        );
        let file = OutputFile {
            path: "src/lib.rs".into(),
            lines,
            additions: 1,
            deletions: 1,
            collapsed: false,
            comments,
            highlight: Default::default(),
        };

        let mut buf = Vec::new();
        print_file(&mut buf, &file, Gutter::measure(&file.lines, None)).unwrap();
        let out = String::from_utf8(buf).unwrap();

        let header_pos = out.find("── src/lib.rs ──").unwrap();
        let file_comment_pos = out.find("Header comment body").unwrap();
        let old_line_pos = out.find("old_call()").unwrap();
        let old_comment_pos = out.find("Deleted line comment").unwrap();
        let new_line_pos = out.find("new_call()").unwrap();
        let new_comment_pos = out.find("Added line comment").unwrap();

        assert!(header_pos < file_comment_pos && file_comment_pos < old_line_pos, "{out}");
        assert!(old_line_pos < old_comment_pos && old_comment_pos < new_line_pos, "{out}");
        assert!(new_line_pos < new_comment_pos, "{out}");
    }

    fn strip_ansi(text: &str) -> String {
        let mut out = String::new();
        let mut chars = text.chars();
        while let Some(c) = chars.next() {
            if c == '\x1b' {
                for d in chars.by_ref() {
                    if d == 'm' {
                        break;
                    }
                }
            } else {
                out.push(c);
            }
        }
        out
    }

    #[test]
    fn print_shows_old_and_new_numbers_in_two_columns() {
        let lines = vec![
            DiffLine::file_header("a.rs"),
            DiffLine::new(LineSource::Base, "same".into(), ' ', Some(9)).with_old_line_number(8),
            DiffLine::new(LineSource::DeletedBase, "gone".into(), '-', None)
                .with_old_line_number(9),
            DiffLine::new(LineSource::Committed, "fresh".into(), '+', Some(10)),
        ];
        let file = OutputFile {
            path: "a.rs".into(),
            lines,
            additions: 1,
            deletions: 1,
            collapsed: false,
            comments: Default::default(),
            highlight: Default::default(),
        };
        let mut buf = Vec::new();
        print_file(&mut buf, &file, Gutter::measure(&file.lines, None)).unwrap();
        let out = strip_ansi(&String::from_utf8(buf).unwrap());
        let rows: Vec<&str> = out.lines().collect();
        assert_eq!(rows[1], "8  9   same", "{out}");
        assert_eq!(rows[2], "9    - gone", "{out}");
        assert_eq!(rows[3], "  10 + fresh", "{out}");
    }

    #[test]
    fn print_without_old_numbers_keeps_the_single_column() {
        let lines = vec![DiffLine::new(LineSource::Committed, "fresh".into(), '+', Some(10))];
        let file = OutputFile {
            path: "a.rs".into(),
            lines,
            additions: 1,
            deletions: 0,
            collapsed: false,
            comments: Default::default(),
            highlight: Default::default(),
        };
        let mut buf = Vec::new();
        print_file(&mut buf, &file, Gutter::measure(&file.lines, None)).unwrap();
        assert_eq!(strip_ansi(&String::from_utf8(buf).unwrap()), "10 + fresh\n");
    }

    #[test]
    fn test_line_style_produces_correct_ansi() {
        let committed_style = line_style(LineSource::Committed);
        assert_eq!(committed_style.fg, Some(Color::Cyan));

        let staged_style = line_style(LineSource::Staged);
        assert_eq!(staged_style.fg, Some(Color::Green));

        let unstaged_style = line_style(LineSource::Unstaged);
        assert_eq!(unstaged_style.fg, Some(Color::Yellow));

        let deleted_style = line_style(LineSource::DeletedBase);
        assert_eq!(deleted_style.fg, Some(Color::Red));

        let file_header_style = line_style(LineSource::FileHeader);
        assert_eq!(file_header_style.fg, Some(Color::White));
        assert!(file_header_style.add_modifier.contains(Modifier::BOLD));
    }

    #[test]
    fn print_renders_highlight_legend_badge_and_markers() {
        use crate::comments::{CommentSide, ReviewComment, anchor_comments};
        use crate::diff::{DiffInput, compute_four_way_diff};
        use crate::highlight::{HighlightPair, compute_file_highlight};

        let base = "ctx\n";
        let commit1 = "ctx\nearlier\n";
        let commit2 = "ctx\nearlier\nnewly_highlighted\n";
        let mut diff = compute_four_way_diff(DiffInput {
            path: "a.rs",
            base: Some(base),
            head: Some(commit2),
            index: Some(commit2),
            working: Some(commit2),
            old_path: None,
        });
        for line in &mut diff.lines {
            line.file_path = Some("a.rs".into());
        }
        let hl = compute_file_highlight(
            &diff,
            Some(base),
            Some(commit2),
            "origin/feat..feat",
            &[HighlightPair { before: Some(commit1), after: Some(commit2) }],
        );
        let comments = anchor_comments(
            &diff.lines,
            &[ReviewComment {
                path: "a.rs".into(),
                start_line: Some(3),
                end_line: Some(3),
                side: CommentSide::New,
                body: "note on highlighted".into(),
                author: None,
                suggestion: None,
                outdated: false,
            }],
        );
        let file = OutputFile {
            path: "a.rs".into(),
            lines: diff.lines,
            additions: 2,
            deletions: 0,
            collapsed: false,
            comments,
            highlight: hl,
        };
        let data = OutputData {
            repo_name: "r".into(),
            to_label: "feat".into(),
            from_label: "main".into(),
            files: vec![file],
            total_additions: 2,
            total_deletions: 0,
        };
        let legend = data.highlight_legend().expect("highlight legend present");
        assert_eq!(legend, "★ highlighted (origin/feat..feat): 1 line in 1 file (★ line, ┃ hunk)");

        let mut buf = Vec::new();
        print_file(&mut buf, &data.files[0], Gutter::measure(&data.files[0].lines, None)).unwrap();
        let out = strip_ansi(&String::from_utf8(buf).unwrap());
        let rows: Vec<&str> = out.lines().collect();
        assert_eq!(rows[0], "     ── a.rs [★ 1 highlighted] ──", "{out}");
        assert_eq!(rows[1], "1 1    ctx", "{out}");
        assert_eq!(rows[2], "  2 ┃+ earlier", "{out}");
        assert_eq!(rows[3], "  3 ★+ newly_highlighted", "{out}");
        assert_eq!(rows[4], "       💬 new line 3", "{out}");
        assert_eq!(rows[5], "       │  note on highlighted", "{out}");
    }

    /// `print_width() == 0` is the only input where `>` and `>=` disagree.
    /// Highlight is on, so the mutant sets `line_num_width` to 1 and the
    /// comment indent becomes two spaces. The real arm stays at 0.
    #[test]
    fn highlight_with_no_line_numbers_keeps_comment_indent_at_zero() {
        use crate::comments::{CommentSide, ReviewComment, anchor_comments};
        use crate::highlight::FileHighlight;

        let lines = vec![
            DiffLine::file_header("a.rs"),
            DiffLine::new(LineSource::Committed, "added".into(), '+', None).with_file_path("a.rs"),
        ];
        let comments = anchor_comments(
            &lines,
            &[ReviewComment {
                path: "a.rs".into(),
                start_line: None,
                end_line: None,
                side: CommentSide::New,
                body: "gutter stays zero".into(),
                author: None,
                suggestion: None,
                outdated: false,
            }],
        );
        let file = OutputFile {
            path: "a.rs".into(),
            lines,
            additions: 1,
            deletions: 0,
            collapsed: false,
            comments,
            highlight: FileHighlight {
                label: Some("origin/feat..feat".into()),
                touched: false,
                highlighted_lines: Vec::new(),
                highlighted_hunk_lines: Vec::new(),
            },
        };
        let gutter = Gutter::measure(&file.lines, None);
        assert_eq!(gutter.print_width(), 0);
        let mut buf = Vec::new();
        print_file(&mut buf, &file, gutter).unwrap();
        let out = strip_ansi(&String::from_utf8(buf).unwrap());
        let rows: Vec<&str> = out.lines().collect();
        assert_eq!(rows[1], "  💬 file-level", "{out}");
        assert_eq!(rows[2], "  │  gutter stays zero", "{out}");
    }
}
