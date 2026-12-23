//! Standard git unified diff byte output (for `--diff` CLI and library API).

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use anyhow::{Context, Result};
use vcs_runner::{Cmd, RetryPolicy, is_transient_error};

use super::tree_build::{
    TreeEntry, WorkingKind, WorkingWrite, ls_tree_entries, write_tree_with_updates,
};
use super::worktree_patch::{
    DIFF_FLAGS, EMPTY_TREE_HASH, GitRepoDirs, PRE_DIFF_ARGS, TempGitEnv, absolutize,
    bytes_to_os_string, diff_trees, or_empty_tree, os_str_to_bytes, run_git_cmd,
};

fn resolve_git_repo_dirs(
    repo_path: &Path,
    cancel: &Arc<AtomicBool>,
) -> Result<(GitRepoDirs, PathBuf)> {
    let output = Cmd::new("git")
        .in_dir(repo_path)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .args([
            "--no-pager", "--no-optional-locks", "-c", "core.fsmonitor=false", "rev-parse",
            "--git-dir", "--git-path", "objects", "--git-path", "index",
        ])
        .retry(RetryPolicy::default().when(is_transient_error))
        .cancel(Arc::clone(cancel))
        .run()
        .context("Failed to locate .git directory")?;
    let raw = output.stdout_lossy();
    let mut lines = raw.lines();
    let git_dir_raw = lines.next().context("missing --git-dir line")?.trim();
    let objects_raw = lines.next().context("missing --git-path objects line")?.trim();
    let index_raw = lines.next().context("missing --git-path index line")?.trim();
    let repo = GitRepoDirs {
        git_dir: absolutize(repo_path, Path::new(git_dir_raw)),
        objects_dir: absolutize(repo_path, Path::new(objects_raw)),
    };
    Ok((repo, absolutize(repo_path, Path::new(index_raw))))
}

fn read_core_filemode(repo: &GitRepoDirs, work_tree: &Path, cancel: &Arc<AtomicBool>) -> bool {
    let args: Vec<OsString> = [
        "--no-pager", "--no-optional-locks", "-c", "core.fsmonitor=false", "config", "--bool",
        "core.filemode",
    ]
    .into_iter()
    .map(OsString::from)
    .collect();
    match run_git_cmd(repo, Some(work_tree), None, None, &args, None, cancel) {
        Ok(out) => out.trim_ascii() != b"false",
        Err(_) => cfg!(unix),
    }
}

pub(crate) fn is_vcs_internal(path: &[u8], exclude_jj: bool) -> bool {
    path == b".git"
        || path.starts_with(b".git/")
        || (exclude_jj && (path == b".jj" || path.starts_with(b".jj/")))
}

/// jj leaves a directory that is a repository of its own out of the working copy. Git only
/// does so for a Git repository it can read, so a nested jj repository's store would show up.
fn is_in_nested_repo(work_tree: &Path, path: &Path) -> bool {
    path.ancestors().skip(1).take_while(|dir| !dir.as_os_str().is_empty()).any(|dir| {
        let dir = work_tree.join(dir);
        dir.join(".jj").exists() || dir.join(".git").exists()
    })
}

pub(crate) fn list_untracked_raw(
    repo: &GitRepoDirs,
    work_tree: &Path,
    temp: Option<&TempGitEnv>,
    exclude_jj: bool,
    cancel: &Arc<AtomicBool>,
) -> Result<Vec<Vec<u8>>> {
    let mut args: Vec<OsString> = [
        "--no-pager", "--no-optional-locks", "-c", "core.fsmonitor=false", "-c",
        "core.quotePath=true", "ls-files", "--others", "--exclude-standard", "-z",
    ]
    .into_iter()
    .map(OsString::from)
    .collect();
    if exclude_jj {
        args.push(OsString::from("--exclude=/.jj"));
        args.push(OsString::from("--exclude=/.git"));
    }

    let stdout = run_git_cmd(repo, Some(work_tree), temp, None, &args, None, cancel)
        .context("Failed to enumerate untracked files")?;

    let mut paths = Vec::new();
    for entry in stdout.split(|&b| b == 0).filter(|entry| !entry.is_empty()) {
        if is_vcs_internal(entry, exclude_jj) {
            continue;
        }
        let os = bytes_to_os_string(entry);
        // Symlinks to directories are valid git link entries (is_dir() is false).
        if std::fs::symlink_metadata(work_tree.join(&os)).is_ok_and(|m| m.is_dir()) {
            continue;
        }
        if exclude_jj && is_in_nested_repo(work_tree, Path::new(&os)) {
            continue;
        }
        paths.push(entry.to_vec());
    }
    Ok(paths)
}

pub(crate) fn working_write_from_disk(
    work_tree: &Path,
    rel_path: &[u8],
) -> Result<Option<WorkingWrite>> {
    let full = work_tree.join(bytes_to_os_string(rel_path));
    let meta = match std::fs::symlink_metadata(&full) {
        Ok(m) => m,
        Err(_) => return Ok(None),
    };
    if meta.file_type().is_symlink() {
        let target = std::fs::read_link(&full)
            .with_context(|| format!("Failed to read symlink {}", full.display()))?;
        return Ok(Some(WorkingWrite {
            rel_path: rel_path.to_vec(),
            kind: WorkingKind::Symlink { target: os_str_to_bytes(target.as_os_str()) },
        }));
    }
    if meta.is_file() {
        return Ok(Some(WorkingWrite {
            rel_path: rel_path.to_vec(),
            kind: WorkingKind::Regular { executable: is_executable(&meta), oid: None },
        }));
    }
    Ok(None)
}

#[cfg(unix)]
pub(crate) fn is_executable(meta: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    (meta.permissions().mode() & 0o111) != 0
}

#[cfg(not(unix))]
pub(crate) use super::non_unix::is_executable;

/// Copy the real index into `temp` and list `entries` in the copy, so that `git diff` reads
/// their files from disk. The copy keeps the original's modification time: Git compares it
/// with a file's to decide whether an unchanged timestamp can be trusted.
fn index_with_entries(
    repo: &GitRepoDirs,
    index: &Path,
    work_tree: &Path,
    temp: &TempGitEnv,
    entries: &[(&[u8], &TreeEntry)],
    cancel: &Arc<AtomicBool>,
) -> Result<()> {
    if index.exists() {
        std::fs::copy(index, &temp.index_file).context("Failed to copy the index")?;
        let modified = std::fs::metadata(index)?.modified()?;
        std::fs::File::options().write(true).open(&temp.index_file)?.set_modified(modified)?;
    }
    let mut stdin = Vec::new();
    for (path, entry) in entries {
        stdin.extend_from_slice(format!("{:o} ", entry.mode).as_bytes());
        stdin.extend_from_slice(&entry.oid);
        stdin.push(b'\t');
        stdin.extend_from_slice(path);
        stdin.push(b'\0');
    }
    let args: Vec<OsString> = [
        "--no-pager", "--no-optional-locks", "-c", "core.fsmonitor=false", "update-index", "-z",
        "--index-info",
    ]
    .into_iter()
    .map(OsString::from)
    .collect();
    run_git_cmd(repo, Some(work_tree), Some(temp), None, &args, Some(stdin), cancel)
        .context("Failed to add files to the temporary index")?;
    Ok(())
}

fn diff_tracked_to_worktree(
    repo: &GitRepoDirs,
    work_tree: &Path,
    temp: Option<&TempGitEnv>,
    base_ref: &str,
    cancel: &Arc<AtomicBool>,
) -> Result<Vec<u8>> {
    let mut args: Vec<OsString> =
        PRE_DIFF_ARGS.iter().chain(DIFF_FLAGS.iter()).map(OsString::from).collect();
    args.push(OsString::from(or_empty_tree(base_ref)));
    args.push(OsString::from("--"));
    run_git_cmd(repo, Some(work_tree), temp, None, &args, None, cancel)
        .context("git diff against working tree failed")
}

/// Produce standard git unified diff bytes for the configured `GitVcs` range.
pub(super) fn git_unified_diff(vcs: &super::GitVcs, cancel: &Arc<AtomicBool>) -> Result<Vec<u8>> {
    let head_ref = vcs.head_ref();
    let merge_base = super::commands::get_merge_base_preferring_origin_for(
        &vcs.repo_path, &vcs.base_branch, head_ref,
    )
    .unwrap_or_default();
    let (repo, index) = resolve_git_repo_dirs(&vcs.repo_path, cancel)?;

    if let Some((target_ref, _)) = &vcs.head_target {
        return diff_trees(&repo, None, &merge_base, target_ref, cancel);
    }

    let untracked = list_untracked_raw(&repo, &vcs.repo_path, None, false, cancel)?;
    if untracked.is_empty() {
        return diff_tracked_to_worktree(&repo, &vcs.repo_path, None, &merge_base, cancel);
    }

    // A file in `merge_base` that the index no longer lists (`git rm --cached`, or deleted
    // and written again) would read as deleted while it is still on disk.
    let base = ls_tree_entries(&repo, &merge_base, cancel)?;
    let mut dropped = Vec::new();
    let mut writes = Vec::new();
    for path in &untracked {
        if let Some(entry) = base.get(path) {
            dropped.push((path.as_slice(), entry));
        } else if let Some(write) = working_write_from_disk(&vcs.repo_path, path)? {
            writes.push(write);
        }
    }

    let temp = TempGitEnv::new()?;
    let mut with_dropped = None;
    if !dropped.is_empty() {
        index_with_entries(&repo, &index, &vcs.repo_path, &temp, &dropped, cancel)?;
        with_dropped = Some(&temp);
    }
    let mut out =
        diff_tracked_to_worktree(&repo, &vcs.repo_path, with_dropped, &merge_base, cancel)?;
    if writes.is_empty() {
        return Ok(out);
    }

    let respect_filemode = read_core_filemode(&repo, &vcs.repo_path, cancel);
    let temp = TempGitEnv::new()?;
    let tree_oid =
        write_tree_with_updates(&repo, &vcs.repo_path, &temp, &writes, respect_filemode, cancel)?;
    let untracked_patch =
        diff_trees(&repo, Some(&temp.objects_dir), EMPTY_TREE_HASH, &tree_oid, cancel)?;
    out.extend_from_slice(&untracked_patch);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vcs_internal_filter_handles_non_utf8_paths() {
        assert!(is_vcs_internal(b".git", false));
        assert!(is_vcs_internal(b".git/config", false));
        assert!(!is_vcs_internal(b".gitignore", false));
        assert!(!is_vcs_internal(b".jj/op_store", false));
        assert!(is_vcs_internal(b".jj", true));
        assert!(is_vcs_internal(b".jj/op_store", true));
        assert!(!is_vcs_internal(b".jj_keep", true));
        assert!(!is_vcs_internal(b"dir/\xff\xfe.bin", true));
    }

    #[cfg(unix)]
    #[test]
    fn bytes_to_os_string_preserves_raw_non_utf8_bytes() {
        use std::os::unix::ffi::OsStrExt;
        let raw = b"sub/non_\xff_\xfe_utf8.bin";
        let converted = bytes_to_os_string(raw);
        assert_eq!(converted.as_bytes(), raw);
    }

    #[test]
    fn a_cancelled_diff_returns_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let cancel = Arc::new(AtomicBool::new(true));
        let error = resolve_git_repo_dirs(dir.path(), &cancel).err().expect("cancelled");
        assert!(format!("{error:#}").contains("cancelled"), "{error:#}");
    }
}
