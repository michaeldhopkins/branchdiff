//! Batched historical file reads for git-backed jj repositories.
//!
//! Streams all needed blobs per unique git commit through one
//! `git cat-file --batch` process. Non-git stores, conflicted commits,
//! unreadable commits, and paths containing newlines fall back to
//! `jj file show`.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use vcs_runner::run_jj_cancellable;

use crate::vcs::git::batch_commit_file_contents;
use crate::vcs::git::parse::split_parent_and_name;

use super::no_snapshot;
use super::parse::{ChangedFile, jj_root_file_fileset};
use super::rev_meta::ResolvedCommit;
use super::stack::joined;
use super::unified_diff::resolve_jj_git_dir;

/// Read historical file content via `jj file show` without triggering
/// auto-snapshot, used as the fallback for non-git stores, conflicted commits,
/// or paths that cannot be batched.
pub(super) fn file_content_no_snapshot(
    repo_path: &Path,
    file_path: &str,
    rev: &str,
    cancel: &Arc<AtomicBool>,
) -> Option<String> {
    let fileset = jj_root_file_fileset(file_path);
    let args = no_snapshot(&["file", "show", "-r", rev, "--", &fileset]);
    run_jj_cancellable(repo_path, &args, Arc::clone(cancel))
        .ok()
        .map(|o| o.stdout_lossy().into_owned())
}

/// Result of looking up one path in a pre-fetched revision cache.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum BatchLookup<'a> {
    /// Authoritatively resolved via git (or known empty revision); `None` means
    /// the path does not exist as a blob in that revision.
    Resolved(Option<&'a str>),
    /// Not covered by the batch; caller should fall back to `jj file show`.
    Fallback,
}

#[derive(Debug, Clone)]
enum RevisionCache {
    Complete(Arc<HashMap<String, String>>),
    Fallback,
}

impl RevisionCache {
    fn empty() -> Self {
        Self::Complete(Arc::new(HashMap::new()))
    }

    fn get(&self, path: &str) -> BatchLookup<'_> {
        if !can_batch_path(path) {
            return BatchLookup::Fallback;
        }
        match self {
            Self::Complete(map) => BatchLookup::Resolved(map.get(path).map(String::as_str)),
            Self::Fallback => BatchLookup::Fallback,
        }
    }
}

/// Revision targets for [`JjBatchContents::prefetch`].
pub(super) struct PrefetchTargets<'a> {
    pub(super) from: &'a ResolvedCommit,
    pub(super) parent: &'a ResolvedCommit,
    pub(super) at: Option<&'a ResolvedCommit>,
    pub(super) tip: Option<&'a ResolvedCommit>,
}

/// Pre-fetched file contents for all historical revisions of a jj refresh.
#[derive(Debug, Clone)]
pub(super) struct JjBatchContents {
    from: RevisionCache,
    parent: RevisionCache,
    at: RevisionCache,
    tip: RevisionCache,
}

impl JjBatchContents {
    pub(super) fn fallback() -> Self {
        Self {
            from: RevisionCache::Fallback,
            parent: RevisionCache::Fallback,
            at: RevisionCache::Fallback,
            tip: RevisionCache::Fallback,
        }
    }

    /// Pre-fetch all non-binary changed paths across the revisions needed by
    /// `refresh_anchored`, spawning at most one `git cat-file --batch` per
    /// unique non-empty git commit SHA.
    pub(super) fn prefetch(
        repo_path: &Path,
        changed_files: &[ChangedFile],
        binary_files: &HashSet<String>,
        targets: PrefetchTargets<'_>,
        cancel: &Arc<AtomicBool>,
    ) -> Self {
        let PrefetchTargets {
            from: from_commit,
            parent: parent_commit,
            at: at_commit,
            tip: tip_commit,
        } = targets;
        if cancel.load(Ordering::Relaxed) {
            return Self::fallback();
        }

        let mut from_paths = Vec::new();
        let mut parent_paths = Vec::new();
        let mut at_paths = Vec::new();
        let mut tip_paths = Vec::new();

        for file in changed_files {
            if binary_files.contains(&file.path) {
                continue;
            }
            let base_path = file.old_path.as_deref().unwrap_or(&file.path);
            if can_batch_path(base_path) {
                from_paths.push(base_path);
            }
            if can_batch_path(&file.path) {
                parent_paths.push(file.path.as_str());
                if at_commit.is_some() {
                    at_paths.push(file.path.as_str());
                }
                if tip_commit.is_some() {
                    tip_paths.push(file.path.as_str());
                }
            }
            if let Some(old) = file.old_path.as_deref()
                && can_batch_path(old)
            {
                parent_paths.push(old);
            }
        }

        let git_dir = resolve_jj_git_dir(repo_path);

        // Deduplicate by git commit SHA so `from == parent` (the common single-
        // commit case) runs a single `git cat-file --batch` process.
        let mut by_sha: HashMap<&str, Vec<&str>> = HashMap::new();
        if git_dir.is_some() {
            let slots: [(&ResolvedCommit, &[&str]); 2] =
                [(from_commit, &from_paths), (parent_commit, &parent_paths)];
            for (resolved, paths) in slots
                .into_iter()
                .chain(at_commit.map(|c| (c, at_paths.as_slice())))
                .chain(tip_commit.map(|c| (c, tip_paths.as_slice())))
            {
                if let ResolvedCommit::Commit(sha) = resolved
                    && !paths.is_empty()
                {
                    by_sha.entry(sha.as_str()).or_default().extend_from_slice(paths);
                }
            }
        }

        let fetched = match git_dir {
            Some(ref dir) => fetch_commits(dir, by_sha, cancel),
            None => HashMap::new(),
        };

        let resolve_cache = |resolved: &ResolvedCommit, paths: &[&str]| match resolved {
            ResolvedCommit::Empty => RevisionCache::empty(),
            ResolvedCommit::Fallback => RevisionCache::Fallback,
            ResolvedCommit::Commit(_) if paths.is_empty() => RevisionCache::empty(),
            ResolvedCommit::Commit(sha) => match fetched.get(sha.as_str()) {
                Some(Some(map)) => RevisionCache::Complete(Arc::clone(map)),
                _ => RevisionCache::Fallback,
            },
        };

        Self {
            from: resolve_cache(from_commit, &from_paths),
            parent: resolve_cache(parent_commit, &parent_paths),
            at: at_commit.map_or(RevisionCache::Fallback, |c| resolve_cache(c, &at_paths)),
            tip: tip_commit.map_or(RevisionCache::Fallback, |c| resolve_cache(c, &tip_paths)),
        }
    }

    pub(super) fn from(&self, path: &str) -> BatchLookup<'_> {
        self.from.get(path)
    }

    pub(super) fn parent(&self, path: &str) -> BatchLookup<'_> {
        self.parent.get(path)
    }

    pub(super) fn at(&self, path: &str) -> BatchLookup<'_> {
        self.at.get(path)
    }

    pub(super) fn tip(&self, path: &str) -> BatchLookup<'_> {
        self.tip.get(path)
    }
}

/// Read `base`, `parent`, `index`, and `tip` contents for one changed file,
/// serving from `batch` when available and falling back to `jj file show`.
pub(super) struct FileRevisionContents<'a> {
    pub(super) base: Option<Cow<'a, str>>,
    pub(super) parent: Option<Cow<'a, str>>,
    pub(super) index: Option<Cow<'a, str>>,
    pub(super) tip: Option<Cow<'a, str>>,
}

/// Revision parameters for reading one file's historical and working versions.
pub(super) struct FileReadTarget<'a> {
    pub(super) repo_path: &'a Path,
    pub(super) from_rev: &'a str,
    pub(super) tip_rev: Option<&'a str>,
    pub(super) at_rev: &'a str,
    pub(super) read_from_disk: bool,
    pub(super) batch: &'a JjBatchContents,
}

pub(super) fn read_file_revisions<'a>(
    target: &FileReadTarget<'a>,
    changed: &ChangedFile,
    cancel: &Arc<AtomicBool>,
) -> Option<FileRevisionContents<'a>> {
    let FileReadTarget { repo_path, from_rev, tip_rev, at_rev, read_from_disk, batch } = *target;
    let base_path = changed.old_path.as_deref().unwrap_or(&changed.path);
    let at_parent = format!("({at_rev})-");

    let base_lookup = batch.from(base_path);
    let parent_fallback_needed = match batch.parent(&changed.path) {
        BatchLookup::Resolved(Some(_)) => false,
        BatchLookup::Resolved(None) => changed
            .old_path
            .as_deref()
            .is_some_and(|old| matches!(batch.parent(old), BatchLookup::Fallback)),
        BatchLookup::Fallback => true,
    };

    let (base, parent) = match (base_lookup, parent_fallback_needed) {
        (BatchLookup::Fallback, true) => std::thread::scope(|scope| {
            let base = scope.spawn(|| {
                file_content_no_snapshot(repo_path, base_path, from_rev, cancel).map(Cow::Owned)
            });
            let parent = resolve_parent_content(repo_path, changed, &at_parent, batch, cancel);
            (joined(base), parent)
        }),
        (BatchLookup::Resolved(b), _) => (
            b.map(Cow::Borrowed),
            resolve_parent_content(repo_path, changed, &at_parent, batch, cancel),
        ),
        (BatchLookup::Fallback, false) => (
            file_content_no_snapshot(repo_path, base_path, from_rev, cancel).map(Cow::Owned),
            resolve_parent_content(repo_path, changed, &at_parent, batch, cancel),
        ),
    };
    if cancel.load(Ordering::Relaxed) {
        return None;
    }

    let index = if read_from_disk {
        crate::vcs::shared::read_working_file(repo_path, &changed.path)
            .ok()
            .flatten()
            .map(Cow::Owned)
    } else {
        match batch.at(&changed.path) {
            BatchLookup::Resolved(opt) => opt.map(Cow::Borrowed),
            BatchLookup::Fallback => {
                file_content_no_snapshot(repo_path, &changed.path, at_rev, cancel).map(Cow::Owned)
            }
        }
    };
    if cancel.load(Ordering::Relaxed) {
        return None;
    }

    let tip = tip_rev.and_then(|rev| match batch.tip(&changed.path) {
        BatchLookup::Resolved(opt) => opt.map(Cow::Borrowed),
        BatchLookup::Fallback => {
            file_content_no_snapshot(repo_path, &changed.path, rev, cancel).map(Cow::Owned)
        }
    });

    Some(FileRevisionContents { base, parent, index, tip })
}

fn resolve_parent_content<'a>(
    repo_path: &Path,
    changed: &ChangedFile,
    at_parent: &str,
    batch: &'a JjBatchContents,
    cancel: &Arc<AtomicBool>,
) -> Option<Cow<'a, str>> {
    match batch.parent(&changed.path) {
        BatchLookup::Resolved(Some(content)) => Some(Cow::Borrowed(content)),
        BatchLookup::Resolved(None) => {
            changed.old_path.as_deref().and_then(|old| match batch.parent(old) {
                BatchLookup::Resolved(opt) => opt.map(Cow::Borrowed),
                BatchLookup::Fallback => {
                    file_content_no_snapshot(repo_path, old, at_parent, cancel).map(Cow::Owned)
                }
            })
        }
        BatchLookup::Fallback => {
            file_content_no_snapshot(repo_path, &changed.path, at_parent, cancel)
                .or_else(|| {
                    changed
                        .old_path
                        .as_deref()
                        .and_then(|old| file_content_no_snapshot(repo_path, old, at_parent, cancel))
                })
                .map(Cow::Owned)
        }
    }
}

/// Pre-fetch base contents for a list of paths in the disk-walk discovery path
/// (secondary workspaces and non-colocated repos). Returns `None` when the repo
/// has no git backend, the commit is conflicted, or git fails.
pub(super) fn prefetch_base_paths(
    repo_path: &Path,
    base_commit: &ResolvedCommit,
    paths: &[&str],
    cancel: &Arc<AtomicBool>,
) -> Option<HashMap<String, String>> {
    if cancel.load(Ordering::Relaxed) {
        return None;
    }
    match base_commit {
        ResolvedCommit::Empty => Some(HashMap::new()),
        ResolvedCommit::Fallback => None,
        ResolvedCommit::Commit(sha) => {
            let batchable: Vec<&str> =
                paths.iter().copied().filter(|p| can_batch_path(p)).collect();
            if batchable.len() != paths.len() {
                return None;
            }
            let git_dir = resolve_jj_git_dir(repo_path)?;
            batch_commit_file_contents(&git_dir, &batchable, sha, cancel)
        }
    }
}

fn fetch_commits<'a>(
    git_dir: &Path,
    by_sha: HashMap<&'a str, Vec<&str>>,
    cancel: &Arc<AtomicBool>,
) -> HashMap<&'a str, Option<Arc<HashMap<String, String>>>> {
    let mut entries: Vec<(&'a str, Vec<&str>)> = by_sha
        .into_iter()
        .map(|(sha, mut paths)| {
            paths.sort_unstable();
            paths.dedup();
            (sha, paths)
        })
        .collect();
    if entries.is_empty() {
        return HashMap::new();
    }
    if entries.len() == 1 {
        let (sha, paths) = entries.pop().expect("len == 1");
        let got = batch_commit_file_contents(git_dir, &paths, sha, cancel).map(Arc::new);
        return HashMap::from([(sha, got)]);
    }
    std::thread::scope(|scope| {
        let handles: Vec<_> = entries
            .iter()
            .map(|(sha, paths)| {
                let sha = *sha;
                let paths = paths.as_slice();
                scope.spawn(move || {
                    (sha, batch_commit_file_contents(git_dir, paths, sha, cancel).map(Arc::new))
                })
            })
            .collect();
        handles.into_iter().map(joined).collect()
    })
}

fn can_batch_path(path: &str) -> bool {
    !path.contains('\n') && !path.contains('\r') && split_parent_and_name(path).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn newline_paths_fall_back_even_on_complete_cache() {
        let cache = RevisionCache::Complete(Arc::new(HashMap::from([(
            "normal.txt".to_string(),
            "ok\n".to_string(),
        )])));
        assert_eq!(cache.get("normal.txt"), BatchLookup::Resolved(Some("ok\n")));
        assert_eq!(cache.get("missing.txt"), BatchLookup::Resolved(None));
        assert_eq!(cache.get("bad\nname.txt"), BatchLookup::Fallback);
        assert_eq!(cache.get("bad\rname.txt"), BatchLookup::Fallback);
    }

    #[test]
    fn prefetch_with_empty_path_list_resolves_without_fallback() {
        let cancel = Arc::new(AtomicBool::new(false));
        let commit = ResolvedCommit::Commit("deadbeef".to_string());
        let batch = JjBatchContents::prefetch(
            Path::new("."),
            &[],
            &HashSet::new(),
            PrefetchTargets {
                from: &commit,
                parent: &commit,
                at: Some(&commit),
                tip: Some(&commit),
            },
            &cancel,
        );
        assert_eq!(batch.from("a.txt"), BatchLookup::Resolved(None));
        assert_eq!(batch.parent("a.txt"), BatchLookup::Resolved(None));
        assert_eq!(batch.at("a.txt"), BatchLookup::Resolved(None));
        assert_eq!(batch.tip("a.txt"), BatchLookup::Resolved(None));

        // Same when every changed path is binary and filtered out of batching.
        let bin_only = vec![ChangedFile { path: "img.png".to_string(), old_path: None }];
        let bins = HashSet::from(["img.png".to_string()]);
        let bin_batch = JjBatchContents::prefetch(
            Path::new("."),
            &bin_only,
            &bins,
            PrefetchTargets { from: &commit, parent: &commit, at: None, tip: None },
            &cancel,
        );
        assert_eq!(bin_batch.from("a.txt"), BatchLookup::Resolved(None));
        assert_eq!(bin_batch.parent("a.txt"), BatchLookup::Resolved(None));
    }

    #[test]
    fn prefetch_respects_pre_set_cancel_flag() {
        let cancel = Arc::new(AtomicBool::new(true));
        let commit = ResolvedCommit::Commit("deadbeef".to_string());
        let files = vec![ChangedFile { path: "a.txt".to_string(), old_path: None }];
        let batch = JjBatchContents::prefetch(
            Path::new("."),
            &files,
            &HashSet::new(),
            PrefetchTargets { from: &commit, parent: &commit, at: None, tip: None },
            &cancel,
        );
        assert_eq!(batch.from("a.txt"), BatchLookup::Fallback);
        assert_eq!(batch.parent("a.txt"), BatchLookup::Fallback);
    }

    #[test]
    fn non_git_jj_repo_falls_back_to_jj_file_show() {
        if !super::super::tests::jj_available() {
            return;
        }
        let tmp = tempfile::tempdir().unwrap();
        let init = std::process::Command::new("jj")
            .args(["debug", "init-simple", "repo"])
            .current_dir(tmp.path())
            .output()
            .unwrap();
        if !init.status.success() {
            return;
        }
        let repo = tmp.path().join("repo");
        std::fs::write(repo.join("a.txt"), "before\n").unwrap();
        let commit = std::process::Command::new("jj")
            .args(["commit", "-m", "base"])
            .current_dir(&repo)
            .output()
            .unwrap();
        assert!(commit.status.success());
        std::fs::write(repo.join("a.txt"), "after\n").unwrap();

        let vcs = super::super::JjVcs::new(repo).unwrap();
        let cancel = Arc::new(AtomicBool::new(false));
        let refresh = crate::vcs::Vcs::refresh(&vcs, &cancel).unwrap();
        assert!(refresh.lines.iter().any(|l| l.content == "before"), "{:?}", refresh.lines);
        assert!(refresh.lines.iter().any(|l| l.content == "after"), "{:?}", refresh.lines);
    }
}
