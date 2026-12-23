pub mod git;
pub mod jj;
mod jj_events;
mod jj_revset;
pub(crate) mod shared;
pub mod types;

pub use types::{
    ComparisonContext, DiffBase, RefreshResult, StackPosition, UpstreamDivergence, VcsBackend,
    VcsEventType, VcsWatchPaths,
};

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, OnceLock};

use anyhow::Result;
use rayon::ThreadPoolBuilder;

use crate::diff::FileDiff;

pub(crate) const PARALLEL_THRESHOLD: usize = 4;
const MAX_VCS_THREADS: usize = 16;

static VCS_POOL: OnceLock<rayon::ThreadPool> = OnceLock::new();

/// Shared thread pool for parallel file processing across VCS backends.
/// Only one backend is active at a time, so a single pool suffices.
pub(crate) fn vcs_thread_pool() -> &'static rayon::ThreadPool {
    VCS_POOL.get_or_init(|| {
        let num_threads =
            std::thread::available_parallelism().map(|n| n.get().min(MAX_VCS_THREADS)).unwrap_or(4);
        ThreadPoolBuilder::new()
            .num_threads(num_threads)
            .build()
            .expect("failed to build VCS thread pool")
    })
}

/// Check for VCS directory existence without running external commands.
///
/// Returns the VCS type name and repo root path if found. Unlike [`detect`],
/// this never spawns subprocesses so it works even when `jj`/`git` aren't in
/// PATH (e.g. Zellij command panes that don't source a shell profile).
pub fn detect_repo_dir(path: &Path) -> Option<(&'static str, PathBuf)> {
    if path.join(".jj").is_dir() {
        return Some(("jj", path.to_path_buf()));
    }
    if let Some(ancestor) = path.ancestors().find(|p| p.join(".jj").is_dir()) {
        return Some(("jj", ancestor.to_path_buf()));
    }
    if path.join(".git").exists() {
        return Some(("git", path.to_path_buf()));
    }
    if let Some(ancestor) = path.ancestors().find(|p| p.join(".git").exists()) {
        return Some(("git", ancestor.to_path_buf()));
    }
    None
}

/// Options for VCS backend detection and initialization.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct VcsOptions<'a> {
    pub base: Option<&'a str>,
    pub head: Option<&'a str>,
    pub highlight: Option<&'a str>,
}

/// Detect the VCS backend for a given path.
///
/// Checks jj first (takes precedence in colocated repos where both
/// .jj/ and .git/ exist), then falls back to git.
pub fn detect(path: &Path) -> Result<Box<dyn Vcs>> {
    detect_with_options(path, VcsOptions::default())
}

/// Detect the VCS backend, optionally overriding the base to compare against.
///
/// `base` is interpreted by whichever backend wins: a revset for jj, a
/// branch/ref for git. An unresolvable base is an error rather than an empty
/// diff — see each backend's `with_base`.
pub fn detect_with_base(path: &Path, base: Option<&str>) -> Result<Box<dyn Vcs>> {
    detect_with_options(path, VcsOptions { base, ..VcsOptions::default() })
}

/// Detect the VCS backend with explicit comparison options (`--base`, `--head`).
pub fn detect_with_options(path: &Path, options: VcsOptions<'_>) -> Result<Box<dyn Vcs>> {
    // jj first — in colocated repos, jj is the primary VCS.
    // Check the path itself, then walk up parent dirs.
    if path.join(".jj").is_dir()
        && let Ok(root) = jj::get_repo_root(path)
    {
        return Ok(Box::new(jj::JjVcs::with_options(root, options)?));
    }
    if let Some(ancestor) = path.ancestors().find(|p| p.join(".jj").is_dir())
        && let Ok(root) = jj::get_repo_root(ancestor)
    {
        return Ok(Box::new(jj::JjVcs::with_options(root, options)?));
    }
    // Fall back to git
    if let Ok(root) = git::get_repo_root(path) {
        return Ok(Box::new(git::GitVcs::with_options(root, options)?));
    }
    anyhow::bail!("Not a git or jj repository")
}

/// Trait for version control system backends.
///
/// Provides the operations branchdiff needs to compute and display diffs.
/// Implemented by `GitVcs` for git repos; future backends (jj) implement the same trait.
pub trait Vcs: Send + Sync {
    /// Root path of the repository.
    fn repo_path(&self) -> &Path;

    /// Get the comparison context (labels and resolved base reference).
    fn comparison_context(&self) -> Result<ComparisonContext>;

    /// Compute a full refresh of all diffs.
    fn refresh(&self, cancel_flag: &Arc<AtomicBool>) -> Result<RefreshResult>;

    /// The comparison labels and a full refresh, each with its own outcome.
    ///
    /// The two do not depend on each other, so by default they run side by
    /// side; a backend that can share work between them overrides this. A
    /// caller that can use one half without the other (the TUI shows a
    /// refresh under fallback labels) reads this directly.
    fn comparison_and_refresh_parts(
        &self,
        cancel_flag: &Arc<AtomicBool>,
    ) -> (Result<ComparisonContext>, Result<RefreshResult>) {
        vcs_thread_pool()
            .install(|| rayon::join(|| self.comparison_context(), || self.refresh(cancel_flag)))
    }

    /// The comparison labels and a full refresh, as a one-shot run needs them.
    /// A failed comparison is reported before a failed refresh.
    fn comparison_and_refresh(
        &self,
        cancel_flag: &Arc<AtomicBool>,
    ) -> Result<(ComparisonContext, RefreshResult)> {
        let (comparison, refresh) = self.comparison_and_refresh_parts(cancel_flag);
        Ok((comparison?, refresh?))
    }

    /// Compute the diff for a single file (for incremental updates).
    fn single_file_diff(&self, file_path: &str) -> Option<FileDiff>;

    /// Get the base identifier (merge-base SHA, change ID, etc.) for the current comparison.
    fn base_identifier(&self) -> Result<String>;

    /// Get file bytes at the comparison base (for image diffs).
    fn base_file_bytes(&self, file_path: &str) -> Result<Option<Vec<u8>>>;

    /// Get file bytes from the working tree (for image diffs).
    fn working_file_bytes(&self, file_path: &str) -> Result<Option<Vec<u8>>>;

    /// Fetch updates from remote (e.g., git fetch).
    fn fetch(&self) -> Result<()>;

    /// Check if there are merge conflicts with the remote base.
    fn has_conflicts(&self) -> Result<bool>;

    /// Check if an external VCS operation holds a lock (e.g., .git/index.lock).
    fn is_locked(&self) -> bool;

    /// Paths to watch for VCS state changes.
    fn watch_paths(&self) -> VcsWatchPaths;

    /// Classify a file event for differentiated debouncing.
    fn classify_event(&self, path: &Path) -> VcsEventType;

    /// Which VCS backend this is (for UI dispatch).
    fn backend(&self) -> VcsBackend;

    /// Current working revision identifier, without triggering side effects.
    ///
    /// For jj: `@`'s change_id (uses `--ignore-working-copy` to avoid auto-snapshot).
    /// For git: short HEAD SHA.
    /// Used for post-refresh staleness checks — detects external VCS operations
    /// (e.g., `jj new`) that happened during an active refresh.
    fn current_revision_id(&self) -> Result<String>;

    /// What `--fingerprint` hashes, gathered without snapshotting or rendering a diff.
    fn fingerprint_inputs(&self) -> Result<crate::fingerprint::FingerprintInputs> {
        anyhow::bail!("backend does not support fingerprints")
    }

    /// Raw git-compatible unified diff bytes for the resolved comparison.
    fn unified_diff(&self, _cancel_flag: &Arc<AtomicBool>) -> Result<Vec<u8>> {
        anyhow::bail!("backend does not support unified diff output")
    }

    /// Set the diff base mode (fork point vs trunk tip).
    /// Only meaningful for jj — git always uses merge-base (fork point).
    fn set_diff_base(&self, _base: DiffBase) {}

    /// Attempt to repair a recoverable error condition (e.g. a stale jj working
    /// copy). Backends that don't support the requested action return an error
    /// — the UI only offers an action after `classify_error` returns one the
    /// active backend is known to handle.
    ///
    /// `cancel` is passed through to the underlying subprocess so the user can
    /// abort a slow recovery (e.g. by quitting the TUI) without leaking a
    /// running `jj`/`git` child.
    fn try_recover(
        &self,
        action: crate::update::RecoveryAction,
        _cancel: &Arc<AtomicBool>,
    ) -> Result<()> {
        anyhow::bail!("backend does not support recovery action {action:?}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::Path;

    #[test]
    fn detect_repo_dir_empty() {
        let tmp = tempfile::tempdir().expect("tempdir");
        assert!(detect_repo_dir(tmp.path()).is_none());
    }

    #[test]
    fn detect_repo_dir_jj() {
        let tmp = tempfile::tempdir().expect("tempdir");
        fs::create_dir(tmp.path().join(".jj")).expect("mkdir .jj");
        let result = detect_repo_dir(tmp.path());
        assert_eq!(result, Some(("jj", tmp.path().to_path_buf())));
    }

    #[test]
    fn detect_repo_dir_git() {
        let tmp = tempfile::tempdir().expect("tempdir");
        fs::create_dir(tmp.path().join(".git")).expect("mkdir .git");
        let result = detect_repo_dir(tmp.path());
        assert_eq!(result, Some(("git", tmp.path().to_path_buf())));
    }

    #[test]
    fn detect_repo_dir_jj_takes_precedence() {
        let tmp = tempfile::tempdir().expect("tempdir");
        fs::create_dir(tmp.path().join(".jj")).expect("mkdir .jj");
        fs::create_dir(tmp.path().join(".git")).expect("mkdir .git");
        let (vcs_type, _) = detect_repo_dir(tmp.path()).expect("should detect");
        assert_eq!(vcs_type, "jj");
    }

    #[test]
    fn detect_repo_dir_git_worktree_file() {
        let tmp = tempfile::tempdir().expect("tempdir");
        // Git worktrees use a .git file (not directory) pointing to the main repo.
        fs::write(tmp.path().join(".git"), "gitdir: /some/other/repo/.git/worktrees/wt")
            .expect("write .git file");
        let result = detect_repo_dir(tmp.path());
        assert_eq!(result, Some(("git", tmp.path().to_path_buf())));
    }

    #[test]
    fn detect_repo_dir_ancestor() {
        let tmp = tempfile::tempdir().expect("tempdir");
        fs::create_dir(tmp.path().join(".jj")).expect("mkdir .jj");
        let child = tmp.path().join("subdir");
        fs::create_dir(&child).expect("mkdir subdir");
        let result = detect_repo_dir(&child);
        assert_eq!(result, Some(("jj", tmp.path().to_path_buf())));
    }

    #[test]
    fn default_trait_methods_bail_when_backend_omits_them() {
        let vcs = crate::test_support::StubVcs::new(PathBuf::new());
        assert!(vcs.fingerprint_inputs().is_err());
        let cancel = Arc::new(AtomicBool::new(false));
        assert!(vcs.try_recover(crate::update::RecoveryAction::JjUpdateStale, &cancel).is_err());
        assert!(vcs.unified_diff(&cancel).is_err());
    }

    fn jj_present() -> bool {
        std::process::Command::new("jj").arg("--version").output().is_ok_and(|o| o.status.success())
    }

    fn jj(repo: &Path, args: &[&str]) -> String {
        let out = std::process::Command::new("jj").args(args).current_dir(repo).output().unwrap();
        assert!(
            out.status.success(),
            "jj {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap().trim().to_string()
    }

    /// `detect_with_base` must put `base` on `VcsOptions`. Deleting that field
    /// leaves the inferred trunk, whose change id is not develop's.
    #[test]
    fn detect_with_base_uses_the_revset_it_was_given() {
        if !jj_present() {
            return;
        }
        let remote = tempfile::tempdir().unwrap();
        std::process::Command::new("git")
            .args(["init", "--bare"])
            .current_dir(remote.path())
            .output()
            .unwrap();
        let repo_dir = tempfile::tempdir().unwrap();
        let repo = repo_dir.path();
        jj(repo, &["git", "init"]);
        std::fs::write(repo.join("base.txt"), "trunk content\n").unwrap();
        jj(repo, &["commit", "-m", "base"]);
        jj(repo, &["bookmark", "set", "main", "-r", "@-"]);
        jj(repo, &["git", "remote", "add", "origin", &remote.path().to_string_lossy()]);
        jj(repo, &["git", "push", "--bookmark", "main"]);
        std::fs::write(repo.join("dev.txt"), "dev\n").unwrap();
        jj(repo, &["commit", "-m", "develop work"]);
        jj(repo, &["bookmark", "set", "develop", "-r", "@-"]);
        jj(repo, &["git", "push", "--bookmark", "develop"]);

        let develop =
            jj(repo, &["log", "-r", "develop@origin", "--no-graph", "-T", "change_id.short(12)"]);
        let trunk = jj(repo, &["log", "-r", "trunk()", "--no-graph", "-T", "change_id.short(12)"]);
        assert_ne!(develop, trunk);

        let explicit = detect_with_base(repo, Some("develop@origin")).unwrap();
        let inferred = detect(repo).unwrap();
        assert_eq!(explicit.base_identifier().unwrap(), develop);
        assert_eq!(inferred.base_identifier().unwrap(), trunk);
    }
}
