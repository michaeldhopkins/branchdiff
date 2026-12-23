use std::path::PathBuf;

use clap::Parser;

use crate::html_page::Refresh;

/// Output mode for the application
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OutputMode {
    /// Interactive TUI mode (default)
    #[default]
    Tui,
    /// Print branchdiff format to stdout
    Print,
    /// Output git patch format to stdout
    Diff,
    /// Output self-contained HTML to stdout
    Html,
    /// List the files in the diff, with status and line counts
    Files,
    /// Print a short hash that changes when the diff does
    Fingerprint,
}

/// Mutually exclusive output format flags.
/// clap's `group(multiple = false)` enforces only one can be set.
#[derive(clap::Args)]
#[group(multiple = false)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "mutually exclusive clap flags, not independent state"
)]
pub struct OutputFlags {
    /// Print diff to stdout and exit (non-interactive mode)
    #[arg(short = 'p', long = "print")]
    print: bool,

    /// Print the changes as a git diff, including untracked files (for git apply / patch)
    #[arg(short = 'd', long = "diff")]
    diff: bool,

    /// Output self-contained styled HTML to stdout; --html=static omits the script that re-fetches the page every 2 seconds
    #[arg(long = "html", value_name = "MODE", num_args = 0..=1, require_equals = true, default_missing_value = "live")]
    html: Option<Refresh>,

    /// List the files in the diff with status and line counts
    #[arg(long = "files")]
    files: bool,

    /// Print a short hash of the diff's base, head and working-copy state
    #[arg(long = "fingerprint")]
    fingerprint: bool,
}

/// Modifiers of one output format each.
#[derive(clap::Args)]
pub struct OutputOptions {
    /// With --files, print JSON (includes "highlighted" per file with --highlight)
    #[arg(long, requires = "files", conflicts_with_all = ["print", "diff", "html", "fingerprint"])]
    pub json: bool,
}

impl OutputFlags {
    pub fn mode(&self) -> OutputMode {
        if self.print {
            OutputMode::Print
        } else if self.diff {
            OutputMode::Diff
        } else if self.html.is_some() {
            OutputMode::Html
        } else if self.files {
            OutputMode::Files
        } else if self.fingerprint {
            OutputMode::Fingerprint
        } else {
            OutputMode::Tui
        }
    }
}

#[derive(Parser)]
#[command(name = "branchdiff")]
#[command(about = "Terminal UI showing unified diff of current branch vs its base")]
// Provide our own version flag so the primary short is `-v` (the convention users
// reach for); `-V` is kept as an alias to avoid breaking muscle memory.
#[command(version, disable_version_flag = true)]
pub struct Cli {
    /// Print version
    #[arg(short = 'v', short_alias = 'V', long = "version", action = clap::ArgAction::Version)]
    version: Option<bool>,

    /// Path to repository (default: current directory)
    #[arg(default_value = ".")]
    pub path: PathBuf,

    /// Compare against this base instead of the detected one.
    ///
    /// jj: any revset (e.g. `main@origin`, `develop`, a change id).
    /// git: a branch name, `origin/`-qualified name, or commit.
    ///
    /// Use this when the detected base is wrong — most often a jj repo whose
    /// `trunk()` was pinned to the wrong remote when it was created.
    #[arg(long, value_name = "REV")]
    pub base: Option<String>,

    /// Show the diff as of this revision instead of the working copy, without checking it out.
    ///
    /// jj: any single-commit revset (e.g. `feature`, `@-`, a change id).
    /// git: a branch name, `origin/`-qualified name, tag, or commit.
    #[arg(long, value_name = "REV")]
    pub head: Option<String>,

    /// Highlight hunks and lines introduced by this commit or revision range.
    ///
    /// Shown in the TUI, `--print`, `--html`, and `--files --json` (ignored by
    /// `--diff` and plain `--files`).
    ///
    /// jj: any revset (e.g. `feature@origin..feature`, `@`, a change id).
    /// git: a commit range (`A..B`, `A...B`) or a single commit/ref.
    #[arg(long, value_name = "REVSET")]
    pub highlight: Option<String>,

    /// Disable automatic fetching of base branch
    #[arg(long)]
    pub no_auto_fetch: bool,

    /// Read review comments from PATH (- for stdin)
    #[arg(long = "comments", value_name = "PATH")]
    pub comments: Option<PathBuf>,

    /// Render a unified diff (git diff, jj diff --git, a GitHub .diff file) read from SOURCE, instead of scanning a repository
    ///
    /// `-` (or no value) reads stdin. Combines with --print and --html;
    /// without them it opens the TUI. No repository is needed.
    #[arg(
        long = "patch",
        value_name = "SOURCE",
        num_args = 0..=1,
        default_missing_value = "-",
        conflicts_with_all = ["path", "base", "head", "highlight", "no_auto_fetch", "benchmark"]
    )]
    pub patch: Option<String>,

    #[command(flatten)]
    pub output: OutputFlags,

    #[command(flatten)]
    pub options: OutputOptions,

    /// Run stress test for profiling (renders N frames with simulated input)
    #[arg(long, value_name = "FRAMES")]
    pub benchmark: Option<usize>,
}

impl Cli {
    /// Whether to fetch the base branch in the background: on unless
    /// `--no-auto-fetch`.
    pub fn auto_fetch(&self) -> bool {
        !self.no_auto_fetch
    }

    /// Whether an `--html` page keeps itself current.
    pub fn refresh(&self) -> Refresh {
        self.output.html.unwrap_or(Refresh::Live)
    }

    /// Options for VCS backend detection and initialization.
    pub fn vcs_options(&self) -> crate::vcs::VcsOptions<'_> {
        crate::vcs::VcsOptions {
            base: self.base.as_deref(),
            head: self.head.as_deref(),
            highlight: self.highlight.as_deref(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;
    use clap::error::ErrorKind;

    #[test]
    fn cli_definition_is_valid() {
        Cli::command().debug_assert();
    }

    #[test]
    fn each_output_flag_selects_its_mode() {
        let mode = |args: &[&str]| {
            Cli::try_parse_from(std::iter::once("branchdiff").chain(args.iter().copied()))
                .map(|cli| cli.output.mode())
                .ok()
        };
        assert_eq!(mode(&[]), Some(OutputMode::Tui));
        assert_eq!(mode(&["--print"]), Some(OutputMode::Print));
        assert_eq!(mode(&["-d"]), Some(OutputMode::Diff));
        assert_eq!(mode(&["--html"]), Some(OutputMode::Html));
    }

    /// `Cli` does not derive `Debug`, so `unwrap_err()` (which requires the `Ok`
    /// type be `Debug`) won't compile — assert on the kind directly.
    fn version_kind(arg: &str) -> Option<ErrorKind> {
        Cli::try_parse_from(["branchdiff", arg]).err().map(|e| e.kind())
    }

    #[test]
    fn auto_fetch_is_on_by_default_and_off_with_the_flag() {
        let parse = |args: &[&str]| {
            let Ok(cli) = Cli::try_parse_from(args) else { panic!("{args:?} should parse") };
            cli
        };
        assert!(parse(&["branchdiff"]).auto_fetch());
        assert!(!parse(&["branchdiff", "--no-auto-fetch"]).auto_fetch());
    }

    fn parse(args: &[&str]) -> Result<Cli, clap::Error> {
        Cli::try_parse_from(std::iter::once("branchdiff").chain(args.iter().copied()))
    }

    #[test]
    fn files_and_fingerprint_select_their_modes() {
        let mode = |args: &[&str]| parse(args).ok().map(|cli| cli.output.mode());
        assert_eq!(mode(&["--files"]), Some(OutputMode::Files));
        assert_eq!(mode(&["--fingerprint"]), Some(OutputMode::Fingerprint));
    }

    #[test]
    fn output_flags_exclude_each_other() {
        for pair in
            [["--files", "--html"], ["--fingerprint", "--files"], ["--print", "--fingerprint"]]
        {
            assert!(parse(&pair).is_err(), "{pair:?} should conflict");
        }
    }

    #[test]
    fn json_needs_files() {
        assert!(parse(&["--files", "--json"]).is_ok_and(|c| c.options.json));
        assert!(parse(&["--json"]).is_err());
        assert!(parse(&["--html", "--json"]).is_err());
    }

    #[test]
    fn html_is_live_alone_and_static_with_a_value() {
        assert_eq!(parse(&["--html"]).unwrap().refresh(), Refresh::Live);
        assert_eq!(parse(&["--html=live"]).unwrap().refresh(), Refresh::Live);
        assert_eq!(parse(&["--html=static"]).unwrap().refresh(), Refresh::Off);
        assert_eq!(parse(&["--html=static"]).unwrap().output.mode(), OutputMode::Html);
        assert_eq!(parse(&["--print"]).unwrap().refresh(), Refresh::Live);
    }

    /// `--html` followed by a path must still mean "HTML of that repository".
    #[test]
    fn a_bare_html_does_not_swallow_the_path() {
        let cli = parse(&["--html", "/some/repo"]).unwrap();
        assert_eq!(cli.path, std::path::PathBuf::from("/some/repo"));
        assert_eq!(cli.refresh(), Refresh::Live);
        assert!(parse(&["--html", "static"]).is_ok_and(|c| c.path.as_os_str() == "static"));
    }

    #[test]
    fn an_unknown_html_value_is_refused() {
        assert!(parse(&["--html=fast"]).is_err());
    }

    #[test]
    fn comments_flag_accepts_path_or_stdin_across_modes() {
        let tui = parse(&["--comments", "review.jsonl"]).unwrap();
        assert_eq!(tui.comments, Some(PathBuf::from("review.jsonl")));
        assert_eq!(tui.output.mode(), OutputMode::Tui);

        let html = parse(&["--html", "--comments", "-"]).unwrap();
        assert_eq!(html.comments, Some(PathBuf::from("-")));
        assert_eq!(html.output.mode(), OutputMode::Html);

        let print = parse(&["--print", "--comments=notes.txt"]).unwrap();
        assert_eq!(print.comments, Some(PathBuf::from("notes.txt")));
        assert_eq!(print.output.mode(), OutputMode::Print);
    }

    #[test]
    fn head_flag_parses_with_base_and_output_modes() {
        let cli = parse(&[
            "--base",
            "main",
            "--head",
            "feature",
            "--highlight",
            "feature@origin..feature",
            "--print",
        ])
        .unwrap();
        assert_eq!(cli.base.as_deref(), Some("main"));
        assert_eq!(cli.head.as_deref(), Some("feature"));
        assert_eq!(cli.highlight.as_deref(), Some("feature@origin..feature"));
        assert_eq!(cli.vcs_options().base, Some("main"));
        assert_eq!(cli.vcs_options().head, Some("feature"));
        assert_eq!(cli.vcs_options().highlight, Some("feature@origin..feature"));
        assert_eq!(cli.output.mode(), OutputMode::Print);
    }

    #[test]
    fn version_flag_accepts_lowercase_v() {
        // The original bug: `-v` was rejected while only `-V` worked.
        assert_eq!(version_kind("-v"), Some(ErrorKind::DisplayVersion));
    }

    #[test]
    fn version_flag_keeps_uppercase_and_long_aliases() {
        for arg in ["-V", "--version"] {
            assert_eq!(
                version_kind(arg),
                Some(ErrorKind::DisplayVersion),
                "expected version output for {arg}"
            );
        }
    }

    #[test]
    fn patch_defaults_to_stdin_and_accepts_a_file() {
        let stdin = parse(&["--patch"]).unwrap();
        assert_eq!(stdin.patch.as_deref(), Some("-"));
        assert_eq!(stdin.output.mode(), OutputMode::Tui);

        let file = parse(&["--patch", "change.diff"]).unwrap();
        assert_eq!(file.patch.as_deref(), Some("change.diff"));

        let explicit_stdin = parse(&["--patch", "-"]).unwrap();
        assert_eq!(explicit_stdin.patch.as_deref(), Some("-"));
    }

    #[test]
    fn patch_combines_with_print_and_html() {
        for args in [["--patch", "-p"], ["--patch", "--print"], ["--patch", "--html"]] {
            let cli = parse(&args).unwrap();
            assert_eq!(cli.patch.as_deref(), Some("-"), "{args:?}");
        }
        assert_eq!(parse(&["--patch", "--print"]).unwrap().output.mode(), OutputMode::Print);
        assert_eq!(parse(&["--patch", "--html"]).unwrap().output.mode(), OutputMode::Html);
    }

    #[test]
    fn patch_is_refused_with_repository_options() {
        for args in [
            vec!["--patch", "--head", "feature"],
            vec!["--patch", "--base", "main"],
            vec!["--patch", "--highlight", "main..feature"],
            vec!["--patch", "--no-auto-fetch"],
            vec!["--patch", "--benchmark", "10"],
            // The repo positional, in both orders that set it explicitly.
            vec!["--patch", "-", "/some/repo"],
            vec!["/some/repo", "--patch", "-"],
        ] {
            assert!(parse(&args).is_err(), "{args:?} should conflict with --patch");
        }
    }

    #[test]
    fn patch_takes_the_next_token_as_its_source() {
        // `--patch myrepo` reads a patch file named myrepo; it is not a repo path.
        let cli = parse(&["--patch", "change.diff"]).unwrap();
        assert_eq!(cli.patch.as_deref(), Some("change.diff"));
        assert_eq!(cli.path, PathBuf::from("."));
    }

    #[test]
    fn patch_help_offers_stdin_and_the_render_modes() {
        let mut cmd = Cli::command();
        let mut buf = Vec::new();
        cmd.write_long_help(&mut buf).unwrap();
        let help = String::from_utf8(buf).unwrap();
        let start = help.find("--patch").expect("help should document --patch");
        let rest = &help[start..];
        let end = rest.find("\n  -").unwrap_or(rest.len());
        let section = &rest[..end];
        assert!(section.contains("[<SOURCE>]"), "{section}");
        assert!(section.contains("stdin"), "{section}");
        assert!(section.contains("--print") && section.contains("--html"), "{section}");
        assert!(section.contains("TUI"), "{section}");
    }
}
