//! The `--patch` run mode: turning a unified diff read from a file or stdin
//! into the `App` (and stand-in VCS) the renderers and the TUI consume.
//!
//! `main` keeps only the terminal wiring; everything here is testable without
//! one.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use anyhow::{Context, Result};

use crate::app::App;
use crate::cli::OutputMode;
use crate::diff::{DiffLine, FileDiff};
use crate::html_page::Refresh;
use crate::limits::DiffMetrics;
use crate::patch_input;
use crate::startup::PatchRun;
use crate::vcs::{ComparisonContext, RefreshResult, Vcs, VcsBackend, VcsEventType, VcsWatchPaths};

/// The comparison labels a `--patch` run shows: the head side is the patch
/// itself, the base side is where it was read from.
pub fn comparison(from_label: String) -> ComparisonContext {
    ComparisonContext {
        from_label,
        to_label: "patch".to_string(),
        stack_position: None,
        vcs_backend: VcsBackend::Git,
        bookmark_name: None,
        divergence: None,
    }
}

/// The refresh result a patch carries: the parsed files and their flattened
/// lines, with no revision or bookmark context.
pub fn refresh_result(files: Vec<FileDiff>, lines: Vec<DiffLine>) -> RefreshResult {
    let file_count = files.len();
    let total_lines = lines.iter().filter(|l| !l.source.is_header()).count();
    RefreshResult {
        files,
        lines,
        base_identifier: "patch".to_string(),
        base_label: None,
        current_branch: None,
        metrics: DiffMetrics { total_lines, file_count },
        file_links: HashMap::new(),
        stack_position: None,
        bookmark_name: None,
        revision_id: None,
        divergence: None,
    }
}

/// Where a `--patch` run roots itself (the patch file's directory, or the
/// current one for stdin) and the label shown for the source.
pub fn run_context(source: &str) -> Result<(PathBuf, String)> {
    if source == "-" {
        let cwd = std::env::current_dir().context("failed to read the current directory")?;
        return Ok((cwd, "stdin".to_string()));
    }
    let path = PathBuf::from(source);
    let root = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_else(|| PathBuf::from("."));
    let label = path
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_else(|| source.to_string());
    Ok((root, label))
}

/// Deep-copy a parsed file list for the stand-in VCS to re-serve.
pub fn clone_file_diffs(files: &[FileDiff]) -> Vec<FileDiff> {
    files
        .iter()
        .map(|f| {
            let mut copy = FileDiff::new(f.lines.clone());
            copy.old_path = f.old_path.clone();
            copy
        })
        .collect()
}

/// Read and parse `source` (`-`: stdin) into the `App` a `--patch` run
/// renders, with review comments from `comments` attached.
pub fn load(source: &str, comments: Option<&Path>) -> Result<App> {
    let text = patch_input::read_patch_source(source)?;
    let parsed = patch_input::parse_patch(&text)?;
    let (repo_root, from_label) = run_context(source)?;
    let initial = refresh_result(parsed.files, parsed.lines);
    let mut app = App::new(repo_root, comparison(from_label), initial);
    app.load_comments_from(comments)?;
    Ok(app)
}

/// Render `--print` or `--html` output from a patch-loaded `App`.
///
/// The TUI (`PatchRun::Tui`) is not a one-shot render; callers dispatch it
/// themselves since it owns the terminal.
pub fn render_one_shot(run: PatchRun, app: &mut App, refresh: Refresh) -> Result<()> {
    let mode = if run == PatchRun::Print { OutputMode::Print } else { OutputMode::Html };
    app.view.view_mode = crate::startup::view_mode_for(mode);
    let data = crate::output::prepare(app);
    match run {
        PatchRun::Print => crate::print::print_diff(&data),
        PatchRun::Html => crate::html::print_html(&data, &app.image_cache, refresh),
        PatchRun::Tui => Ok(()),
    }
}

/// The stand-in VCS a patch TUI runs against: it re-serves the parsed patch on
/// every refresh, so a refresh trigger (toggle diff base, a stray event)
/// leaves the view unchanged rather than emptying it.
pub fn stand_in_vcs(app: &App) -> Arc<dyn Vcs> {
    Arc::new(PatchVcs {
        repo_root: app.repo_path.clone(),
        from_label: app.comparison.from_label.clone(),
        files: clone_file_diffs(&app.files),
        lines: app.lines().to_vec(),
    })
}

/// A read-only stand-in VCS for `--patch` runs: the parsed patch *is* the
/// repository state, so every refresh re-serves the same data and there is
/// nothing to fetch, watch or lock.
struct PatchVcs {
    repo_root: PathBuf,
    from_label: String,
    files: Vec<FileDiff>,
    lines: Vec<DiffLine>,
}

impl Vcs for PatchVcs {
    fn repo_path(&self) -> &Path {
        &self.repo_root
    }

    fn comparison_context(&self) -> Result<ComparisonContext> {
        Ok(comparison(self.from_label.clone()))
    }

    fn refresh(&self, _: &Arc<AtomicBool>) -> Result<RefreshResult> {
        Ok(refresh_result(clone_file_diffs(&self.files), self.lines.clone()))
    }

    fn single_file_diff(&self, _: &str) -> Option<FileDiff> {
        None
    }

    fn base_identifier(&self) -> Result<String> {
        Ok("patch".to_string())
    }

    fn base_file_bytes(&self, _: &str) -> Result<Option<Vec<u8>>> {
        Ok(None)
    }

    fn working_file_bytes(&self, _: &str) -> Result<Option<Vec<u8>>> {
        Ok(None)
    }

    fn fetch(&self) -> Result<()> {
        Ok(())
    }

    fn has_conflicts(&self) -> Result<bool> {
        Ok(false)
    }

    fn is_locked(&self) -> bool {
        false
    }

    fn watch_paths(&self) -> VcsWatchPaths {
        VcsWatchPaths { files: Vec::new(), recursive_dirs: Vec::new() }
    }

    fn classify_event(&self, _: &Path) -> VcsEventType {
        VcsEventType::Source
    }

    fn backend(&self) -> VcsBackend {
        VcsBackend::Git
    }

    fn current_revision_id(&self) -> Result<String> {
        Ok("patch".to_string())
    }
}

/// A watch-sink for `--patch` runs: there is no repository to watch, so it
/// accepts and ignores everything.
pub struct NoopWatcher;

impl notify::Watcher for NoopWatcher {
    fn new<F: notify::EventHandler>(_: F, _: notify::Config) -> notify::Result<Self> {
        Ok(Self)
    }

    fn watch(&mut self, _: &Path, _: notify::RecursiveMode) -> notify::Result<()> {
        Ok(())
    }

    fn unwatch(&mut self, _: &Path) -> notify::Result<()> {
        Ok(())
    }

    fn kind() -> notify::WatcherKind {
        notify::WatcherKind::NullWatcher
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_patch_comparison_labels_the_source_as_the_base_side() {
        let comparison = comparison("stdin".to_string());
        assert_eq!(comparison.to_label, "patch");
        assert_eq!(comparison.from_label, "stdin");
        assert_eq!(comparison.vcs_backend, VcsBackend::Git);
    }

    #[test]
    fn a_patch_refresh_result_carries_the_parsed_data_and_nothing_else() {
        let file = FileDiff::new(vec![crate::diff::DiffLine::file_header("x.txt")]);
        let line = crate::diff::DiffLine::new(
            crate::diff::LineSource::Committed,
            "added".to_string(),
            '+',
            Some(1),
        );
        let result = refresh_result(vec![file], vec![line]);

        assert_eq!(result.files.len(), 1);
        assert_eq!(result.base_identifier, "patch");
        assert_eq!(result.base_label, None);
        assert_eq!(result.current_branch, None);
        assert_eq!(result.metrics.file_count, 1);
        assert_eq!(result.metrics.total_lines, 1);
        assert!(result.file_links.is_empty());
        assert_eq!(result.stack_position, None);
        assert_eq!(result.bookmark_name, None);
    }

    #[test]
    fn the_run_context_labels_stdin_and_resolves_a_files_directory() {
        let dir = tempfile::tempdir().unwrap();
        let label_dir = dir.path().join("sub");
        std::fs::create_dir(&label_dir).unwrap();
        std::fs::write(label_dir.join("change.diff"), b"").unwrap();

        let source = label_dir.join("change.diff").to_str().unwrap().to_string();
        let (root, label) = run_context(&source).unwrap();
        assert_eq!(root, label_dir);
        assert_eq!(label, "change.diff");
    }

    #[test]
    fn load_builds_an_app_from_a_patch_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("change.diff");
        std::fs::write(&path, "--- a/x.txt\n+++ b/x.txt\n@@ -1 +1 @@\n-old\n+new\n").unwrap();

        let app = load(path.to_str().unwrap(), None).unwrap();
        assert_eq!(app.comparison.to_label, "patch");
        assert_eq!(app.comparison.from_label, "change.diff");
        assert_eq!(app.files.len(), 1);
        assert_eq!(app.files[0].lines[0].content, "x.txt");
    }

    #[test]
    fn load_reports_a_malformed_patch_with_its_line_number() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bad.diff");
        std::fs::write(&path, "this is not a diff\n").unwrap();
        let Err(err) = load(path.to_str().unwrap(), None) else {
            panic!("malformed patch should be an error");
        };
        let message = err.to_string();
        assert!(message.contains("line 1") && message.contains("header"), "{message}");
    }

    #[test]
    fn load_reports_a_missing_patch_file() {
        let Err(err) = load("no such patch file here.diff", None) else {
            panic!("missing patch file should be an error");
        };
        assert!(err.to_string().contains("no such patch file here.diff"), "{err}");
    }

    #[test]
    fn a_renaming_patch_loads_with_both_paths() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rename.diff");
        std::fs::write(
            &path,
            "diff --git a/old.txt b/new.txt\nsimilarity index 100%\nrename from old.txt\nrename to new.txt\n",
        )
        .unwrap();

        let app = load(path.to_str().unwrap(), None).unwrap();
        assert_eq!(app.files.len(), 1);
        assert!(app.files[0].is_rename());
        assert_eq!(app.files[0].lines[0].content, "old.txt → new.txt");
    }

    #[test]
    fn the_stand_in_re_serves_the_patch_and_has_nothing_to_fetch() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("change.diff");
        std::fs::write(
            &path,
            "diff --git a/old.txt b/new.txt\n\
             rename from old.txt\n\
             rename to new.txt\n\
             --- a/old.txt\n\
             +++ b/new.txt\n\
             @@ -1 +1 @@\n\
             -old\n\
             +kept-line\n",
        )
        .unwrap();
        let app = load(path.to_str().unwrap(), None).unwrap();
        let vcs = stand_in_vcs(&app);
        let cancel = Arc::new(AtomicBool::new(false));
        let refreshed = vcs.refresh(&cancel).unwrap();

        assert_eq!(refreshed.files.len(), 1);
        assert!(refreshed.files[0].is_rename());
        assert_eq!(refreshed.files[0].lines[0].content, "old.txt → new.txt");
        assert!(refreshed.lines.iter().any(|line| line.content == "kept-line"));
        assert_eq!(vcs.base_identifier().unwrap(), "patch");
        assert_eq!(vcs.current_revision_id().unwrap(), "patch");
        assert_eq!(vcs.base_file_bytes("old.txt").unwrap(), None);
        assert_eq!(vcs.working_file_bytes("new.txt").unwrap(), None);
        assert!(!vcs.has_conflicts().unwrap());
        assert!(!vcs.is_locked());
    }

    /// `--print` shows every line of the patch. Context view hides a line more
    /// than five away from both the header and the change, so the far line is
    /// how a print run is told apart from the context render.
    #[cfg(unix)]
    #[test]
    fn print_renders_a_context_line_the_context_view_would_hide() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("far.diff");
        // File line 0 is the header (shows lines 0..=5). The change is line 13
        // (shows 8..). Line 6 sits in the gap.
        let patch = "\
--- a/x.txt
+++ b/x.txt
@@ -1,13 +1,13 @@
 ctx1
 ctx2
 ctx3
 ctx4
 ctx5
 FARCONTEXTTOKEN
 near7
 near8
 near9
 near10
 near11
 near12
-oldline
+newline
";
        std::fs::write(&path, patch).unwrap();
        let mut app = load(path.to_str().unwrap(), None).unwrap();
        let rendered = capture_stdout(|| {
            render_one_shot(PatchRun::Print, &mut app, Refresh::Off).unwrap();
        });
        assert!(rendered.contains("newline"), "{rendered}");
        assert!(rendered.contains("FARCONTEXTTOKEN"), "{rendered}");
    }

    /// `--print` writes the process stdout. Point fd 1 at a pipe for the
    /// duration of `f` and read back what was written.
    #[cfg(unix)]
    fn capture_stdout(f: impl FnOnce()) -> String {
        use std::io::{Read, Write};
        use std::os::fd::FromRawFd;

        struct Restore {
            saved: libc::c_int,
            write_fd: libc::c_int,
        }
        impl Drop for Restore {
            fn drop(&mut self) {
                // SAFETY: `saved` is a live dup of the original stdout, and
                // `write_fd` is the pipe end installed over fd 1. Both are
                // closed here so a panic in the test cannot leave fd 1 redirected.
                unsafe {
                    libc::dup2(self.saved, libc::STDOUT_FILENO);
                    libc::close(self.saved);
                    libc::close(self.write_fd);
                }
            }
        }

        static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _lock = LOCK.lock().unwrap_or_else(|poison| poison.into_inner());

        let mut fds = [0; 2];
        // SAFETY: pipe() allocates two fresh fds. The write end is closed by
        // Restore; the read end is owned by the File below.
        let (saved, write_fd) = unsafe {
            assert_eq!(libc::pipe(fds.as_mut_ptr()), 0, "pipe");
            let saved = libc::dup(libc::STDOUT_FILENO);
            assert!(saved >= 0, "dup stdout");
            let _ = std::io::stdout().flush();
            assert_eq!(libc::dup2(fds[1], libc::STDOUT_FILENO), libc::STDOUT_FILENO);
            (saved, fds[1])
        };
        let restore = Restore { saved, write_fd };
        f();
        let _ = std::io::stdout().flush();
        drop(restore);

        let mut reader = unsafe { std::fs::File::from_raw_fd(fds[0]) };
        let mut out = String::new();
        reader.read_to_string(&mut out).unwrap();
        out
    }
}
