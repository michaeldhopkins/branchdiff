## [unreleased]

### Bug Fixes

- *(terminal)* Restore skipping terminal capability queries inside tmux
- *(jj)* Decide historical content by git tree mode and unify single-file refresh

### Performance

- *(jj)* Batch historical file reads via git cat-file and query terminal in tmux

### Testing

- *(perf)* Drop the note about a bench replaced last release
- Add failing tests for jj git cat-file batching and tmux terminal query
- *(jj)* Add failing symlink and single-file refresh parity tests
- *(vcs)* Cover surviving mutants and simplify equivalent branches in batch reads
- *(jj)* Verify disk-walk persists updated checkpoint and verdict across warm passes

### Miscellaneous

- Scan every push and pull request for secrets with gitleaks
- *(release)* 0.81.1

## [0.81.0] - 2026-12-23

### Features

- *(diff)* --diff output applies with git apply and includes untracked files
## [0.80.0] - 2026-12-21

### Features

- --patch - renders a unified diff from stdin (P8803)

### Bug Fixes

- *(perf)* Keep the CI pin policy out of the manifest
- *(deps)* Serde_json for RUSTSEC-2026-0650
- *(patch)* Refuse hunk headers whose numbers overflow or outrun the patch, and check line numbers in the round-trip property (P8803 review)

### Other

- Tests for the missed mutants, triage for unobservable ones, changelog blank line in cliff (P8803)
- Pin the 16 MiB patch cap at its edge; the read buffer size mutant is equivalent (P8803)
- Run the suite with nextest

### Refactor

- *(perf)* Adopt the shared performance-budget template

### Documentation

- *(perf)* Describe PERF_WALL_PINS=ci, the ci pin cap and allowlist
- *(perf)* Say the CI pins are lowest-of-N on a noisy runner
- *(perf)* Point the perf docs at the shared guard

### Performance

- *(diff)* Compute visible ranges with exact pre-allocation and inline DiffLine clone
- Budget and bench for the --patch command (P8803)

### Styling

- *(app)* Rustfmt the from_abs_row clamp test

### Testing

- *(perf)* Judge CI wall medians on CI-recorded pins where a bench has one
- *(ui)* Pin draw_with_frame's warning banner and search-bar viewport rows
- *(perf)* Cap every ci_median_ns and allow it on four named benches only
- *(print)* Pin every named color code, the status line total and the gutter-dependent rows
- *(app)* Pin from_abs_row at and past the total row count
- *(frame)* Pin elided_count for every variant and count
- *(frame)* Pin line, original_index, iter_items and visible_range edges
- *(frame)* Drop the from_abs_row clamp test that repeats e5490976's
- *(app)* Pin next_file_with_frame, prev_file and current_file_path edges
- *(app)* Pin prev_file_with_frame and go_to_bottom_with_frame edges
- *(app)* Pin scroll_down_with_frame and scroll_up_with_frame
- *(perf)* Tighten alloc pins and restore 10k_lines CI pin to pre-04a89bc9 level
- *(perf)* Resolve jj and git through mise when the first PATH hit is a shim
- *(wrapping)* Count scanned characters instead of timing the deep-skip wrap
- *(mutants)* Declare local-mutants audit and reviewed-safe host calls (D6176)
- *(mutants)* Drop audit markers and reviewed-safe lines

### Miscellaneous

- *(toolchain)* Move the Rust pin to 1.100.0
- *(cargo)* Drop homepage, which repeats repository
- *(ratchets)* Restamp tests/lint_suppressions.rs from the canonical template
- *(perf)* Measure the wall medians again once before failing
- *(perf)* Judge context_mode/build_context_lines/10k_lines on a CI pin
- *(perf)* Drop the wall-median retry; it has not fired since the CI pin landed
- *(mutants)* Remove the retired mutants workflow; mutation testing runs before the release push
- Install the pinned 1.100.1 toolchain
- Release 0.80.0 (--patch)
## [0.79.0] - 2026-11-12

### Features

- Add --head <REV> to diff a revision without checking it out
- Add --highlight <REVSET> to mark lines and hunks from a commit range

### Bug Fixes

- *(git)* Keep a file in the TUI when its highlight lookup fails
- *(jj)* Retry highlight jj calls and never cache a plan built from a failed one
- *(file-list)* Report touched files as highlighted in --files --json
- *(highlight)* Fall back to no marks instead of asserting in release builds
- *(git)* Propagate git failures from highlight range resolution and clamping
- *(jj)* Keep --stat width-independent and make pin_headless_size_env pure
- *(startup)* Keep a loaded refresh when only the comparison labels fail
- *(perf)* Review 3 findings
- *(perf)* Reject an empty baseline manifest
- *(perf)* Reject an empty baseline benches file
- *(perf)* Tighten criss-cross ceilings per field
- *(perf)* Do not treat a detached git HEAD as main
- *(perf)* Merge criss-crossed bench baselines by the minimum of each pin

### Refactor

- *(perf)* Split three over-long functions to satisfy too_many_lines
- *(main)* Move the headless size pin into startup and restore main's comments

### Documentation

- Document --head and --highlight and bump version to 0.79.0

### Performance

- *(startup)* Pin headless dimensions and detach controlling tty in process counts
- *(startup)* Reuse comparison_and_refresh in benchmark and TUI startup
- *(diff)* Diff ASCII inline spans as bytes

### Testing

- *(syntax)* Prove reset_highlight_state clears open state
- *(perf)* Budget every user-facing operation
- *(perf)* Enforce strict class caps and cover comments and real TUI actions
- *(perf)* Require architecture proposals and measure command floors
- *(perf)* Qualify test names by path and harden baseline and dir checks
- *(perf)* Share frame_guard scanner so #[cfg(test)] items and short timers are scanned
- *(perf)* Isolate stub PATH to absolute binaries and count spawns on keystrokes
- *(perf)* Run perf_rules in CI with pinned jj and document manifest in AGENTS.md
- *(perf)* Tie floors to benches, mark owed placeholders, and count all spawns
- *(perf)* Pass PERF_BASELINE_REV in CI and gate ci_alloc_job
- *(perf)* Resolve non-main and unreachable baselines via origin/main merge-base
- *(perf)* Require explicit floor mode and ratchet bench medians and owed set
- *(perf)* Deduplicate ns median ratchet, require floor reasons, and test all ratchet branches
- *(perf)* Compute baseline merge-base in Rust only and pick single jj revision
- *(perf)* Accept removed benches in alloc parser and ratchet allocation pins
- *(perf)* Bind key:go-to-top to navigation/go_to_bottom and sync AGENTS.md
- *(perf)* Pick the strictest jj baseline head and cover the non-main and PR baseline paths
- *(perf)* Require declared alternatives for a max floor and kill the guard survivors
- *(perf)* Bench navigation/go_to_top on its own and bind key:go-to-top to it
- *(perf)* Budget --head and --highlight with measured benches
- *(perf)* Enforce one-line id and class fields and assert keystroke state effects
- *(perf)* Share one baselines reader and sum sequential stages
- *(perf)* Ratchet each stage floor on its own
- *(perf)* Bootstrap a parent that predates the manifest
- *(highlight)* Kill missed mutants in highlight.rs
- *(ui)* Render the search bar and a mid-span overlay
- *(jj-parse)* Kill missed coalesce and rename mutants
- *(jj-highlight)* Kill missed highlight and root-commit mutants
- *(jj-refresh)* Kill missed file-link and --head @ mutants
- *(jj-fingerprint)* Kill missed digest and stack-tip mutants
- *(jj-vcs)* Kill missed base-rev and revision-id mutants
- *(git)* Catch spawn errors and --head binaries
- *(git)* Cover highlight windows and empty ranges
- *(git)* Pin revision ids and equal local/origin labels
- *(output)* Keep a highlight prepare would drop
- *(print)* Keep a zero gutter when highlight has no line numbers
- *(jj)* Match jj stderr with the Error prefix removed
- *(jj)* Report the fork commit and the tip of a diverged stack
- *(vcs)* Honour the base revset passed to detect_with_base
- *(diff)* Pin ASCII byte-path spans and the mixed-line alignment
- *(jj)* Reject a rename whose brace closes first
- Merge the mutant-kill tests for --head and --highlight

### Miscellaneous

- *(lints)* Lower clippy complexity and length thresholds toward defaults
- *(perf)* Block on measured wall medians relative to the runner's speed
- *(release)* 0.79.0
## [0.78.1] - 2026-10-24

### Bug Fixes

- *(diff)* Place a cancelled committed line after the line it follows
- *(diff)* Order simple-path cancelled lines by provenance position
- *(diff)* Place top-of-file cancelled lines right after the header
- *(comments)* Label an outdated comment with its original line numbers

### Documentation

- Say when both number columns show; label moved comments with their original line

### Testing

- *(patch)* Pin hunk line kinds and counts
- *(diff)* Pin where a cancelled committed line lands before a later staged one

### Miscellaneous

- *(release)* 0.78.1
## [0.78.0] - 2026-10-24

### Features

- *(diff)* Retain old line numbers on deleted and base-derived lines
- *(comments)* Add multi-format review comment parser, loader, and anchoring
- *(comments)* Render inline review comments in TUI, --print, --diff, and --html
- *(ui)* Show old and new line numbers in two columns
- *(comments)* Label comment locations with the side in words
- *(comments)* Show suggested changes as a small diff

### Bug Fixes

- *(comments)* Show GitHub comments with a null line outside the diff
- *(fuzz)* Let the comments harness accept the suggestion colours, and replay its seeds in cargo test
- *(comments)* Show a suggestion off the diff's lines as written, and keep control characters out of HTML comments
- *(comments)* Show an off-diff suggestion field in place of the body's fence, in a fence longer than its backticks

### Refactor

- *(benchmark)* Move the benchmark's frame cycle into App::bench_step and test it
- *(print)* Write --print output through write_diff so a test can read it
- *(output)* Drop the pre-anchoring a context view never needed, and test where comments land

### Documentation

- Document review comments and bump version to 0.78.0

### Testing

- *(fuzz)* Add comments fuzz target and corpus seeds
- *(comments)* Cover watch_path, to_json_line, empty authors and default-path detection
- *(html)* Cover the placeholder row of an image not yet loaded
- *(comments)* Check the JSON parser against serde_json and pin its escapes, numbers and depth limit
- *(comments)* Kill surviving mutants in render, revdiff, extract, suggestion, label
- *(comments)* Pin anchoring, path matching and comment reload decisions
- *(diff)* Pin view-mode visibility, deletion numbering and gutter cells
## [0.77.5] - 2026-10-20

### Bug Fixes

- *(html)* Keep each changed-word highlight in its own span so box seams stay
- *(html)* Keep the reader's place across a live refresh, and bind the theme toggle when localStorage throws
- *(tui)* Query a Windows console with no TERM, drop the unreachable failure memory, keep the public API additive, pool seam for the alloc bench
- *(html)* Anchor a live refresh by file path, leave a reader at the top alone, and keep the sideways scroll
- *(html)* Stop a stale or interrupted settle chain, and budget the settle loop's frames
- *(html)* End the settle only on keys that scroll, and on a pointer press
- *(html)* A scroll key ends the live-page settle whatever modifiers are held

### Performance

- *(html)* Apply the stored theme from the page head before first paint
- *(html)* Let off-screen open file sections skip layout with content-visibility, and build the stylesheet once
- *(html)* Join neighbouring highlighted spans of the same style into one
- *(tui)* Do not query a dumb terminal for its image protocol
- *(html)* Build each page script once, and pin the html alloc blocks at the idle measurement

### Testing

- *(html)* Pin the highlight span style choice
- *(tui)* Run the dumb-terminal PTY tests with a cleared environment, and cover an unset TERM
- *(html)* Drive the live page in headless Chrome in real time, behind a browser-tests feature
- *(browser)* Fail clearly when the Chrome override names no file
- *(html)* Scan the whole file and parse timer calls in the per-frame guard
- *(html)* Join Rust line continuations before reading a timer call and its delay

### Miscellaneous

- Lint the browser-test code too, with clippy on all features
- *(release)* 0.77.5
## [0.77.4] - 2026-10-20

### Bug Fixes

- *(tests)* Keep canonical ratchet templates invariant across rustfmt configs
- *(ci)* Bound the alloc job and pin its toolchain
- *(docs)* Make the rustdoc build pass with warnings denied
- *(jj)* Resolve the bookmark boundary after the tips are known
- *(ci)* Add the target to the pinned toolchain before the release build

### Other

- *(html)* Pin the HTML page's render time and allocations
- *(html)* Render the allocation bench on a one-thread pool
- *(html)* Pin allocated bytes per CPU architecture

### Refactor

- *(image_diff)* Drop fit_dimensions' redundant zero-box guard and test each zero side
- *(tests)* Adopt canonical quality-ratchet templates and ratchets.toml
- *(app)* Split modules back under the file-length pins
- *(html)* Move the HTML renderer into the library

### Performance

- *(html)* Write rows without intermediate strings
- *(html)* Highlight the page's files in parallel
- *(jj)* Run a refresh's independent jj calls side by side
- *(html)* Load the comparison labels while the refresh runs
- *(git)* Overlap the independent git calls of a refresh
- *(jj)* Share label lookups and overlap the anchor lookups
- *(html)* Write the page to stdout through a buffer
- *(html)* The live page skips work when the page has not changed
- *(jj)* Build the one-shot comparison from the refresh's own labels
- *(jj)* Read a file's base and parent on a scoped thread

### Styling

- Apply rustfmt to the existing tree

### Testing

- *(image_diff)* Kill the cache and downscale mutants a changed-code run missed
- *(image_diff)* Cover svg rasterizing and exclude the downscale mutants that cannot differ
- *(image_diff)* Pin format_file_size's KB upper bound and unit monotonicity
- Cover listing::print and Vcs default trait methods against missed mutants
- *(mutants)* Exclude cfg(fuzzing) fuzz_api.rs and cover bare G/Y/D key arms
- *(bench)* Pin hot-path allocation counts
- *(limits)* Cover the WSL check and the inotify limit read
- *(limits)* Pin the watch limit calculation on every platform
- *(limits)* Pin the warning thresholds at their boundaries
- *(integration)* Answer the app's terminal status query
- *(integration)* Answer a split status query once and before keys go out

### Miscellaneous

- *(mutants)* Read the verdict from missed.txt and bound the run with a time budget
- Pin the Rust toolchain to 1.99.0 with clippy and rustfmt
- Add rustfmt.toml at the default width, matched to the code's compact style
- Record in rustfmt.toml why its style was chosen and what the reformat still grows
- *(release)* 0.77.4
## [0.77.3] - 2026-10-12

### Testing

- *(diff_view)* Time the fastest frame in the long-line perf test, so a busy machine cannot fail it
## [0.77.2] - 2026-10-11

### Testing

- *(file_list)* A line added beside context is modified; skip the mutation slice on dependency-only pushes
## [0.77.1] - 2026-10-11

### Testing

- *(file_list)* Pin status_of's boundaries against the slice's missed mutants
## [0.77.0] - 2026-10-10

### Features

- *(html)* Higher-contrast default palette

### Testing

- *(html)* Check render_html writes a page for --html

### Miscellaneous

- Bump to 0.77.0
## [0.76.0] - 2026-10-10

### Features

- *(html)* --html=static omits the script that re-fetches the page; without scripts the page follows the system color scheme

### Testing

- *(external)* Kill missed mutants in vcs_configured_editor
## [0.75.0] - 2026-10-10

### Features

- Add --files [--json] and --fingerprint, which list and fingerprint the diff without rendering it
## [0.74.4] - 2026-10-10

### Bug Fixes

- *(jj)* Use local main without a remote; read without recording an operation

### Documentation

- *(app)* Name the keys that step through search matches

### Testing

- *(app)* Pin review toggling, staleness, search re-clamping and image loading
- *(app)* Close the two MISSED mutants from slice run 37338998799
- *(app)* Pin search_next and search_prev skipping matches in collapsed files
- *(app)* Pin search scrolling and current_file
- *(cli)* Pin which mode each output flag selects

### Miscellaneous

- *(cliff)* Leave todo, notes and agents commits, and TODO.md-only commits, out of the release notes
- *(cliff)* Skip bare reverts, scope lists and any case of the internal scopes
- *(deps)* Adopt vcs-runner 0.19.0
## [0.74.3] - 2026-10-05

### Documentation

- *(tests)* Tighten the file-length gate's doc comment

### Testing

- *(main)* Close the run_app, collect_messages and watcher-setup mutants
- *(main)* Close the run_main_app, Linux watcher and bench-app mutants

### Miscellaneous

- *(mutants)* Count a timeout as caught, not a failure
- Move every action to its newest major, off the Node 20 runtime GitHub is removing, and the release's macOS builds from macos-14 (retired 2026-11-02) to macos-26
## [0.74.2] - 2026-09-27

### Refactor

- *(main)* Move startup decisions into tested library code

### Testing

- *(mutants)* Run the bin unit tests and exclude process-edge code

### Miscellaneous

- *(mutants)* Run in-diff and a rotating slice on each push to main
## [0.74.1] - 2026-09-26

### Bug Fixes

- Auto-fetch refreshes only when the fetch moved the base
- *(jj)* A jj command that changes nothing no longer triggers a refresh
- *(git)* Parse status and cat-file output without panics or desync
- *(patch)* --diff output applies to the base for modified lines

### Refactor

- *(git)* Move git stdout parsers into their own module

### Documentation

- *(repo)* Move agent instructions to AGENTS.md, imported by CLAUDE.md
- *(fuzz)* Record the fuzz targets, their findings and what is not fuzzed

### Testing

- Add a file-length gate that ratchets oversized files
- *(jj)* Track a second remote's bookmark before pushing to it
- The file-length gate fails loudly instead of measuring nothing
- *(fuzz)* Fuzz git/jj output, the cat-file stream, and --diff patches

### Miscellaneous

- *(release)* Trigger the michaeldhopkins.com release index on publish
- *(fuzz)* Replay the corpus per push and PR, burst each push to main
## [0.74.0] - 2026-08-04

### Performance

- [**breaking**] Cache syntax highlighting instead of re-parsing every frame

### Miscellaneous

- *(repo)* Add mutation-testing setup and record its findings
## [0.73.4] - 2026-07-17

### Features

- Repaint on focus regain, resize, and Ctrl+L
- Add --base to override the detected diff base

### Bug Fixes

- *(jj)* Scope bookmark boundary to trunk's remote
- *(jj)* Prefer origin when trunk() is pinned to a deploy remote
- *(jj)* Don't treat a secondary workspace as colocated
- Keep repaint working while the search box is open
- *(jj)* Don't lose files jj refused to snapshot; reject multi-commit --base
- Follow each VCS's own rule for the base branch
- *(jj)* Close the three latent disk-walk bugs found in review

### Performance

- *(jj)* Seed the disk-walk cache from jj's last snapshot

### Testing

- Reproduce the stale-paint bug deterministically
## [0.71.0] - 2026-07-12

### Features

- *(jj)* Stop snapshotting the working copy on refresh

### Miscellaneous

- *(ci)* Add cargo-deny supply-chain gate; patch advisory deps
## [0.70.2] - 2026-06-23

### Bug Fixes

- *(jj)* Parse nested renames and don't adopt sibling workspaces
## [0.70.1] - 2026-06-23

### Bug Fixes

- Accept -v as an alias for the version flag
- *(jj)* Recover the diff when @ is orphaned and detect ops in secondary workspaces
- Show pure renames and annotate deleted files with their line count

### Documentation

- Document the jj-aware release flow and editor-test env gotchas in CLAUDE.md
## [0.69.0] - 2026-06-21

### Features

- Open the whole repo in your editor with 'E'
## [0.68.0] - 2026-06-18

### Features

- Remove the changes-only view mode from the 'c' cycle

### Miscellaneous

- Bump action-gh-release to v3; docs: qualified brew install
## [0.67.0] - 2026-06-15

### Features

- Open the current file in your editor with 'e'
## [0.66.0] - 2026-06-06

### Features

- Scroll row-by-row through long wrapped lines

### Performance

- Cap highlighting and wrapping for huge single-line files
## [0.65.0] - 2026-05-19

### Features

- Adopt vcs-runner 0.13 — cancel kills in-flight subprocesses
## [0.64.1] - 2026-05-19

### Bug Fixes

- Wrap stale-recovery banner so the press-key hint stays visible
## [0.64.0] - 2026-05-19

### Features

- Recover from jj stale working copy without restarting
## [0.63.14] - 2026-05-19

### Bug Fixes

- Flash "Copied" indicator on text-selection auto-copy
## [0.63.13] - 2026-05-19

### Performance

- Cache display width on DiffLine to fix scroll on huge single-line files
## [0.63.12] - 2026-05-19

### Bug Fixes

- Count modified lines in +/- totals
## [0.63.11] - 2026-05-19

### Bug Fixes

- Align search highlights when modified lines render with deletion text
## [0.63.10] - 2026-05-19

### Bug Fixes

- Stop watchdog stacking refreshes; honor cancel inside diff
- Tighten cancel coverage in jj refresh and diff; configurable watchdog

### Miscellaneous

- Require conventional commits in cliff.toml
## [0.63.8] - 2026-05-19

### Bug Fixes

- Clamp drag selection row to last visible content row

### Miscellaneous

- Satisfy new clippy 1.95 lints
## [0.63.6] - 2026-05-19

### Refactor

- Adopt vcs-runner crate for git/jj subprocess execution
## [0.63.2] - 2026-05-19

### Bug Fixes

- Selection highlighting and copy on wrapped lines and wide characters
## [0.63.1] - 2026-05-19

### Bug Fixes

- Robust repo detection in waiting screen using filesystem watcher

### Documentation

- Update README
## [0.63.0] - 2026-05-19

### Features

- Mark files as reviewed with r/R keybindings
## [0.62.2] - 2026-05-19

### Bug Fixes

- WCAG AA contrast for solarized HTML theme
## [0.62.1] - 2026-05-19

### Bug Fixes

- Hunk boundary sliding for cleaner function-level diffs
## [0.62.0] - 2026-05-19

### Features

- Move detection with block matching across files
## [0.61.1] - 2026-05-19

### Bug Fixes

- HTML output refinements — live-reload, collapsed files, styling

### Miscellaneous

- Regenerate Cargo.lock and changelog
## [0.61.0] - 2026-05-19

### Features

- HTML output mode with shared rendering engine
## [0.60.1] - 2026-05-19

### Bug Fixes

- Consistent bracket notation for status bar toggles

### Miscellaneous

- Regenerate changelog
## [0.60.0] - 2026-05-19

### Features

- Upstream divergence awareness with fork-point/trunk-tip toggle
## [0.59.1] - 2026-05-19

### Bug Fixes

- Gracefully fall back from CommitOnly/BookmarkOnly when revision context disappears
## [0.59.0] - 2026-05-19

### Features

- Auto-retry on transient VCS errors with exponential backoff

### Miscellaneous

- Regenerate changelog
## [0.58.0] - 2026-05-19

### Features

- Auto-copy on highlight and status bar selection

### Miscellaneous

- Update GitHub Actions to Node 24 versions
## [0.57.0] - 2026-05-19

### Features

- Add BookmarkOnly view mode for jj stacked bookmarks

### Bug Fixes

- Align help modal color legend indentation and shorten view mode label

### Documentation

- Update README
- Update README
## [0.56.2] - 2026-05-19

### Bug Fixes

- Rename [changes] view mode label to [changed lines only]
- Show [all lines] label for Full view mode in status bar
- Update Cargo.lock for v0.56.2
## [0.56.0] - 2026-05-19

### Features

- Show commit short hash in CommitOnly view mode label

### Bug Fixes

- Hide files with no current-commit changes in CommitOnly view
## [0.55.2] - 2026-05-19

### Bug Fixes

- Remove --keepParent from ditto to fix notarization ticket registration
- Remove --keepParent from ditto to fix notarization ticket registration
## [0.55.1] - 2026-05-19

### Miscellaneous

- Add formula and repo fields to tap dispatch payload
- Add Apple code signing and notarization for macOS binaries
## [0.55.0] - 2026-05-19

### Features

- Add Homebrew tap, man pages, shell completions, and changelog

### Bug Fixes

- Correct artifact download paths in release workflow
## [0.54.4] - 2026-05-19

### Bug Fixes

- Render inline deletion text in merged diff view
## [0.54.3] - 2026-05-19

### Bug Fixes

- Publish to crates.io before downloading artifacts to avoid payload size issue
## [0.54.2] - 2026-05-19

### Features

- Detect unstaged file renames using temp index
- Auto-collapse Rails schema files
- Add double-click word selection with smart boundaries
- Use histogram diff algorithm for better structural alignment
- Update help modal with new color scheme and status symbols
- Switch to background-based color highlighting with status symbols
- Add syntax highlighting with syntect
- Add git patch format output
- Add triple-click line selection
- Add per-character contrast checking for syntax highlighting
- Support nested .gitignore files with correct directory scoping
- Add file links detection for app-spec file pairs (Part 1)
- Add image diff detection and placeholder rendering
- Add image loading and metadata display for image diffs
- Implement terminal image rendering with StatefulImage
- Enable partial image rendering at viewport bottom
- Show repo directory name in status bar
- Prevent git lock collisions with external commands
- Add Swift, TypeScript, and extended syntax highlighting
- Detect git init and auto-initialize when started in non-git directory
- Add Jujutsu (jj) VCS backend
- Auto-detect VCS backend (jj preferred over git)
- Auto-detect VCS backend changes at runtime
- Jj full stack diff with per-commit color coding
- Add StackPosition type and wire through construction sites
- Jj mid-stack visibility with full stack diff
- Display jj stack position [N/M] in status bar
- VCS-aware help modal labels
- Show jj change IDs in status bar labels
- Jj-native gutter symbols and VCS-aware help legend
- Add search/find within diffs (/ or Ctrl+F)
- Add CommitOnly view mode for jj (shows only current commit changes with context)

### Bug Fixes

- Improve large repo warning to show actual behavior
- Exclude visual line wrap newlines from copied text
- Set viewport_height before initial FrameContext creation
- Show only actual changes for renamed files
- Uncollapse restored files that were collapsed due to deletion
- Correct inline span highlighting for modified base lines
- Account for wrapped line heights in visible range calculation
- Use unicode display width for wrapped line height calculation
- Count modified base lines in changed_line_count
- Sanitize control characters to prevent ghost artifacts at terminal edges
- Prevent index out of bounds in provenance map for unequal line counts
- Use fallback picker initialization and add cache tests
- Reserve image space before protocols exist
- Correct scrolling and image height calculations
- Use actual font size from Picker for image height calculations
- Include binary and image files in files list for accurate counts
- Tighten image spacing in high-fidelity view
- Use display dimensions for image layout centering
- Use pub(super) visibility for internal diff submodules
- Address adversarial review feedback
- Default to Context view mode instead of Full
- JS line comments no longer bleed into subsequent lines
- Reset syntax highlight state on each render to prevent flickering
- Harden jj backend — rename parsing, binary detection, UTF-8 handling
- Single_file_diff rename support, deduplicate base_identifier
- Render pure deletion inline diffs as split del/ins lines
- Prevent jj refresh cancel storm and update base label live
- Strip jj tracking marker from bookmark labels
- Suppress jj self-triggered refresh loop and add retry logic
- Propagate VCS refresh errors to UI warning banner
- Immediate Full refresh on jj revision changes
- VCS paths bypass gitignore filter for event detection
- Suppress self-triggered VCS events and add post-refresh staleness check
- Update benchmarks for ViewState refactor and update() signature change
- Show change ID before bookmark in jj status labels
- Prevent panic when searching in empty diff
- Is_noisy_path should check relative paths, not absolute
- Add cargo build step before test so integration tests find the binary
- Use GITHUB_PATH to prepend target/debug to PATH for integration tests
- Skip flaky PTY integration tests in CI, run unit tests only

### Refactor

- *(test)* Extract shared TestAppBuilder to reduce duplication
- Extract LineSource classification methods and provenance helpers
- Use stdlib char boundary methods, add rust-version
- Consolidate wrapped_line_height into single source of truth
- Fix antipatterns identified in code review
- Split diff/mod.rs into focused modules
- Use DiffInput struct for readable function calls
- Extract collapse logic to app/collapse.rs
- Extract helper functions from handle_input
- Extract ViewState from App struct
- Extract VCS abstraction layer for future jj support
- Wire Vcs trait through entire app, eliminating direct git calls
- Split vcs/git.rs god module into submodules
- Split update.rs god module into submodules
- Relocate misplaced tests and remove redundancies
- Extract shared VCS types and functions into vcs/shared.rs
- Unify VCS retry logic into shared run_vcs_with_retry
- Replace stringly-typed VCS dispatch with VcsBackend enum

### Documentation

- Add Contributing section to README
- Update README
- Update README
- Add semver guidelines to CLAUDE.md
- Add committing section linking semver to commit workflow
- Add antipatterns section to CLAUDE.md
- Add pre-commit checklist to CLAUDE.md for version bump reminder
- Add guidance on unit tests vs integration tests
- Update README with jj support, --diff flag, and current features
- Update README
- Update README

### Performance

- Increase debounce time and deduplicate file events
- Use PollWatcher on WSL for reliable file watching
- Add retry logic for transient git errors
- Use platform-native recursive file watching
- Skip rendering when UI state unchanged
- Reduce git subprocess overhead
- Parallelize git operations and fix initial render viewport
- Fix jj VCS idle CPU and subprocess spam
- Batch git cat-file calls to reduce 3*N subprocesses to 3

### Testing

- Improve test suite quality
- Add tests for selection range and span highlighting
- Add comprehensive unit tests for 4-way diff algorithm
- Add comprehensive unit tests for inline diff computation
- Add comprehensive unit tests for color utilities
- Add additional edge case tests for selection utilities
- Add integration tests using portable-pty + vt100
- Add unit tests for diff_view.rs and update module

### Miscellaneous

- Add codebase statistics script
- Merge main
- Merge main
- Add coverage and security audit to dev workflow
- Update Cargo.lock for unicode-width dependency
- Upgrade ratatui to 0.30 and ratatui-image to 10
- Set version to 0.44.1 based on semver history
- Bump version to 0.50.0
- Add MIT/Apache-2.0 dual license for crates.io publishing
- Replace cargo-dist with simple version-driven CI/release workflows
- Update Cargo.lock for v0.54.2
## [0.1.0] - 2026-05-19

### Features

- Add inline diff coalescing, line wrapping, and text selection
- Replace r:refresh with ?:help in status bar
- Auto-fetch base branch and detect merge conflicts
- Show changed line count in status bar instead of total lines
- Add three view modes (full, context, changes-only)
- Width-aware inline diff display
- Responsive status bar for narrow terminals
- Add a file display toggle
- Auto-collapse lock files by default
- Show canceled lines for committed additions deleted in working tree
- Add non-interactive print mode (-p/--print)
- J/k navigates between files instead of scrolling
- Add character-level background highlighting for multiline diffs
- Show pure additions/deletions as single wrapped lines
- Add color legend to help modal
- Improve inline diff readability with better coalescing
- Add Ctrl+C to copy selection
- Improve deleted file handling
- Show +/- line counts in status bar with GitHub-style colors
- Add FrameContext and benchmark infrastructure for performance optimization
- Integrate FrameContext into main render loop
- Add FrameContext-based navigation functions
- Add --benchmark flag for profiling
- Add profiling script with source attribution
- Add `p` to copy current file path with visual feedback
- Add `Y` to copy entire diff to clipboard
- Filter file watcher events using .gitignore rules
- Watch newly created directories dynamically
- Add performance warnings for large repos and diffs
- Graceful degradation for git version compatibility

### Bug Fixes

- Refresh view when staging/unstaging files
- Refresh getting stuck after cancellation
- Status bar showing wrong branch name after refresh
- Esc dismisses help modal instead of quitting
- Show files in new untracked directories
- Don't show canceled lines for modified additions
- Swap dim/bright red for better color pairing
- Keep local base branch in sync with origin
- Position canceled lines near their original location
- Preserve manual expand/collapse state across refreshes
- Correct position of canceled lines in multi-stage diffs
- Improve refresh resilience in noisy environments
- Handle UTF-8 and empty repos gracefully
- Show inline modifications in context view mode
- Clamp scroll percentage to 100% and handle UTF-8 in wrapping
- *(ci)* Correct dtolnay/rust-toolchain action name
- Align local clippy with CI (-D warnings)
- *(test)* Configure git user in cloned repos for CI

### Refactor

- Deduplicate refresh logic, use &Path, use extend()
- Extract magic numbers to named constants in ui.rs
- Reorganize diff.rs into diff/ module
- Reorganize app.rs into app/ module
- Reorganize ui.rs into ui/ module
- Reorganize modals into directory structure
- Turn unwraps into more explicit typing
- Remove redundant comments
- Improve code organization and reduce duplication
- Address code review feedback
- Fix clippy warnings and tighten lint configuration
- Extract max_scroll_offset to remove duplication
- Remove deprecated functions and clean up FrameContext migration
- Add message router and DiffViewModel for better testability
- Rewrite benchmarks to test current hot paths
- Remove deprecated test-only methods and fix clippy warnings
- Remove all #[allow(...)] suppressions

### Documentation

- Add README with screenshot
- Add Ctrl+c to quit keybindings in README
- Fix misleading comment about Unix fd limit fallback

### Performance

- Move git operations to background thread for responsive input
- Reduce debounce 100ms→20ms, add refresh pipeline tests
- Add parallel file processing with rayon
- Add incremental single-file updates
- Implement lazy inline diff computation
- Add dirty flag to skip redundant inline span computation
- Optimize navigation to use indices instead of cloning lines

### Testing

- Add unit tests for status bar layout logic
- Add unit tests for character-level highlighting

### Miscellaneous

- Initial commit (branchdiff v0.1.0)
- Add .DS_Store to .gitignore
- Mark as unlicensed (all rights reserved)
- Remove redundant comments
- Add clippy lints to prevent architectural regression
- Add profiling profile for samply
- Add CI workflow and cargo-dist release automation
- Add vendor/ to gitignore
- Upgrade to Rust Edition 2024 with let-chains
