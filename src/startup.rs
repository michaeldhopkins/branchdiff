//! Decisions `main` makes before it hands over to a renderer or the TUI.
//!
//! `main` itself only wires these to argv, stdout and the terminal, none of which
//! a unit test can observe. Keeping the choices here lets them be tested.

use ratatui::layout::Rect;

use crate::app::ViewMode;
use crate::cli::OutputMode;
use crate::image_diff::ImageCache;
use crate::output::OutputData;

/// What to do when VCS detection fails at startup.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DetectFailure {
    /// A repository is present, so the failure is the caller's `--base` or a
    /// real VCS error: report that error, not "no repository".
    Propagate,
    /// No repository, and a non-interactive mode has nothing to wait for.
    NotARepo,
    /// No repository yet: the TUI waits for `git init` / `jj init`.
    WaitForRepo,
}

/// How a `--patch` run renders: the TUI by default, or one of the two
/// one-shot formats that make sense for a diff read from a patch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PatchRun {
    Tui,
    Print,
    Html,
}

/// The render mode a `--patch` run uses. `--diff` outputs a patch rather than
/// rendering one, and `--files`/`--fingerprint` need repository state a patch
/// does not carry, so all three are refused with a message naming the flag.
pub fn patch_run(mode: OutputMode) -> Result<PatchRun, String> {
    match mode {
        OutputMode::Tui => Ok(PatchRun::Tui),
        OutputMode::Print => Ok(PatchRun::Print),
        OutputMode::Html => Ok(PatchRun::Html),
        OutputMode::Diff => {
            Err("--patch cannot be combined with --diff, which outputs a patch rather than rendering one".to_string())
        }
        OutputMode::Files => {
            Err("--patch cannot be combined with --files, which needs repository state a patch does not carry".to_string())
        }
        OutputMode::Fingerprint => Err(
            "--patch cannot be combined with --fingerprint, which needs repository state a patch does not carry".to_string(),
        ),
    }
}

pub fn on_detect_failure(repo_dir_present: bool, mode: OutputMode) -> DetectFailure {
    if repo_dir_present {
        DetectFailure::Propagate
    } else if mode != OutputMode::Tui {
        DetectFailure::NotARepo
    } else {
        DetectFailure::WaitForRepo
    }
}

/// Whether `mode` renders once to stdout instead of running the TUI.
pub fn is_one_shot(mode: OutputMode) -> bool {
    mode != OutputMode::Tui
}

/// The view mode a one-shot renderer uses: `--print` shows everything, the
/// others default to context.
pub fn view_mode_for(mode: OutputMode) -> ViewMode {
    match mode {
        OutputMode::Print => ViewMode::Full,
        _ => ViewMode::Context,
    }
}

/// Image paths to load before rendering, in first-seen order and without
/// repeats. Only HTML embeds images; nothing else needs them loaded.
pub fn images_to_preload(mode: OutputMode, data: &OutputData, cache: &ImageCache) -> Vec<String> {
    if mode != OutputMode::Html {
        return Vec::new();
    }
    let mut paths: Vec<String> = Vec::new();
    for line in data.files.iter().flat_map(|f| &f.lines) {
        if line.is_image_marker()
            && let Some(path) = &line.file_path
            && !cache.contains(path)
            && !paths.contains(path)
        {
            paths.push(path.clone());
        }
    }
    paths
}

/// Where the "waiting for a repository" message goes: vertically centred on
/// `line_count` lines, with a line of padding either side, clipped to `area`.
pub fn waiting_message_area(area: Rect, line_count: u16) -> Rect {
    let y = area.height / 2;
    Rect {
        x: 0,
        y: y.saturating_sub(line_count / 2),
        width: area.width,
        height: (line_count + 2).min(area.height),
    }
}

/// Default terminal dimensions for `--benchmark` when `COLUMNS`/`LINES` are unset.
pub const BENCHMARK_COLS: u16 = 120;
pub const BENCHMARK_LINES: u16 = 40;

/// Fixed or environment-injected dimensions (`COLUMNS` x `LINES`) for
/// `--benchmark`, so headless benchmark runs never query `/dev/tty` or `tput`.
pub fn benchmark_size(columns: Option<&str>, lines: Option<&str>) -> (u16, u16) {
    (
        columns.and_then(|s| s.trim().parse().ok()).filter(|&n| n > 0).unwrap_or(BENCHMARK_COLS),
        lines.and_then(|s| s.trim().parse().ok()).filter(|&n| n > 0).unwrap_or(BENCHMARK_LINES),
    )
}

/// Values of `(COLUMNS, LINES)` to export for child processes in headless mode:
/// `Some((cols, rows))` only when running headless, `COLUMNS` is unset, and
/// `/dev/tty` cannot be opened (so child `jj` commands never fall back to `tput`).
pub fn pin_headless_size_env(
    headless: bool,
    columns: Option<&str>,
    lines: Option<&str>,
    has_controlling_tty: bool,
) -> Option<(u16, u16)> {
    if headless && columns.is_none() && !has_controlling_tty {
        Some(benchmark_size(columns, lines))
    } else {
        None
    }
}

/// Pins `COLUMNS`/`LINES` for child processes when this run is headless and
/// has no controlling terminal, and returns the size `--benchmark` renders at.
///
/// # Safety
///
/// Writes the process environment: call it before any thread is spawned.
pub unsafe fn pin_headless_env(headless: bool) -> (u16, u16) {
    let (columns, lines) = (std::env::var("COLUMNS").ok(), std::env::var("LINES").ok());
    let has_controlling_tty = std::fs::File::open("/dev/tty").is_ok();
    if let Some((cols, rows)) =
        pin_headless_size_env(headless, columns.as_deref(), lines.as_deref(), has_controlling_tty)
    {
        // SAFETY: the caller guarantees no other thread reads the environment.
        unsafe { std::env::set_var("COLUMNS", cols.to_string()) };
        unsafe { std::env::set_var("LINES", rows.to_string()) };
    }
    benchmark_size(columns.as_deref(), lines.as_deref())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diff::{DiffLine, LineSource};
    use crate::image_diff::ImageDiffState;
    use crate::output::OutputFile;

    #[test]
    fn a_present_repo_always_propagates_the_real_error() {
        for mode in [OutputMode::Tui, OutputMode::Print, OutputMode::Diff, OutputMode::Html] {
            assert_eq!(on_detect_failure(true, mode), DetectFailure::Propagate, "{mode:?}");
        }
    }

    #[test]
    fn no_repo_waits_only_in_the_tui() {
        assert_eq!(on_detect_failure(false, OutputMode::Tui), DetectFailure::WaitForRepo);
        for mode in [OutputMode::Print, OutputMode::Diff, OutputMode::Html] {
            assert_eq!(on_detect_failure(false, mode), DetectFailure::NotARepo, "{mode:?}");
        }
    }

    #[test]
    fn every_mode_but_the_tui_is_one_shot() {
        assert!(!is_one_shot(OutputMode::Tui));
        for mode in [OutputMode::Print, OutputMode::Diff, OutputMode::Html] {
            assert!(is_one_shot(mode), "{mode:?}");
        }
    }

    #[test]
    fn print_shows_everything_and_the_rest_default_to_context() {
        assert_eq!(view_mode_for(OutputMode::Print), ViewMode::Full);
        assert_eq!(view_mode_for(OutputMode::Html), ViewMode::Context);
        assert_eq!(view_mode_for(OutputMode::Diff), ViewMode::Context);
    }

    fn image(path: &str) -> DiffLine {
        DiffLine::new(LineSource::Unstaged, "[image]".to_string(), ' ', None).with_file_path(path)
    }

    fn text(path: &str) -> DiffLine {
        DiffLine::new(LineSource::Unstaged, "let x = 1;".to_string(), ' ', None)
            .with_file_path(path)
    }

    fn data(lines: Vec<DiffLine>) -> OutputData {
        OutputData {
            repo_name: "repo".into(),
            to_label: "to".into(),
            from_label: "from".into(),
            files: vec![OutputFile {
                path: "f".into(),
                lines,
                additions: 0,
                deletions: 0,
                collapsed: false,
                comments: Default::default(),
                highlight: Default::default(),
            }],
            total_additions: 0,
            total_deletions: 0,
        }
    }

    fn loaded() -> ImageDiffState {
        ImageDiffState { before: None, after: None }
    }

    #[test]
    fn html_preloads_each_uncached_image_once_in_order() {
        let d = data(vec![image("b.png"), text("c.rs"), image("a.png"), image("b.png")]);
        let mut cache = ImageCache::new();
        assert_eq!(images_to_preload(OutputMode::Html, &d, &cache), ["b.png", "a.png"]);

        cache.insert("b.png".into(), loaded());
        assert_eq!(images_to_preload(OutputMode::Html, &d, &cache), ["a.png"]);
    }

    #[test]
    fn only_html_preloads_images() {
        let d = data(vec![image("a.png")]);
        let cache = ImageCache::new();
        for mode in [OutputMode::Tui, OutputMode::Print, OutputMode::Diff] {
            assert!(images_to_preload(mode, &d, &cache).is_empty(), "{mode:?}");
        }
    }

    #[test]
    fn the_waiting_message_is_centred_with_padding() {
        let area = Rect { x: 0, y: 0, width: 80, height: 24 };
        assert_eq!(waiting_message_area(area, 4), Rect { x: 0, y: 10, width: 80, height: 6 });
        assert_eq!(waiting_message_area(area, 7), Rect { x: 0, y: 9, width: 80, height: 9 });
    }

    #[test]
    fn the_waiting_message_is_clipped_to_a_short_terminal() {
        let area = Rect { x: 0, y: 0, width: 30, height: 5 };
        assert_eq!(waiting_message_area(area, 4), Rect { x: 0, y: 0, width: 30, height: 5 });
    }

    #[test]
    fn benchmark_size_defaults_to_fixed_dimensions_and_honours_env_overrides() {
        assert_eq!(benchmark_size(None, None), (120, 40));
        assert_eq!(benchmark_size(Some("160"), Some("50")), (160, 50));
        assert_eq!(benchmark_size(Some(" 80 "), Some(" 24 ")), (80, 24));
        assert_eq!(benchmark_size(Some("1"), Some("1")), (1, 1));
        assert_eq!(benchmark_size(Some("0"), Some("0")), (120, 40));
        assert_eq!(benchmark_size(Some(""), Some("invalid")), (120, 40));
    }

    #[test]
    fn pin_headless_size_env_returns_dimensions_only_when_headless_unset_and_without_tty() {
        assert_eq!(pin_headless_size_env(false, None, None, false), None);
        assert_eq!(pin_headless_size_env(true, None, None, true), None);
        assert_eq!(pin_headless_size_env(true, Some("90"), Some("25"), false), None);
        assert_eq!(pin_headless_size_env(true, Some("50"), None, false), None);
        assert_eq!(pin_headless_size_env(true, None, None, false), Some((120, 40)));
        assert_eq!(pin_headless_size_env(true, None, Some("25"), false), Some((120, 25)));
    }

    #[test]
    fn patch_runs_render_in_the_tui_print_and_html() {
        assert_eq!(patch_run(OutputMode::Tui), Ok(PatchRun::Tui));
        assert_eq!(patch_run(OutputMode::Print), Ok(PatchRun::Print));
        assert_eq!(patch_run(OutputMode::Html), Ok(PatchRun::Html));
    }

    #[test]
    fn patch_is_refused_with_diff_files_and_fingerprint() {
        for mode in [OutputMode::Diff, OutputMode::Files, OutputMode::Fingerprint] {
            let Err(message) = patch_run(mode) else {
                panic!("{mode:?} should be refused for --patch");
            };
            let flag = match mode {
                OutputMode::Diff => "--diff",
                OutputMode::Files => "--files",
                _ => "--fingerprint",
            };
            assert!(message.contains(flag), "message should name {flag}: {message}");
            assert!(message.contains("--patch"), "message should name --patch: {message}");
        }
    }
}
