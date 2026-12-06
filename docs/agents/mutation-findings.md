# Mutation testing: past findings

Past mutation-testing measurements and the missed mutants each slice found, with how each was resolved. The rules themselves are in `AGENTS.md` under "Mutation Testing".

**Measured on `src/syntax/cache.rs` (2026-08-04),** with the config above, at
`-j1`, nothing else running: 61 mutants in **25 min** — 41 caught, 1 missed,
16 unviable, 3 timeouts → **98%** (41/42, unviable excluded).

Baseline is 32s cold build + 20s test, so this tree is *test*-bound and
restricting the suite is the useful lever. Do not run it at `-j2` alongside
other work: doing so manufactured 8 timeouts that dropped to 3 when re-run
serially (the tell was 148-197s build times against 2-3s). Timing is sensitive
to the timeout setting — the same file took 33 min with `--timeout 300`, purely
because the three timeout mutants each waited longer before being called.

- The one survivor is **equivalent**: `MAX_CONTEXT_REPLAY = CHECKPOINT_EVERY * 2`
  mutated to `+ 2` still exceeds the 16-step guarantee the checkpoint grid
  already provides, so the backstop never binds either way and no test can tell.
  (`/ 2` **is** killable and is pinned by
  `the_longest_possible_context_walk_still_reaches_a_checkpoint`.)
- The 3 timeouts all break `advance_over`'s length guard, which lets over-long
  lines reach the parser — the suite grinds instead of failing, so **a clean run
  exits 3, not 0.** That is a real detection; do not exclude them.

**`src/ui/status_bar.rs`:** 13 caught, 2 missed. Both survivors are the padding
arithmetic in `draw_status_bar`'s *shorter-help* one-line arm, which is
unreachable: `status_bar_height` returns 1 only when the full help fits, and the
one-line layout tests that same condition first. The coupling is pinned
behaviourally by `a_one_line_status_bar_always_shows_the_full_help`, so if the
two thresholds ever diverge that arm goes live and the test fails.


**Slice 0 findings (2026-09-27): 0 caught, 28 missed, 4 unviable** — the slice
was all `src/main.rs` process-edge code, none of it unit-tested. Resolved:

- Tests added: `force_repaint` (a screen wiped behind ratatui's back is redrawn,
  using `TestBackend`), `run_external` (a program that cannot start is an
  error), `launch_or_flash` (that error becomes a flash).
- Logic moved out of `main.rs` into tested library code: the detect-failure
  policy, one-shot mode, the one-shot view mode and HTML image preloading
  (`src/startup.rs`), the waiting screen's layout (`startup::waiting_message_area`),
  the `$VISUAL`/`$EDITOR` lookup policy (`external::vcs_editor_if_unset`), and
  `Cli::auto_fetch`.
- Excluded in `.cargo/mutants.toml`, each with its reason: the terminal Drop
  guards, `main`, `run_waiting_for_vcs`, `open_*_in_editor` and the env-binding
  `vcs_editor_if_unset` wrapper. What remains in them is wiring to the TTY,
  environment, argv or a spawned editor. Later slices reach more of `main.rs`
  (`run_main_app`, `run_app`, the watcher setup); extract before excluding.

**CI slice of 2026-10-03 (run 37100249276): 9 missed** in `run_app`,
`collect_messages` and the watcher setup. Resolved without exclusions except
`poll_input`, the one function left that reads the terminal:

- `collect_messages` moved to `message::collect_messages`, taking the polled
  event as an argument; `LoopAction::ends_loop` replaced the inline quit check.
- `run_app` takes its input source as a closure, so its tests drive the real
  loop over a `TestBackend` with scripted keys (`run_script`).
- The watcher setup takes `VcsWatchPaths` and a root instead of a `Vcs`, and is
  tested with a `RecordingWatcher`. `setup_linux_watches` compiles under test on
  every platform, so its limit logic is tested on this Mac too; the old Linux
  test asserted lower bounds that the `>=` → `<` mutant also satisfied.
- Follow-up (run 37151143634): `run_main_app` is excluded by name (the TTY
  entry point); its `UpdateConfig` literal became `UpdateConfig::for_session`,
  tested field by field. The Linux-only `watch_new_directories`,
  `is_directory_watchable` and `add_watches_for_visible_directories` now
  compile under test and are tested with the `RecordingWatcher`.
  `App::new_for_bench` keeps only the layout read before a first draw
  (viewport and content width, both tested); the seeds a draw replaces were
  removed rather than excluded.
- **`--re` and `exclude_re` do not match `delete field` mutants** in
  cargo-mutants 27.1: `--list --exclude-re 'new_for_bench'` dropped the
  function's own mutant and left all six of its field deletions. Close those
  with a test or by removing the field; an exclusion line will not take.

**CI slices of 2026-10-03 and 10-05 (runs 37153021831, 37267651573): 13 missed**
in `App`'s review toggles and staleness check, `set_image_picker`, the search
re-clamp after a refresh and `load_images_for_markers`. All closed by unit tests
in `app::tests`; `StubVcs::with_working_file_bytes` serves image bytes.

**CI slice of 2026-10-05 (run 37338998799): 2 missed.** `update_single_file`'s
path match, closed by a two-file test. `ensure_inline_spans_for_visible`'s
`idx < lines.len()` was equivalent (every index comes from `0..lines.len()`);
the guard is now `lines.get_mut(idx)`, which has no comparison to mutate.

**CI slice of 2026-10-06 (run 37498481965): 1 missed.** `search_next`'s
wrap-around stop (`== start`); a test with a collapsed middle file now checks
that Enter and Shift+Enter step over hidden matches.

**CI slice of 2026-10-06 (run 37501141678): 7 missed** in `scroll_to_current_match`'s
viewport test and quarter-down target, and `current_file`. Tested by scrolling
to a match below and above the viewport, and reading `current_file` at two
offsets; a local run also caught the `< top_abs` mutant the slice had not reached.

**CI slice 36 of 2026-10-18 (run 39110790297): 6 missed** in `src/fuzz_api.rs`,
which is compiled only under `--cfg fuzzing` (`cargo fuzz`) and never built by
`cargo test`. Excluded via `exclude_globs` in `.cargo/mutants.toml`, and added
unit test assertions for the bare-uppercase `G`, `Y`, and `D` key arms in
`src/input.rs` exposed in the shifted slices.

