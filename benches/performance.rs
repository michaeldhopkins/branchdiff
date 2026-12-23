//! Performance benchmarks for branchdiff
//!
//! Run with: cargo bench
//! Quick run: cargo bench -- --quick
//! Single benchmark: cargo bench frame_context

use criterion::{BenchmarkId, Criterion, criterion_group, criterion_main};
use std::hint::black_box;
use std::time::Duration;

use branchdiff::app::{App, FrameContext, ViewMode};
use branchdiff::diff::{DiffLine, LineSource};
use branchdiff::html_page::Refresh;

#[path = "support/html_fixture.rs"]
mod html_fixture;

/// Create a synthetic diff with the given number of files and lines per file.
/// If `with_inline_diffs` is true, adds old_content to trigger inline span computation.
fn create_test_diff(
    file_count: usize,
    lines_per_file: usize,
    with_inline_diffs: bool,
) -> Vec<DiffLine> {
    let mut lines = Vec::with_capacity(file_count * (lines_per_file + 2));

    for f in 0..file_count {
        lines.push(DiffLine::file_header(&format!("src/file_{}.rs", f)));

        for l in 0..lines_per_file {
            let (source, prefix) = match l % 10 {
                0 => (LineSource::Committed, '+'),
                1 => (LineSource::Staged, '+'),
                2 => (LineSource::Unstaged, '+'),
                3 => (LineSource::DeletedBase, '-'),
                4 => (LineSource::DeletedCommitted, '-'),
                _ => (LineSource::Base, ' '),
            };

            let mut line = DiffLine::new(
                source,
                format!("    let variable_{} = some_content_here_{};", l, f),
                prefix,
                Some(l + 1),
            );

            // Add old_content for changed lines to trigger inline diff computation
            if with_inline_diffs
                && (source == LineSource::Committed
                    || source == LineSource::Staged
                    || source == LineSource::Unstaged)
            {
                line.old_content =
                    Some(format!("    let old_var_{} = different_content_{};", l, f));
            }

            lines.push(line);
        }

        lines.push(DiffLine::new(LineSource::Base, String::new(), ' ', None));
    }

    lines
}

/// Benchmark FrameContext creation - runs every render frame
fn bench_frame_context(c: &mut Criterion) {
    let mut group = c.benchmark_group("frame_context");
    group.measurement_time(Duration::from_secs(3));

    for (files, lines_per_file, label) in [(10, 100, "1k_lines"), (30, 300, "10k_lines")] {
        let diff = create_test_diff(files, lines_per_file, false);

        for mode in [ViewMode::Full, ViewMode::Context, ViewMode::CommitOnly] {
            let mode_label = match mode {
                ViewMode::Full => "full",
                ViewMode::Context => "context",
                ViewMode::CommitOnly => "commit_only",
                ViewMode::BookmarkOnly => "bookmark_only",
            };

            let mut app = App::new_for_bench(diff.clone());
            app.view.view_mode = mode;
            app.view.viewport_height = 50;

            group.bench_with_input(BenchmarkId::new(mode_label, label), &(), |b, _| {
                b.iter(|| black_box(FrameContext::new(&app)))
            });
        }
    }

    group.finish();
}

/// Benchmark inline span computation - the expensive diff highlighting
fn bench_inline_spans(c: &mut Criterion) {
    let mut group = c.benchmark_group("inline_spans");
    group.measurement_time(Duration::from_secs(3));

    // Create diff with inline diffs enabled
    let diff = create_test_diff(20, 200, true);
    let mut app = App::new_for_bench(diff);
    app.view.viewport_height = 50;

    // Count lines that need inline spans
    let lines_with_old: usize = app.lines().iter().filter(|l| l.old_content.is_some()).count();

    group.bench_function(format!("ensure_visible_{}_candidates", lines_with_old), |b| {
        b.iter(|| {
            // Reset inline spans
            app.clear_inline_spans();
            app.ensure_inline_spans_for_visible(50);
            black_box(app.lines().iter().filter(|l| !l.inline_spans.is_empty()).count())
        })
    });

    group.finish();
}

/// Benchmark scroll operations with FrameContext
fn bench_navigation(c: &mut Criterion) {
    let mut group = c.benchmark_group("navigation");
    group.measurement_time(Duration::from_secs(2));

    let diff = create_test_diff(30, 300, false);

    // Scroll operations
    {
        let mut app = App::new_for_bench(diff.clone());
        app.view.viewport_height = 50;
        app.view.scroll_offset = 100;

        group.bench_function("scroll_down_10", |b| {
            b.iter(|| {
                app.scroll_down(10);
                app.scroll_up(10); // Reset for next iteration
                black_box(app.view.scroll_offset)
            })
        });
    }

    // Page operations
    {
        let mut app = App::new_for_bench(diff.clone());
        app.view.viewport_height = 50;
        app.view.scroll_offset = 100;

        group.bench_function("page_down", |b| {
            b.iter(|| {
                app.page_down();
                app.page_up(); // Reset
                black_box(app.view.scroll_offset)
            })
        });
    }

    // go_to_bottom (needs max_scroll computation)
    {
        let mut app = App::new_for_bench(diff.clone());
        app.view.viewport_height = 50;

        group.bench_function("go_to_bottom", |b| {
            b.iter(|| {
                app.view.scroll_offset = 0;
                app.go_to_bottom();
                black_box(app.view.scroll_offset)
            })
        });
    }

    // go_to_top (resets scroll and sub_row, then invalidates the view)
    {
        let mut app = App::new_for_bench(diff.clone());
        app.view.viewport_height = 50;

        group.bench_function("go_to_top", |b| {
            b.iter(|| {
                app.view.scroll_offset = black_box(100);
                black_box(&mut app).go_to_top();
                black_box(app.view.scroll_offset)
            })
        });
    }

    // Next/prev file navigation
    {
        let mut app = App::new_for_bench(diff.clone());
        app.view.viewport_height = 50;
        app.view.scroll_offset = 0;

        group.bench_function("next_file", |b| {
            b.iter(|| {
                app.next_file();
                black_box(app.view.scroll_offset)
            })
        });
    }

    group.finish();
}

/// Benchmark view mode cycling (involves anchor computation)
fn bench_view_mode(c: &mut Criterion) {
    let mut group = c.benchmark_group("view_mode");
    group.measurement_time(Duration::from_secs(2));

    let diff = create_test_diff(30, 300, false);

    let mut app = App::new_for_bench(diff);
    app.view.viewport_height = 50;
    app.view.scroll_offset = 150;

    group.bench_function("cycle_view_mode", |b| {
        b.iter(|| {
            app.cycle_view_mode();
            black_box((app.view.view_mode, app.view.scroll_offset))
        })
    });

    group.finish();
}

/// Benchmark context mode line building
fn bench_context_mode(c: &mut Criterion) {
    let mut group = c.benchmark_group("context_mode");
    group.measurement_time(Duration::from_secs(3));

    for (files, lines_per_file, label) in [(10, 100, "1k_lines"), (30, 300, "10k_lines")] {
        let diff = create_test_diff(files, lines_per_file, false);
        let app = App::new_for_bench(diff);

        group.bench_with_input(BenchmarkId::new("build_context_lines", label), &(), |b, _| {
            b.iter(|| black_box(app.build_context_lines_with_mapping()))
        });
    }

    group.finish();
}

/// Minimal Vcs stub for benchmarks (vcs is unused for Input/Tick messages).
struct BenchVcs;

impl branchdiff::vcs::Vcs for BenchVcs {
    fn repo_path(&self) -> &std::path::Path {
        std::path::Path::new("/bench")
    }
    fn comparison_context(&self) -> anyhow::Result<branchdiff::vcs::ComparisonContext> {
        unimplemented!()
    }
    fn refresh(
        &self,
        _: &std::sync::Arc<std::sync::atomic::AtomicBool>,
    ) -> anyhow::Result<branchdiff::vcs::RefreshResult> {
        unimplemented!()
    }
    fn single_file_diff(&self, _: &str) -> Option<branchdiff::diff::FileDiff> {
        unimplemented!()
    }
    fn base_identifier(&self) -> anyhow::Result<String> {
        unimplemented!()
    }
    fn base_file_bytes(&self, _: &str) -> anyhow::Result<Option<Vec<u8>>> {
        unimplemented!()
    }
    fn working_file_bytes(&self, _: &str) -> anyhow::Result<Option<Vec<u8>>> {
        unimplemented!()
    }
    fn fetch(&self) -> anyhow::Result<()> {
        unimplemented!()
    }
    fn has_conflicts(&self) -> anyhow::Result<bool> {
        unimplemented!()
    }
    fn is_locked(&self) -> bool {
        false
    }
    fn watch_paths(&self) -> branchdiff::vcs::VcsWatchPaths {
        unimplemented!()
    }
    fn classify_event(&self, _: &std::path::Path) -> branchdiff::vcs::VcsEventType {
        unimplemented!()
    }
    fn backend(&self) -> branchdiff::vcs::VcsBackend {
        branchdiff::vcs::VcsBackend::Git
    }
    fn current_revision_id(&self) -> anyhow::Result<String> {
        unimplemented!()
    }
}

/// Benchmark message update handling
fn bench_update(c: &mut Criterion) {
    use branchdiff::file_events::VcsLockState;
    use branchdiff::input::AppAction;
    use branchdiff::message::Message;
    use branchdiff::update::{RefreshState, Timers, UpdateConfig, update};

    let mut group = c.benchmark_group("update");
    group.measurement_time(Duration::from_secs(2));

    let diff = create_test_diff(20, 200, false);
    let bench_vcs = BenchVcs;
    let config = UpdateConfig::default();

    // Input message handling
    {
        let mut app = App::new_for_bench(diff.clone());
        app.view.viewport_height = 50;
        let mut refresh_state = RefreshState::Idle;
        let mut vcs_lock = VcsLockState::default();
        let mut timers = Timers::default();

        group.bench_function("handle_scroll_input", |b| {
            b.iter(|| {
                let result = update(
                    Message::Input(AppAction::ScrollDown(5)),
                    &mut app,
                    &mut refresh_state,
                    &mut vcs_lock,
                    &mut timers,
                    &config,
                    &bench_vcs,
                );
                app.scroll_up(5); // Reset
                black_box(result)
            })
        });
    }

    // Tick message (timer checks)
    {
        let mut app = App::new_for_bench(diff.clone());
        let mut refresh_state = RefreshState::Idle;
        let mut vcs_lock = VcsLockState::default();
        let mut timers = Timers::default();

        group.bench_function("handle_tick", |b| {
            b.iter(|| {
                let result = update(
                    Message::Tick,
                    &mut app,
                    &mut refresh_state,
                    &mut vcs_lock,
                    &mut timers,
                    &config,
                    &bench_vcs,
                );
                black_box(result)
            })
        });
    }

    group.finish();
}

/// Whether the `jj` binary is available (the refresh bench needs a real repo).
fn jj_available() -> bool {
    std::process::Command::new("jj").arg("--version").output().is_ok()
}

/// Build a synthetic repo with `total` committed files, then dirty `changed` of
/// them on disk (un-snapshotted). `external` holds a bare git store *outside* the
/// worktree — passing `Some` yields a repo with no workdir git index (the
/// disk-walk fallback target); `None` yields the common colocated layout. Keep
/// both returned temp dirs alive for the bench's lifetime.
fn make_bench_repo(
    total: usize,
    changed: usize,
    external: bool,
) -> (tempfile::TempDir, Option<tempfile::TempDir>, Box<dyn branchdiff::vcs::Vcs>) {
    use std::process::Command;
    let tmp = tempfile::tempdir().expect("tempdir");
    let repo = tmp.path();

    let ext = if external {
        let e = tempfile::tempdir().expect("ext tempdir");
        Command::new("git")
            .args(["init", "--bare"])
            .current_dir(e.path())
            .output()
            .expect("git init --bare");
        let arg = format!("--git-repo={}", e.path().display());
        Command::new("jj")
            .args(["git", "init", &arg])
            .current_dir(repo)
            .output()
            .expect("jj git init --git-repo");
        Some(e)
    } else {
        Command::new("jj")
            .args(["git", "init", "--colocate"])
            .current_dir(repo)
            .output()
            .expect("jj git init");
        None
    };

    for f in 0..total {
        std::fs::write(repo.join(format!("file_{f}.txt")), "one\ntwo\nthree\nfour\nfive\n")
            .unwrap();
    }
    Command::new("jj")
        .args(["commit", "-m", "init"])
        .current_dir(repo)
        .output()
        .expect("jj commit");
    for f in 0..changed.min(total) {
        std::fs::write(repo.join(format!("file_{f}.txt")), "one\nCHANGED\nthree\nfour\nfive\n")
            .unwrap();
    }
    let vcs = branchdiff::vcs::detect(repo).expect("detect backend");
    (tmp, ext, vcs)
}

/// Benchmark the real `refresh()` path — the code the de-snapshot work changes.
/// Requires `jj`; skipped otherwise. Each iteration re-runs discovery + content
/// reads + diff over the changed set (the first snapshot is a one-time no-op
/// after, since the files don't change between iterations).
fn bench_refresh(c: &mut Criterion) {
    if !jj_available() {
        return;
    }
    let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let mut group = c.benchmark_group("refresh");
    group.sample_size(20);
    group.measurement_time(Duration::from_secs(10));

    for (total, changed) in [(50usize, 10usize), (500, 25)] {
        let (_tmp, _ext, vcs) = make_bench_repo(total, changed, false);
        group.bench_function(BenchmarkId::new("colocated", format!("{total}f_{changed}c")), |b| {
            b.iter(|| black_box(vcs.refresh(&cancel).expect("refresh")));
        });
    }

    let (tmp_500, _ext_500, vcs_500) = make_bench_repo(500, 25, false);
    group.bench_function(BenchmarkId::new("fingerprint", "500f_25c"), |b| {
        b.iter(|| {
            black_box(
                branchdiff::listing::render(
                    vcs_500.as_ref(),
                    branchdiff::cli::OutputMode::Fingerprint,
                    false,
                )
                .expect("fingerprint"),
            )
        });
    });

    let refreshed_500 = vcs_500.refresh(&cancel).expect("refresh 500");
    group.bench_function(BenchmarkId::new("files_head", "500f_25c"), |b| {
        b.iter(|| {
            let list = branchdiff::file_list::FileList {
                base: refreshed_500.base_identifier.clone(),
                head: vcs_500.current_revision_id().expect("head"),
                files: branchdiff::file_list::entries(&refreshed_500.files),
            };
            black_box(branchdiff::file_list::render_text(&list))
        });
    });
    group.bench_function(BenchmarkId::new("files_json", "500f_25c"), |b| {
        b.iter(|| {
            let list = branchdiff::file_list::FileList {
                base: refreshed_500.base_identifier.clone(),
                head: vcs_500.current_revision_id().expect("head"),
                files: branchdiff::file_list::entries(&refreshed_500.files),
            };
            black_box(branchdiff::file_list::render_json(&list))
        });
    });
    group.bench_function(BenchmarkId::new("detect_base", "500f_25c"), |b| {
        b.iter(|| {
            black_box(
                branchdiff::vcs::detect_with_base(tmp_500.path(), Some("@-"))
                    .expect("detect_with_base"),
            )
        });
    });

    // `--head @-` renders the commit that adds all 500 files; `--highlight @-` marks it
    // over the usual 25-file working copy. Each runs detection and one refresh, as a command does.
    let head_options =
        branchdiff::vcs::VcsOptions { head: Some("@-"), ..branchdiff::vcs::VcsOptions::default() };
    group.bench_function(BenchmarkId::new("head", "500f_25c"), |b| {
        b.iter(|| {
            let vcs = branchdiff::vcs::detect_with_options(tmp_500.path(), head_options)
                .expect("detect --head");
            black_box(vcs.refresh(&cancel).expect("refresh --head"))
        });
    });
    let highlight_options = branchdiff::vcs::VcsOptions {
        highlight: Some("@-"),
        ..branchdiff::vcs::VcsOptions::default()
    };
    group.bench_function(BenchmarkId::new("highlight", "500f_25c"), |b| {
        b.iter(|| {
            let vcs = branchdiff::vcs::detect_with_options(tmp_500.path(), highlight_options)
                .expect("detect --highlight");
            black_box(vcs.refresh(&cancel).expect("refresh --highlight"))
        });
    });

    let comments_dir = tempfile::tempdir().expect("comments tempdir");
    let comments_path = comments_dir.path().join("comments.jsonl");
    let mut jsonl = String::new();
    for f in 0..25 {
        jsonl.push_str(&format!(
            "{{\"path\":\"file_{f}.txt\",\"line\":2,\"body\":\"review note {f}\"}}\n"
        ));
    }
    std::fs::write(&comments_path, &jsonl).expect("write comments");
    let comparison_500 = vcs_500.comparison_context().expect("comparison");
    let mut app_500 = App::new(tmp_500.path().to_path_buf(), comparison_500, refreshed_500);
    group.bench_function(BenchmarkId::new("comments_load", "500f_25c"), |b| {
        b.iter(|| {
            app_500.load_comments_from(Some(&comments_path)).expect("load comments");
            black_box(app_500.view.comments.by_line.len())
        });
    });

    // The `!is_colocated()` external-store path (disk-walk fallback target).
    let (_tmp_ext, _ext_store, vcs_ext) = make_bench_repo(50, 10, true);
    group.bench_function(BenchmarkId::new("non_colocated", "50f_10c"), |b| {
        b.iter(|| black_box(vcs_ext.refresh(&cancel).expect("refresh")));
    });

    group.finish();
}

/// Benchmark `--diff` on the 500f_25c colocated jj fixture (`vcs.unified_diff`),
/// matching how `refresh/colocated/500f_25c` benchmarks `vcs.refresh`.
fn bench_diff(c: &mut Criterion) {
    if !jj_available() {
        return;
    }
    let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (_tmp_500, _ext_500, vcs_500) = make_bench_repo(500, 25, false);
    let mut group = c.benchmark_group("diff");
    group.sample_size(20);
    group.measurement_time(Duration::from_secs(10));
    group.bench_function(BenchmarkId::new("colocated", "500f_25c"), |b| {
        b.iter(|| black_box(vcs_500.unified_diff(&cancel).expect("unified_diff")));
    });
    group.finish();
}

/// The patch text a `jj diff` of the command fixture produces: 500 files with
/// 25 of them changed, one line changed in each 5-line file.
fn patch_fixture_text() -> String {
    let mut text = String::new();
    for changed in 0..25 {
        text.push_str(&format!(
            "diff --git a/file_{changed}.txt b/file_{changed}.txt\n\
             index 1234567..89abcde 100644\n\
             --- a/file_{changed}.txt\n\
             +++ b/file_{changed}.txt\n\
             @@ -1,5 +1,5 @@\n\
             \x20one\n\
             -two\n\
             +CHANGED\n\
             \x20three\n\
             \x20four\n\
             \x20five\n"
        ));
    }
    text
}

/// Benchmark the `--patch` one-shot: load the fixture's diff from a patch file
/// (read, parse, App setup) and print it, exactly as `--patch change.diff
/// --print` does. `--patch` opens no repository and spawns no VCS subprocess,
/// so this bench is the whole command.
fn bench_patch(c: &mut Criterion) {
    let mut group = c.benchmark_group("patch");
    group.measurement_time(Duration::from_secs(3));
    let dir = tempfile::tempdir().expect("patch tempdir");
    let patch_path = dir.path().join("change.diff");
    std::fs::write(&patch_path, patch_fixture_text()).expect("write fixture patch");
    let source = patch_path.to_str().expect("patch path is utf-8").to_string();
    group.bench_function(BenchmarkId::new("parse_print", "500f_25c"), |b| {
        b.iter(|| {
            let mut app =
                branchdiff::patch_run::load(black_box(&source), None).expect("load patch");
            app.view.view_mode =
                branchdiff::startup::view_mode_for(branchdiff::cli::OutputMode::Print);
            let data = branchdiff::output::prepare(&mut app);
            let mut out = Vec::new();
            branchdiff::print::write_diff(&mut out, &data).expect("print");
            black_box(out.len())
        })
    });
    group.finish();
}

/// Benchmark `--html` page generation (highlighting and markup) for the change
/// sizes the page is usually opened for. The page is prepared outside the loop.
fn bench_html(c: &mut Criterion) {
    let mut group = c.benchmark_group("html");
    group.measurement_time(Duration::from_secs(3));
    for (changed, files, label) in html_fixture::SIZES {
        let data = html_fixture::output_data(changed, files);
        let images = branchdiff::image_diff::ImageCache::new();
        group.bench_with_input(BenchmarkId::new("render", label), &(), |b, _| {
            b.iter(|| {
                let mut page = Vec::new();
                branchdiff::html::render_html(&mut page, &data, &images, Refresh::Live).unwrap();
                black_box(page.len())
            })
        });
    }
    group.finish();
}

criterion_group!(
    benches, bench_frame_context, bench_inline_spans, bench_navigation, bench_view_mode,
    bench_context_mode, bench_update, bench_refresh, bench_diff, bench_patch, bench_html,
);
criterion_main!(benches);
