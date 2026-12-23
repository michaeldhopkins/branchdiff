//! Shared git command execution and tree-diff plumbing for `--diff`.

#[cfg(unix)]
use std::ffi::OsStr;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use anyhow::{Context, Result};
use vcs_runner::{Cmd, RetryPolicy, is_transient_error};

/// Git's well-known SHA-1 for the empty tree (`git hash-object -t tree /dev/null`).
pub(crate) const EMPTY_TREE_HASH: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";

/// Config overrides passed before every `git` diff subcommand so user
/// diff/color/prefix/algorithm/whitespace/quoting/fsmonitor settings cannot
/// alter `--diff` output while still preserving repo `core.filemode` /
/// `core.symlinks` and user `safe.directory` / `core.excludesFile`.
pub(crate) const PRE_DIFF_ARGS: &[&str] = &[
    "--no-pager",
    "--no-optional-locks",
    "-c",
    "core.fsmonitor=false",
    "-c",
    "diff.external=",
    "-c",
    "diff.tool=",
    "-c",
    "color.diff=never",
    "-c",
    "color.ui=never",
    "-c",
    "diff.mnemonicPrefix=false",
    "-c",
    "diff.noprefix=false",
    "-c",
    "diff.srcPrefix=a/",
    "-c",
    "diff.dstPrefix=b/",
    "-c",
    "diff.algorithm=myers",
    "-c",
    "diff.renames=true",
    "-c",
    "diff.renameLimit=1000",
    "-c",
    "diff.context=3",
    "-c",
    "diff.interHunkContext=0",
    "-c",
    "diff.relative=false",
    "-c",
    "diff.suppressBlankEmpty=false",
    "-c",
    "diff.colorMoved=no",
    "-c",
    "diff.submodule=short",
    "-c",
    "diff.ignoreSubmodules=none",
    "-c",
    "diff.indentHeuristic=true",
    "-c",
    "core.quotePath=true",
    "-c",
    "core.autocrlf=false",
];

pub(crate) const DIFF_FLAGS: &[&str] = &[
    "diff",
    "--patch",
    "--binary",
    "--no-ext-diff",
    "--no-textconv",
    "--no-color",
    "--src-prefix=a/",
    "--dst-prefix=b/",
    "--diff-algorithm=myers",
    "-U3",
    "-M",
    "--no-relative",
    "--submodule=short",
    #[cfg(unix)]
    "-O/dev/null",
];

/// Resolved git metadata and object store paths (worktree-aware).
pub(crate) struct GitRepoDirs {
    pub(crate) git_dir: PathBuf,
    pub(crate) objects_dir: PathBuf,
}

/// Disposable temporary object store and index directory.
pub(crate) struct TempGitEnv {
    _dir: tempfile::TempDir,
    pub(crate) objects_dir: PathBuf,
    pub(crate) index_file: PathBuf,
}

impl TempGitEnv {
    pub(crate) fn new() -> Result<Self> {
        let dir = tempfile::tempdir().context("Failed to create temporary git directory")?;
        let objects_dir = dir.path().join("objects");
        std::fs::create_dir_all(&objects_dir)
            .context("Failed to create temporary git objects directory")?;
        let index_file = dir.path().join("index");
        Ok(Self { _dir: dir, objects_dir, index_file })
    }
}

pub(crate) fn or_empty_tree(git_ref: &str) -> &str {
    if git_ref.is_empty() { EMPTY_TREE_HASH } else { git_ref }
}

pub(crate) fn absolutize(base: &Path, path: &Path) -> PathBuf {
    if path.is_absolute() { path.to_path_buf() } else { base.join(path) }
}

#[cfg(unix)]
pub(crate) fn bytes_to_os_string(bytes: &[u8]) -> OsString {
    use std::os::unix::ffi::OsStrExt;
    OsStr::from_bytes(bytes).to_os_string()
}

#[cfg(unix)]
pub(crate) fn os_str_to_bytes(s: &OsStr) -> Vec<u8> {
    use std::os::unix::ffi::OsStrExt;
    s.as_bytes().to_vec()
}

#[cfg(not(unix))]
pub(crate) use super::non_unix::{bytes_to_os_string, os_str_to_bytes};

pub(crate) fn run_git_cmd(
    repo: &GitRepoDirs,
    work_tree: Option<&Path>,
    temp: Option<&TempGitEnv>,
    extra_objects: Option<&Path>,
    args: &[OsString],
    stdin_bytes: Option<Vec<u8>>,
    cancel: &Arc<AtomicBool>,
) -> Result<Vec<u8>> {
    let abs_git =
        work_tree.map_or_else(|| repo.git_dir.clone(), |wt| absolutize(wt, &repo.git_dir));
    let abs_obj =
        work_tree.map_or_else(|| repo.objects_dir.clone(), |wt| absolutize(wt, &repo.objects_dir));

    let mut cmd = Cmd::new("git")
        .in_dir(work_tree.unwrap_or(&abs_git))
        .env("GIT_OPTIONAL_LOCKS", "0")
        .arg("--git-dir")
        .arg(&abs_git);

    if let Some(wt) = work_tree {
        cmd = cmd.arg("--work-tree").arg(wt);
    }
    if let Some(t) = temp {
        cmd = cmd
            .env("GIT_INDEX_FILE", &t.index_file)
            .env("GIT_OBJECT_DIRECTORY", &t.objects_dir)
            .env("GIT_ALTERNATE_OBJECT_DIRECTORIES", &abs_obj);
    } else if let Some(extra) = extra_objects {
        let joined = std::env::join_paths([extra, abs_obj.as_path()])
            .unwrap_or_else(|_| extra.as_os_str().to_os_string());
        cmd = cmd.env("GIT_ALTERNATE_OBJECT_DIRECTORIES", joined);
    }
    if let Some(bytes) = stdin_bytes {
        cmd = cmd.stdin(bytes);
    }
    for arg in args {
        cmd = cmd.arg(arg);
    }

    let output = cmd
        .retry(RetryPolicy::default().when(is_transient_error))
        .cancel(Arc::clone(cancel))
        .run()?;
    Ok(output.stdout)
}

/// Produce a `git diff --binary` patch between two committed tree-ish refs.
pub(crate) fn diff_trees(
    repo: &GitRepoDirs,
    extra_objects: Option<&Path>,
    from_ref: &str,
    to_ref: &str,
    cancel: &Arc<AtomicBool>,
) -> Result<Vec<u8>> {
    let mut args: Vec<OsString> =
        PRE_DIFF_ARGS.iter().chain(DIFF_FLAGS.iter()).map(OsString::from).collect();
    args.push(OsString::from(or_empty_tree(from_ref)));
    args.push(OsString::from(or_empty_tree(to_ref)));
    args.push(OsString::from("--"));
    run_git_cmd(repo, None, None, extra_objects, &args, None, cancel)
        .context("git diff between trees failed")
}
