//! The `--benchmark` stress run: render N frames of the repository diff
//! against a test backend, for profiling.
//!
//! Extracted from `main` so the driver stays thin; the counts in
//! `tests/ratchets.toml` only shrink.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Instant;

use anyhow::Result;
use ratatui::Terminal;

use branchdiff::app::{App, FrameContext};
use branchdiff::ui;
use branchdiff::vcs::Vcs;

/// Run the stress test: `frames` renders with simulated input.
pub fn run(
    detected: Box<dyn Vcs>,
    repo_root: PathBuf,
    frames: usize,
    (cols, rows): (u16, u16),
) -> Result<()> {
    use ratatui::backend::TestBackend;

    eprintln!("Loading diff from {}...", repo_root.display());
    let load_start = Instant::now();
    let cancel_flag = Arc::new(AtomicBool::new(false));
    let (comparison, initial) =
        branchdiff::startup_load::load_comparison_and_refresh(detected.as_ref(), &cancel_flag)?;
    let mut app = App::new(repo_root, comparison, initial);
    let load_time = load_start.elapsed();
    eprintln!(
        "Loaded {} lines across {} files in {:?}",
        app.lines().len(),
        app.files.len(),
        load_time
    );

    if app.lines().is_empty() {
        eprintln!("No changes to benchmark. Try running in a repo with uncommitted changes.");
        return Ok(());
    }

    let mut terminal = Terminal::new(TestBackend::new(cols, rows))?;
    let visible_height = usize::from(rows);

    app.set_viewport_height(visible_height);
    app.view.collapsed_files.clear();

    eprintln!("Running {} frames...", frames);
    let bench_start = Instant::now();

    for frame_num in 0..frames {
        app.bench_step(frame_num);

        let items = if app.needs_inline_spans() {
            let items = app.ensure_inline_spans_for_visible(visible_height);
            app.clear_needs_inline_spans();
            Some(items)
        } else {
            None
        };

        terminal.draw(|f| {
            let frame_ctx = match items {
                Some(items) => FrameContext::with_items(items, &app),
                None => FrameContext::new(&app),
            };
            ui::draw_with_frame(f, &mut app, &frame_ctx)
        })?;
    }

    let bench_time = bench_start.elapsed();
    let avg_frame = bench_time.as_micros() as f64 / frames as f64;

    eprintln!("\nResults:");
    eprintln!("  Total time:     {:?}", bench_time);
    eprintln!("  Frames:         {}", frames);
    eprintln!("  Avg frame:      {:.1} µs", avg_frame);
    eprintln!("  Throughput:     {:.0} fps", 1_000_000.0 / avg_frame);

    Ok(())
}
