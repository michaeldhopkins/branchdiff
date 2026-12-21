# branchdiff

Terminal UI showing unified diff of current branch vs its base.

<img width="651" height="1180" alt="Screenshot 2026-03-02 at 21 00 12" src="https://github.com/user-attachments/assets/a30290ff-116b-44d3-826d-11024a6265f8" />
<img width="734" height="1179" alt="Screenshot 2026-04-06 at 22 48 29" src="https://github.com/user-attachments/assets/d388ee8c-23e1-4724-8d10-653e3306728e" />
<img width="654" height="1178" alt="Screenshot 2026-03-02 at 21 10 11" src="https://github.com/user-attachments/assets/d9d0fa61-16a2-4283-8f6c-ca50fb23effc" />
<img width="651" height="1177" alt="Screenshot 2026-03-02 at 21 12 38" src="https://github.com/user-attachments/assets/b5a52f92-8a3c-4dc5-af49-dbd5c157d84e" />

## Features

- **Git and Jujutsu (jj)** support with automatic backend detection
- **Auto-switching**: detects `jj init` or `.jj` removal at runtime and seamlessly restarts
- Color-coded diff view with distinct colors per change layer (git: committed/staged/unstaged; jj: earlier/current/later commits)
- Inline diff highlighting showing exactly which characters changed
- **Upstream divergence awareness**: toggle between fork-point (only your changes) and trunk-tip (full divergence) with `m`. Files changed upstream show ↑ markers; status bar shows behind-count
- Multiple view modes: context (default), full file, and jj-specific commit-only and bookmark-only modes
- Image diffs with side-by-side before/after panels
- Live file watching with auto-refresh on changes
- Mouse support: scrolling, click-to-collapse file sections, text selection with auto-copy (double-click word, triple-click line)
- Copy to clipboard: auto-copy on selection, file path, entire diff, or git patch format
- Inline review comments in the TUI, `--print`, `--diff`, and `--html` from `--comments PATH` or `.jj/comments*` / `.git/comments*`
- Non-interactive output modes for scripting (`--print`, `--diff`, `--html`)

## Requirements

- **Git**: Any reasonably modern git (1.7+). Conflict detection requires Git 2.38+.
- **Jujutsu** (optional): If a `.jj` directory is present, branchdiff uses jj automatically. When remote tracking bookmarks exist (e.g. `main@origin`), branchdiff shows the full stack diff from `trunk()` to `@`, with earlier stack commits in teal and the current commit's changes in green. Falls back to `@-` vs `@` when no remote is configured.

## Installation

### Homebrew (macOS/Linux)

```bash
brew install michaeldhopkins/tap/branchdiff
```

### Shell installer (macOS/Linux)

```bash
curl --proto '=https' --tlsv1.2 -LsSf https://github.com/michaeldhopkins/branchdiff/releases/latest/download/branchdiff-installer.sh | sh
```

### From source

```bash
cargo install --git https://github.com/michaeldhopkins/branchdiff
```

### Manual download

Download binaries from [GitHub Releases](https://github.com/michaeldhopkins/branchdiff/releases).

## Usage

```bash
branchdiff [path]
```

If no repository is found, branchdiff waits and automatically starts when `git init` or `jj init` is detected.

### Options

| Flag | Description |
|------|-------------|
| `-p`, `--print` | Print diff to stdout and exit (non-interactive mode) |
| `-d`, `--diff` | Output unified patch format to stdout (for `git apply` / `patch`) |
| `--html[=live\|static]` | Output self-contained styled HTML to stdout (great for iPad review); `--html=static` omits the script that re-fetches the page every 2 seconds |
| `--files` | List the files in the diff with status and line counts, and the base and head ids; add `--json` for JSON (includes `"highlighted"` per file with `--highlight`) |
| `--fingerprint` | Print a hash that changes when the diff does; never writes to jj's operation log, so it is safe to poll |
| `--base REV` | Compare against `REV` instead of the detected base (jj: any revset, e.g. `main@origin`; git: a branch, `origin/`-qualified name, or commit) |
| `--head REV` | Show the diff as of `REV` instead of the working copy, without checking it out (jj: a revset naming one commit; git: a branch, ref, or commit) |
| `--highlight REVSET` | Mark the hunks (`┃`) and lines (`★`) introduced by `REVSET` (e.g. `feature@origin..feature` or a single commit) across the TUI, `--print`, and `--html`, with a per-file badge and legend |
| `--comments PATH` | Read review comments from `PATH` (`-` for stdin); overrides the autodetected file (see [Review comments](#review-comments)) |
| `--patch [SOURCE]` | Render a unified diff read from `SOURCE` (`-`, or no value, reads stdin) in the TUI, or with `--print` / `--html`. No repository is scanned |
| `--no-auto-fetch` | Disable automatic fetching of base branch |
| `--benchmark N` | Run stress test rendering N frames (for profiling) |
| `-h`, `--help` | Print help |
| `-v`, `-V`, `--version` | Print version |

### Choosing the base

branchdiff follows each VCS's own rule for what "trunk" means, rather than
guessing:

- **git**: `refs/remotes/origin/HEAD` — the remote's default branch, recorded at
  clone time. Falls back to `main`/`master` when it isn't set.
- **jj**: `trunk()`.

Under jj there's one correction. `trunk()` is pinned into repo config when the
repo is created, from whatever remote was default at the time — in a repo with a
deploy remote that can leave it pointing at, say, `main@heroku_test`, so every
diff compares against what's deployed instead of what's on origin. When `trunk()`
resolves on some other remote, branchdiff falls back to jj's own rule: try
`main`/`master`/`trunk` on `upstream` and `origin`, newest wins. A `trunk()` that
already resolves on `origin` or `upstream` is left alone — it may point at
`develop@origin` deliberately.

When the answer is still wrong, say so:

```bash
branchdiff --base main@origin      # jj: any revset (must name exactly one commit)
branchdiff --base origin/develop   # git: prefer the remote-qualified form
branchdiff --base develop          # ...a bare name means the *local* branch, as in git
branchdiff --base a1b2c3d          # ...or a tag or commit
```

For git, prefer `origin/yourbranch`: a bare `develop` resolves to your **local**
`develop`, exactly as `git merge-base develop HEAD` does. When a local branch and
its `origin/` counterpart disagree, the status bar says `develop (local)` so it's
never a silent choice.

A base that doesn't resolve — or that resolves to more than one commit — is an
error, not an empty diff.

### Review comments

branchdiff renders review comments below their anchored diff lines in the TUI, `--print`, and `--html`, and before each file's patch in `--diff`. Without `--comments`, it checks `.jj/comments.{jsonl,json,txt}`, `.jj/comments`, `.git/comments.{jsonl,json,txt}`, and `.git/comments` in that order. Pass `--comments PATH` (or `--comments -` for stdin) to read from a specific source.

Four formats are detected from file content:

1. **branchdiff JSON Lines**: one JSON object per line with `path`, `line` (or `start_line`/`end_line`), optional `side` (`"new"` default, `"old"`), `body`, optional `author`, and optional `suggestion` (replacement text for the covered lines).
2. **revdiff text**: sections headed `## path:LINE (+)`, `## path:A-B (-)`, or `## path (file-level)` followed by body lines (lines starting with `##` are prefixed with a leading space).
3. **reviewdog** `rdjson` / `rdjsonl`: `diagnostics[].location.path` and `range.start.line`.
4. **GitHub PR review comments JSON**: the array returned by `gh api repos/OWNER/REPO/pulls/N/comments`.

The gutter shows two line-number columns, old then new, like GitHub and GitLab: a deleted line shows only its old number, an added line only its new one, and a context line both. In a terminal too narrow to leave 40 columns for code, the TUI shows the single new-number column instead. `--print` and `--html` show both number columns when both sides have line numbers.

Each comment names its location with the side in words: `old line 2`, `new lines 3-5`, `file-level`. Comments whose target line is outside the current diff are shown under the file header with their original line number and `outside diff`. That includes GitHub comments whose `line` is `null`: they keep only `original_line`, a number from an older revision, so they are never matched to a line by number.

A comment body with a GitHub-style fenced `suggestion` block, or a JSON lines `suggestion` field, is shown under the comment as a small diff labelled `Suggested change`: the lines it replaces as `-`, the suggestion as `+`. Suggestions are only shown, never applied.

In `--diff` output, each file's comments are written as `#` lines just before that file's patch. `git apply` and `patch` skip those lines, so the patch still applies.

Control characters in comments are shown as spaces, so a comment cannot send escape sequences to your terminal. A comments source over 16 MiB is an error.

### Profiling

The `--benchmark` flag runs a non-interactive stress test for profiling:

```bash
# Run 1000 frames of simulated usage
branchdiff --benchmark 1000

# Generate a profiling report with source attribution
./scripts/profile.py --frames 5000

# Or profile interactively with samply
cargo install samply
samply record ./target/profiling/branchdiff --benchmark 5000
```

The profiling script categorizes functions by source (branchdiff, ratatui, std, system) to help identify what's worth optimizing vs accepting from dependencies.

The benchmark simulates scrolling, file navigation, and view mode changes while rendering each frame.

## Keybindings

| Key | Action |
|-----|--------|
| `j` / `k` | Next / previous file |
| `↓` / `↑` | Scroll line |
| `Ctrl+d` / `PgDn` | Page down |
| `Ctrl+u` / `PgUp` | Page up |
| `g` / `Home` | Go to top |
| `G` / `End` | Go to bottom |
| `c` | Cycle view mode (context → changes → full; jj adds commit → bookmark) |
| `m` | Toggle diff base (fork-point / trunk tip) |
| `r` | Refresh |
| `e` | Open current file in your editor (`$VISUAL`/`$EDITOR`, then git/jj config, else OS default) |
| `E` | Open the repo folder in your editor (GUI or terminal editors that handle directories; else the OS file manager) |
| `p` | Copy current file path |
| `Y` | Copy entire diff |
| `D` | Copy git patch format |
| `?` | Toggle help |
| `Ctrl+l` | Redraw the screen (if the terminal repainted underneath branchdiff) |
| `q` / `Esc` / `Ctrl+c` | Quit |

### Mouse

- Scroll wheel to scroll
- Click file headers to collapse/expand
- Click and drag to select text (auto-copies to clipboard on release)
- Double-click to select word, triple-click to select line (auto-copies to clipboard)

## Environment variables

| Variable | Default | Purpose |
|----------|---------|---------|
| `BRANCHDIFF_WATCHDOG_TIMEOUT_SECS` | `10` | Whole seconds before the watchdog signals an in-flight refresh to abort. Raise for very large repos where a legitimate refresh exceeds 10s. |

## Contributing

### Requirements

- Rust 1.91+ (edition 2024)

### Build and test

```bash
git clone https://github.com/michaeldhopkins/branchdiff
cd branchdiff
cargo build
cargo test
```

### Install local build

After making changes, install the binary locally:

```bash
cargo install --path .
```

### Before committing

Run clippy with warnings as errors (required by CI):

```bash
cargo clippy -- -D warnings
```

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT) at your option.

Copyright (c) 2025-2026 Michael Hopkins.
