//! Standard git unified diff byte output for jj repositories.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::SystemTime;

use anyhow::Result;
use vcs_runner::{Cmd, RetryPolicy, is_transient_error, run_jj_cancellable};

use super::stack::{joined, resolve_fork_and_tips, resolve_jj_repo_dir};
use super::{JjVcs, no_snapshot};
use crate::vcs::DiffBase;
use crate::vcs::git::tree_build::{
    WorkingKind, WorkingWrite, hash_link_targets, hash_regular_paths, ls_tree_entries,
    remove_paths_from_temp_index, seed_temp_index, write_tree_with_updates,
};
use crate::vcs::git::unified_diff::{is_executable, list_untracked_raw, working_write_from_disk};
use crate::vcs::git::worktree_patch::{
    GitRepoDirs, TempGitEnv, absolutize, bytes_to_os_string, diff_trees, or_empty_tree,
    os_str_to_bytes,
};

fn jj_commit_to_git_ref(id: &str) -> &str {
    if id.bytes().all(|b| b == b'0') { or_empty_tree("") } else { id }
}

/// Locate the underlying git directory for a jj repository or secondary
/// workspace, returning `None` when the store uses a non-git backend.
pub(super) fn resolve_jj_git_dir(repo_path: &Path) -> Option<PathBuf> {
    let store = resolve_jj_repo_dir(repo_path).join("store");
    let target = std::fs::read_to_string(store.join("git_target"))
        .ok()
        .map(|t| absolutize(&store, Path::new(t.trim())));
    target.into_iter().chain([store.join("git"), repo_path.join(".git")]).find_map(|dir| {
        let dir = follow_gitfile(dir);
        dir.join("HEAD").exists().then(|| std::fs::canonicalize(&dir).unwrap_or(dir))
    })
}

/// A linked Git worktree has a `.git` file naming its Git directory.
fn follow_gitfile(path: PathBuf) -> PathBuf {
    let named = std::fs::read_to_string(&path).ok();
    match named.as_deref().and_then(|text| text.strip_prefix("gitdir:")) {
        Some(dir) => absolutize(path.parent().unwrap_or(&path), Path::new(dir.trim())),
        None => path,
    }
}

/// A linked worktree's `commondir` names the repository holding its objects.
fn resolve_git_repo_dirs(git_dir: &Path) -> GitRepoDirs {
    let common = std::fs::read_to_string(git_dir.join("commondir")).unwrap_or_default();
    let objects_dir = absolutize(git_dir, Path::new(common.trim())).join("objects");
    GitRepoDirs { git_dir: git_dir.to_path_buf(), objects_dir }
}

fn jj_tree_state_mtime(repo_path: &Path) -> Option<SystemTime> {
    std::fs::metadata(repo_path.join(".jj/working_copy/tree_state"))
        .ok()
        .and_then(|m| m.modified().ok())
}

struct TrackedScan {
    writes: Vec<WorkingWrite>,
    deletes: Vec<Vec<u8>>,
}

/// Compare every tracked file's content and mode on disk with `at_git`. jj's timestamps are
/// not consulted: an operation run with `--ignore-working-copy` changes what `@` records
/// without touching the disk, so an old file of the same size can still differ.
fn scan_tracked_against_disk(
    repo: &GitRepoDirs,
    work_tree: &Path,
    at_git: &str,
    temp: Option<&TempGitEnv>,
    cancel: &Arc<AtomicBool>,
) -> Result<TrackedScan> {
    let mut writes = Vec::new();
    let mut deletes = Vec::new();
    let mut files = Vec::new();
    let mut links = Vec::new();
    for (path, entry) in ls_tree_entries(repo, at_git, cancel)? {
        let full = work_tree.join(bytes_to_os_string(&path));
        match std::fs::symlink_metadata(&full) {
            Ok(meta) if meta.is_symlink() => {
                let target = os_str_to_bytes(std::fs::read_link(&full)?.as_os_str());
                links.push((path, target, entry));
            }
            Ok(meta) if meta.is_file() => files.push((path, is_executable(&meta), entry)),
            _ => deletes.push(path),
        }
    }

    let file_paths: Vec<&[u8]> = files.iter().map(|(path, ..)| path.as_slice()).collect();
    let file_oids = hash_regular_paths(repo, work_tree, &file_paths, temp, cancel)?;
    for ((path, executable, entry), oid) in files.into_iter().zip(file_oids) {
        let mode = if executable { 0o100755 } else { 0o100644 };
        if oid != entry.oid || mode != entry.mode {
            let oid = temp.map(|_| oid);
            writes.push(WorkingWrite {
                rel_path: path,
                kind: WorkingKind::Regular { executable, oid },
            });
        }
    }

    let targets: Vec<&[u8]> = links.iter().map(|(_, target, _)| target.as_slice()).collect();
    let link_oids = hash_link_targets(repo, &targets, cancel)?;
    for ((path, target, entry), oid) in links.into_iter().zip(link_oids) {
        if oid != entry.oid || entry.mode != 0o120000 {
            writes.push(WorkingWrite { rel_path: path, kind: WorkingKind::Symlink { target } });
        }
    }

    Ok(TrackedScan { writes, deletes })
}

/// Read-only check whether the jj working copy has any unsnapshotted edits on disk.
pub(super) fn has_unsnapshotted_changes(repo_path: &Path, cancel: &Arc<AtomicBool>) -> bool {
    let Some(git_dir) = resolve_jj_git_dir(repo_path) else {
        return has_unsnapshotted_non_git(repo_path, cancel);
    };
    let Some(at_id) = commit_id_static(repo_path, "@", cancel) else {
        return false;
    };
    let at_git = jj_commit_to_git_ref(&at_id);
    let repo = resolve_git_repo_dirs(&git_dir);
    let Ok(scan) = scan_tracked_against_disk(&repo, repo_path, at_git, None, cancel) else {
        return false;
    };
    if !scan.writes.is_empty() || !scan.deletes.is_empty() {
        return true;
    }
    let Ok(temp) = TempGitEnv::new() else {
        return false;
    };
    if seed_temp_index(&repo, repo_path, &temp, at_git, cancel).is_err() {
        return false;
    }
    list_untracked_raw(&repo, repo_path, Some(&temp), true, cancel)
        .is_ok_and(|paths| !paths.is_empty())
}

fn has_unsnapshotted_non_git(repo_path: &Path, cancel: &Arc<AtomicBool>) -> bool {
    let Ok(out) = run_jj_cancellable(
        repo_path,
        &no_snapshot(&["--color=never", "file", "list", "-r", "@"]),
        Arc::clone(cancel),
    ) else {
        return false;
    };
    let tracked: HashSet<String> = out
        .stdout_lossy()
        .lines()
        .filter(|l| !l.is_empty())
        .map(|l| l.replace('\\', "/"))
        .collect();
    let snapshot_at = jj_tree_state_mtime(repo_path);
    let mut seen = HashSet::new();
    for entry in ignore::WalkBuilder::new(repo_path)
        .hidden(false)
        .require_git(false)
        .filter_entry(|e| {
            let name = e.file_name().to_string_lossy();
            if name == ".jj" || name == ".git" {
                return false;
            }
            !(e.file_type().is_some_and(|t| t.is_dir())
                && (e.path().join(".git").exists() || e.path().join(".jj").exists()))
        })
        .build()
        .flatten()
    {
        if !entry.file_type().is_some_and(|t| t.is_file() || t.is_symlink()) {
            continue;
        }
        let Ok(rel) = entry.path().strip_prefix(repo_path) else { continue };
        let key = rel.to_string_lossy().replace('\\', "/");
        if !tracked.contains(&key) {
            return true;
        }
        if snapshot_at.is_none_or(|ts| {
            entry.metadata().ok().and_then(|m| m.modified().ok()).is_none_or(|mt| mt >= ts)
        }) {
            return true;
        }
        seen.insert(key);
    }
    seen.len() != tracked.len()
}

fn commit_id_static(repo_path: &Path, rev: &str, cancel: &Arc<AtomicBool>) -> Option<String> {
    let args = no_snapshot(&[
        "--color=never", "log", "-r", rev, "--no-graph", "--limit", "1", "-T", "commit_id",
    ]);
    let out = run_jj_cancellable(repo_path, &args, Arc::clone(cancel)).ok()?;
    let id = out.stdout_lossy().trim().to_string();
    (!id.is_empty()).then_some(id)
}

fn jj_cli_diff(
    repo_path: &Path,
    from_rev: &str,
    to_rev: &str,
    cancel: &Arc<AtomicBool>,
) -> Result<Vec<u8>> {
    let args = [
        "--no-pager", "--color=never", "--quiet", "--ignore-working-copy", "--config",
        "diff.git.context=3", "diff", "--tool=:git", "--context", "3", "--from", from_rev, "--to",
        to_rev,
    ];
    let output = Cmd::new("jj")
        .in_dir(repo_path)
        .args(args)
        .retry(RetryPolicy::default().when(is_transient_error))
        .cancel(Arc::clone(cancel))
        .run()?;
    Ok(output.stdout)
}

fn diff_jj_to_working_tree(
    repo: &GitRepoDirs,
    work_tree: &Path,
    from_git: &str,
    at_git: &str,
    cancel: &Arc<AtomicBool>,
) -> Result<Vec<u8>> {
    let temp = TempGitEnv::new()?;
    let (scan_res, seed_res) = std::thread::scope(|scope| {
        let seed = scope.spawn(|| seed_temp_index(repo, work_tree, &temp, at_git, cancel));
        let scan = scan_tracked_against_disk(repo, work_tree, at_git, Some(&temp), cancel);
        let seed_outcome = match seed.join() {
            Ok(res) => res,
            Err(_) => Err(anyhow::anyhow!("seed_temp_index worker panicked")),
        };
        (scan, seed_outcome)
    });
    let mut scan = scan_res?;
    seed_res?;
    remove_paths_from_temp_index(repo, work_tree, &temp, &scan.deletes, at_git.len(), cancel)?;

    let untracked = list_untracked_raw(repo, work_tree, Some(&temp), true, cancel)?;
    for path in untracked {
        if let Some(write) = working_write_from_disk(work_tree, &path)? {
            scan.writes.push(write);
        }
    }

    if scan.writes.is_empty() && scan.deletes.is_empty() {
        return diff_trees(repo, None, from_git, at_git, cancel);
    }

    let tree_oid =
        write_tree_with_updates(repo, work_tree, &temp, &scan.writes, cfg!(unix), cancel)?;
    diff_trees(repo, Some(&temp.objects_dir), from_git, &tree_oid, cancel)
}

impl JjVcs {
    /// Resolve a jj revision to its git commit id, working-copy-agnostically.
    pub(super) fn commit_id_of(&self, rev: &str) -> Option<String> {
        commit_id_static(&self.repo_path, rev, &Arc::new(AtomicBool::new(false)))
    }

    /// Produce standard git unified diff bytes for the resolved jj comparison.
    pub(super) fn jj_unified_diff(&self, cancel: &Arc<AtomicBool>) -> Result<Vec<u8>> {
        let base_rev = self.base_rev();
        let (fork_point, stack_tip, orphaned) = resolve_fork_and_tips(
            &self.repo_path,
            &self.from_rev,
            self.head_rev.as_deref(),
            cancel,
        );
        let effective_from = match self.load_diff_base() {
            DiffBase::ForkPoint => fork_point.as_deref().unwrap_or(base_rev.as_ref()),
            DiffBase::TrunkTip => base_rev.as_ref(),
        };
        let effective_to = self
            .head_rev
            .as_deref()
            .or_else(|| stack_tip.as_ref().or(orphaned.as_ref()).map(|t| t.change_id.as_str()))
            .unwrap_or("@");
        let read_from_disk = self.head_rev.is_none() && effective_to == "@";

        if let Some(git_dir) = resolve_jj_git_dir(&self.repo_path) {
            let repo = resolve_git_repo_dirs(&git_dir);
            let (from_id, to_id) = std::thread::scope(|scope| {
                let to = scope.spawn(|| self.commit_id_of(effective_to));
                (self.commit_id_of(effective_from), joined(to))
            });
            if let (Some(from_id), Some(to_id)) = (from_id, to_id) {
                let from_git = jj_commit_to_git_ref(&from_id);
                let to_git = jj_commit_to_git_ref(&to_id);
                if read_from_disk {
                    return diff_jj_to_working_tree(
                        &repo, &self.repo_path, from_git, to_git, cancel,
                    );
                }
                return diff_trees(&repo, None, from_git, to_git, cancel);
            }
        }

        jj_cli_diff(&self.repo_path, effective_from, effective_to, cancel)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    fn jj(dir: &Path, args: &[&str]) -> bool {
        Command::new("jj").args(args).current_dir(dir).output().is_ok_and(|o| o.status.success())
    }

    fn unsnapshotted(repo: &Path) -> bool {
        has_unsnapshotted_changes(repo, &Arc::new(AtomicBool::new(false)))
    }

    fn write(repo: &Path, name: &str, body: &str) {
        let path = repo.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, body).unwrap();
    }

    /// A recorded jj repository, with a Git store (`git init`) or without (`debug init-simple`).
    fn recorded_repo(init: &[&str]) -> Option<(tempfile::TempDir, PathBuf)> {
        let tmp = tempfile::tempdir().unwrap();
        let args: Vec<&str> = init.iter().copied().chain(["repo"]).collect();
        if !jj(tmp.path(), &args) {
            return None;
        }
        let repo = tmp.path().join("repo");
        write(&repo, ".gitignore", "ignored\n");
        write(&repo, "a.txt", "aaa\n");
        write(&repo, "sub/b.txt", "bbb\n");
        write(&repo, " spaced ", "ccc\n");
        #[cfg(unix)]
        std::os::unix::fs::symlink("a.txt", repo.join("link")).unwrap();
        assert!(jj(&repo, &["status"]));
        Some((tmp, repo))
    }

    /// Nothing jj would leave out of a snapshot counts as an edit; each kind of edit does.
    fn every_edit_is_noticed(init: &[&str]) {
        let Some((_tmp, repo)) = recorded_repo(init) else { return };
        assert!(!unsnapshotted(&repo), "just recorded");
        write(&repo, "ignored", "x\n");
        write(&repo, "nested-git/.git/HEAD", "ref: refs/heads/main\n");
        write(&repo, "nested-git/f", "x\n");
        write(&repo, "nested-jj/.jj/marker", "x\n");
        write(&repo, "nested-jj/f", "x\n");
        assert!(!unsnapshotted(&repo), "ignored files and nested repositories");

        write(&repo, "new.txt", "new\n");
        assert!(unsnapshotted(&repo), "a new file");
        std::fs::remove_file(repo.join("new.txt")).unwrap();
        write(&repo, "a.txt", "changed\n");
        assert!(unsnapshotted(&repo), "a changed file");
        assert!(jj(&repo, &["status"]));
        assert!(!unsnapshotted(&repo), "recorded again");
        std::fs::remove_file(repo.join("sub/b.txt")).unwrap();
        assert!(unsnapshotted(&repo), "a deleted file");
    }

    #[test]
    fn edits_are_noticed_with_a_git_store() {
        every_edit_is_noticed(&["git", "init", "--colocate"]);
    }

    #[test]
    fn edits_are_noticed_without_a_git_store() {
        every_edit_is_noticed(&["debug", "init-simple"]);
    }

    /// Without a Git store there is no content to compare, so a file as new as jj's snapshot
    /// counts as edited.
    #[test]
    fn without_a_git_store_a_file_as_new_as_the_snapshot_counts_as_edited() {
        let Some((_tmp, repo)) = recorded_repo(&["debug", "init-simple"]) else { return };
        let snapshot_at = jj_tree_state_mtime(&repo).unwrap();
        let file = std::fs::File::options().write(true).open(repo.join("a.txt")).unwrap();
        file.set_modified(snapshot_at).unwrap();
        assert!(unsnapshotted(&repo));
    }

    #[test]
    fn a_repository_without_a_git_store_diffs_what_jj_recorded() {
        let Some((_tmp, repo)) = recorded_repo(&["debug", "init-simple"]) else { return };
        assert_eq!(resolve_jj_git_dir(&repo), None);
        assert!(jj(&repo, &["commit", "-m", "base"]));
        assert!(jj(&repo, &["bookmark", "create", "main", "-r", "@-"]));
        write(&repo, "a.txt", "recorded edit\n");
        assert!(jj(&repo, &["status"]));
        let patch = JjVcs::new(repo).unwrap().jj_unified_diff(&Arc::default()).unwrap();
        let patch = String::from_utf8(patch).unwrap();
        assert!(patch.contains("diff --git a/a.txt b/a.txt"), "{patch}");
        assert!(patch.contains("+recorded edit"), "{patch}");
    }
}
