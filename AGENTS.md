## Pre-Commit Checklist

Before every commit, verify:
1. [ ] `cargo clippy --all-targets -- -D warnings` passes
2. [ ] `cargo test` passes
3. [ ] Version bumped in `Cargo.toml` (patch for fixes, minor for features)
4. [ ] `cargo install --path .` run after version bump (also refreshes `Cargo.lock`, which CI checks with `--locked`)
5. [ ] Changelog regenerated — see [Releasing](#releasing-jj--ci) for the exact jj-aware command
6. [ ] No file under `src/` over 400 production lines (`tests/file_length.rs`; inline test modules and test-only module files are not counted). Files already over when the gate went in (2026-09-14) are pinned at that size and may only shrink. New code goes in a new module, never into a pinned file.
7. [ ] `AGENTS.md` and `CLAUDE.md` stay under 24 KB, and each `docs/agents/*.md` under 8 KB and named here (`tests/instructions_size.rs`). Detail with a trigger goes to a topic file.

After building or making changes, always run `cargo install --path .` to install the binary.

Run `cargo clippy --all-targets -- -D warnings` before committing. CI's clippy skips test/bench code without `--all-targets`, so a plain `cargo clippy` can pass locally while CI fails — always pass `--all-targets`. Clippy warnings should never be allowed to go unaddressed. Using `#[allow(...)]` to suppress warnings is not acceptable - actually fix the underlying issue.

## Antipatterns (Not Caught by Lints)

These patterns require manual vigilance during code review:

**Stringly-typed error handling:**
- Don't use `.contains()` on error messages for control flow
- Error messages are localized and change between versions
- Use error types, exit codes, or structured data instead

**Panic in error handlers:**
- Don't use `panic!()` inside `unwrap_or_else` closures
- For programmer errors (should never happen), use `.expect("reason")`
- For runtime errors, return `Result` or provide a fallback

**Unnecessary cloning:**
- Watch for `.clone().or(.clone())` - use `match` to consume Options directly
- If a function takes `&T` but clones internally, consider taking `T` by value
- Cloning for thread spawning (`Arc::clone`, `PathBuf::clone`) is correct

**Code duplication:**
- If the same logic appears 3+ times, extract a helper function
- Common patterns: emit/flush loops, validation checks, state updates
- Lints can't detect semantic duplication - only humans can

**Local fixes that ignore root cause:**
- Adding `.clone()` to satisfy the borrow checker instead of restructuring
- Wrapping errors in strings instead of adding enum variants
- Suppressing warnings instead of fixing the underlying issue

Run `cargo llvm-cov` to check test coverage after adding or modifying functionality.

Run `cargo audit` after adding or updating dependencies to check for security vulnerabilities.

## Testing Requirements

**Every code change requires tests.** This is non-negotiable.

- New functions/methods: Add unit tests covering the happy path and at least one edge case
- Bug fixes: Write a failing test that reproduces the bug first, then fix it
- UI changes: Test the formatting/layout logic with unit tests
- Refactors: Ensure existing tests still pass; add tests if coverage gaps are found

If a change seems hard to test, that's a signal the code needs refactoring. Extract pure functions, separate logic from rendering, or introduce seams for dependency injection. Never skip tests because "it's too tangled" - untangle it first.

Run `cargo test` before every commit. A change without corresponding tests is incomplete.

### Unit Tests vs Integration Tests

**Unit tests** (in `src/`) test logic in isolation. They should cover the vast majority of code.

**Integration tests** (in `tests/integration/`) spawn the real binary in a PTY. Use them *only* for:
- Runtime interactions with external systems (git commands, file watching)
- Behavior that depends on terminal state (PTY dimensions, escape sequences)
- End-to-end flows that cross multiple system boundaries

If you need an integration test to verify rendering or UI logic, that's a design smell. The renderer should accept data (e.g., a `DiffResult`) and produce output - it shouldn't query git directly. Refactor to make the logic unit-testable.

**Examples:**
- Testing that view mode cycles correctly when pressing 'c' → integration test (requires real terminal input)
- Testing that `ViewMode::Context` filters lines correctly → unit test (pure logic on data)
- Testing that file watcher detects git changes → integration test (real filesystem/git)
- Testing that status bar formats "+3 -2" correctly → unit test (string formatting)

When adding user-facing features (keybindings, commands, UI elements):
- Update README.md with feature description and keybindings
- Update the help menu in `src/ui/modals/help.rs`
- Test the feature manually before committing

**Testing keybindings/external launches against ambient environment.** The
integration harness spawns `branchdiff` from `PATH`, so it runs the *installed*
binary — run `cargo install --path .` before integration tests or you'll test
stale code. Run integration tests with `--test-threads=1` (PTY tests are not
parallel-safe). And when a test sets `$EDITOR`, it MUST also set `$VISUAL=""`:
editor resolution prefers `$VISUAL`, then `$EDITOR`, then the VCS-configured
editor (`git core.editor` / `jj ui.editor`), so a developer's ambient `$VISUAL`
or git config silently shadows the test's mock. Such tests pass on CI (clean
env) but fail locally — neutralize the whole precedence chain in the test env.

Constants and magic numbers:
- If a literal value is used more than once, extract it to a named constant
- Place shared constants in a central location (e.g., `src/image_diff.rs` for image-related constants)
- Clippy does not catch duplicate magic numbers - this requires manual vigilance

## Mutation Testing

Config lives in `.cargo/mutants.toml`; a bare `cargo mutants` picks it up.

**Two traps specific to this crate, both of which produced vacuous tests:**

- **`DEFAULT_FG` is the same RGB the syntax theme gives unstyled text**
  (`Rgb(200, 200, 200)` in both `ui::colors` and `syntax::theme`). So asserting
  `fg_color == DEFAULT_FG` does **not** prove a line skipped highlighting — a
  parsed-but-unstyled line is identical. Prove it with
  `HighlightCache::parse_count()` instead, which counts what actually reached
  the parser.
- **Upper-bound assertions on `parse_count()` cannot catch under-counting.**
  `assert!(count <= n)` passes just as happily when a counter stops incrementing.
  Every guarantee that matters here is "no *more* than one parse per exposed
  line", so pair those with at least one exact assertion over a case that really
  replays context.

**The test command is `--lib --bins`**, the set CI's test step runs.
`src/main.rs` and `src/print.rs` belong to the binary and carry
their own test modules, so `--lib` alone (the config until 2026-09-27) reported
every mutant in them as missed. The PTY integration target stays out: it runs
the installed binary, so it tests whatever `cargo install` last put on `PATH`.

**Per release, not per push.** No CI job runs mutation testing: the
`mutants.yml` workflow and its rotating slice are retired, and old code is not
swept. Before each push to `main`, run `--in-diff` over the release's changed
code (command below); a MISSED mutant blocks the release until a test kills it
or `tests/mutants_triage.toml` records why it is equivalent. The verdict comes
from `scripts/mutants-run.sh`, which reads `mutants.out/missed.txt` rather than
the exit status. Mutants need `jj` on `PATH` and a jj identity (`JJ_USER`,
`JJ_EMAIL`, as `ci.yml` sets): 73 tests in `src/vcs/jj.rs` return early without
jj, and with no identity (an empty `JJ_CONFIG` and `HOME`) ten of them fail, the
baseline fails, and cargo-mutants exits 4 having tested nothing.

Run the per-change check locally with the prefix override, or it silently
selects nothing:

```sh
git -c diff.mnemonicPrefix=false -c diff.noprefix=false diff main -- src/ > /tmp/b.diff
cargo mutants --no-shuffle -j1 --in-diff /tmp/b.diff
```

Past measurements (run times, why `-j2` manufactures timeouts, why a clean run of `src/syntax/cache.rs` exits 3) and every slice's missed mutants with how each was resolved: `docs/agents/mutation-findings.md`. Read it before triaging a MISSED mutant or excluding a function.

## Fuzzing

cargo-fuzz targets live in `fuzz/`; `fuzz-replay.yml` replays each corpus as a gate and `tests/fuzz_targets_wired.rs` checks both workflows list every target. The targets, their input vocabularies, the bugs found and what is deliberately not fuzzed: `docs/agents/fuzzing.md`. Read it before adding or changing a fuzz target or a parser it reaches through `src/fuzz_api.rs`.

## Committing

Before committing, bump the version in `Cargo.toml` according to semver rules below. Every commit that changes behavior or fixes bugs requires a version bump. Run `cargo install --path .` after bumping to update `Cargo.lock`.

## Dependencies

Dependencies move through the owner's `branchdiff-deps` upkeep job, never Dependabot. It also adopts each new release of vcs-runner.

## Releasing (jj + CI)

This repo is colocated under **jj** (Jujutsu); use `jj`, not raw `git`. Releases
are fully automated by `.github/workflows/release.yml` — **do not create tags
manually.**

**What CI does on every push to `main`:** reads the version from `Cargo.toml`;
if a `v<version>` tag does not already exist, it builds the platform binaries,
**creates and pushes the `v<version>` tag itself**, generates release notes with
`git cliff --latest --strip all`, publishes the GitHub release, and dispatches
the Homebrew formula update. Implications:
- The only "release trigger" is a version bump landing on `main`. If you forget
  to bump `Cargo.toml`, the push is a silent no-op (no release).
- Never pre-tag locally — a pre-existing `v<version>` tag makes CI *skip* the
  release entirely (and the Homebrew dispatch with it).
- The committed `CHANGELOG.md` keeps `## [unreleased]` as the heading for the
  new entry. CI's `git cliff --latest` produces the release notes; the heading
  only rolls to `## [x.y.z]` on the *next* changelog regeneration (once the tag
  exists). Don't hand-edit it to a version number.

**Regenerating the changelog under jj (the non-obvious part).** `git cliff`
walks git's `HEAD`, but in a colocated jj repo `HEAD` tracks `@-` (the parent of
the working copy), *not* the working-copy commit `@`. So running `git cliff`
right after `jj describe` will NOT see your new commit — it silently rewrites the
changelog for the *previous* state. The working sequence:

```
jj describe -m "feat: ..."          # describe the working-copy commit @
jj new                              # start an empty child; now HEAD == your commit
git cliff --output CHANGELOG.md     # walks HEAD, so your commit is included
jj squash                           # fold the CHANGELOG edit back into the feat commit
```

**Pushing** (only with explicit user approval): `jj bookmark set main -r <feat-commit>`
then `jj git push --bookmark main`. After pushing, watch the run with
`gh run list --workflow=release.yml` / `gh run watch <id>`.

## Versioning (Semver)

This project uses semantic versioning:

**PATCH bump (0.x.Y → 0.x.Y+1)** for:
- Bug fixes
- Performance improvements (no new features)
- Internal refactoring
- Documentation updates
- Dependency updates (non-breaking)
- Test additions

**MINOR bump (0.X.y → 0.X+1.0)** for:
- New user-facing features (keybindings, commands, view modes)
- New CLI flags or arguments
- New output formats
- Visual enhancements that add capability

**MAJOR bump (X.y.z → X+1.0.0)** for:
- Breaking changes to CLI arguments (removing/renaming flags)
- Breaking changes to output format (for `-p` print mode)
- Removing keybindings or features users depend on

For this TUI app with CLI mode, "breaking change" means:
- Scripts using `-p` print mode would break
- Users' muscle memory for keybindings would be invalidated
- Documented behavior changes incompatibly

**The crate also publishes a library** (`src/lib.rs`, and `release.yml` runs
`cargo publish`). Nothing is known to depend on it — branchdiff is consumed as a
CLI, and crates.io mainly serves `cargo install` — but the API is public
regardless, so **removing or re-signing a `pub` item bumps MINOR**, not patch,
even when nothing user-facing changes. Check with
`git diff main -- src/ | grep -E '^[+-] *pub '` before choosing the bump; a
signature change buried in a refactor is easy to miss, and shipping one as a
patch breaks `cargo build` for anyone who did depend on it.

Commits prefixed with `feat:` should bump minor. Commits prefixed with `fix:` should bump patch. Commits prefixed with `chore:`, `refactor:`, `test:`, `docs:`, `perf:`, `build:` should bump patch (or nothing if purely internal).

## Per-frame work

The only code that runs on animation frames is the settle loop in `src/html_page.rs` (`hold`, at most 12 frames after a live refresh of the `--html` page). `tests/html_live_page/frame_budget.rs` times those callbacks from inside headless Chrome at iPad Pro 13" portrait and 2560x1440 (both 2x), CPU slowed 6x, on a 200-file diff with 8 long files, over two refreshes (same file count; a file inserted before the reader). Budget: 95th percentile 4 ms or less, all callbacks together 10% or less of the 1 s window measured per refresh. With at most 12 callbacks a refresh and a nearest-rank p95 over the two refreshes (24 callbacks), the p95 skips the slowest callback, so the 10% total can bind only through one long callback (over about 108 ms); it is kept as the check on that. The rule's 10 callbacks a second does not fit a loop that ends, so each refresh must run at least 2 settle callbacks or the test fails. Never raise the limits. `tests/html_live_page/frame_guard.rs` fails when a file in `src/` has a `requestAnimationFrame`, `requestVideoFrameCallback`, a canvas (`<canvas`, `createElement('canvas')`, `getContext(`) or a timer whose last argument is not a literal of 100 or more that its `MEASURED_PAGES` list does not name: add the new page to that list and measure it. It skips only the bodies of `#[cfg(test)] mod` blocks. Run it with `cargo test --features browser-tests --test html_live_page`.

## Performance budgets

`tests/perf.toml` is the performance-budget manifest covering every discovered CLI command, TUI keystroke, HTML page and per-frame callback, gated by `cargo test --test perf_rules`. Each stage floor only tightens against the baseline revision. A new stage has its own floor, and `wall_floor_us` is the sum of the stages that run, not a floor that rises on its own. When a change reduces spawns, allocations or bench medians, tighten the matching entries so the guard locks in the win. Alternatives replace a stage and are not added. Full rules and the CI wall-median check: `docs/agents/perf-budgets.md`.
