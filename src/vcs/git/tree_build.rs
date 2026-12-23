//! Temporary git tree construction for `--diff` without running `git add` or filters.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use anyhow::{Context, Result};

use super::worktree_patch::{EMPTY_TREE_HASH, GitRepoDirs, TempGitEnv, or_empty_tree, run_git_cmd};

pub(crate) enum WorkingKind {
    Regular { executable: bool, oid: Option<Vec<u8>> },
    Symlink { target: Vec<u8> },
}

pub(crate) struct WorkingWrite {
    pub(crate) rel_path: Vec<u8>,
    pub(crate) kind: WorkingKind,
}

pub(crate) struct TreeEntry {
    pub(crate) mode: u32,
    pub(crate) oid: Vec<u8>,
}

/// The files and symlinks of `tree_ref`, by path. Submodules are left out.
pub(crate) fn ls_tree_entries(
    repo: &GitRepoDirs,
    tree_ref: &str,
    cancel: &Arc<AtomicBool>,
) -> Result<BTreeMap<Vec<u8>, TreeEntry>> {
    let mut tracked = BTreeMap::new();
    let resolved = or_empty_tree(tree_ref);
    if resolved == EMPTY_TREE_HASH {
        return Ok(tracked);
    }

    let args: Vec<OsString> = [
        "--no-pager", "--no-optional-locks", "-c", "core.fsmonitor=false", "ls-tree", "-r", "-z",
        resolved,
    ]
    .into_iter()
    .map(OsString::from)
    .collect();
    let stdout =
        run_git_cmd(repo, None, None, None, &args, None, cancel).context("git ls-tree failed")?;

    for record in stdout.split(|&b| b == 0) {
        let Some(tab) = record.iter().position(|&b| b == b'\t') else { continue };
        let header = std::str::from_utf8(&record[..tab]).unwrap_or("");
        let mut parts = header.split_whitespace();
        let (Some(mode_str), Some("blob"), Some(oid_str)) =
            (parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        let Ok(mode) = u32::from_str_radix(mode_str, 8) else { continue };
        let entry = TreeEntry { mode, oid: oid_str.as_bytes().to_vec() };
        tracked.insert(record[tab + 1..].to_vec(), entry);
    }
    Ok(tracked)
}

/// Format a path line for Git's line-based input, C-quoted with every byte in octal. Git
/// reads any byte that way, so no name needs a case of its own.
fn append_stdin_path(buf: &mut Vec<u8>, path: &[u8]) {
    buf.push(b'"');
    for &b in path {
        let octal = [b >> 6, (b >> 3) & 7, b & 7].map(|digit| b'0' + digit);
        buf.push(b'\\');
        buf.extend_from_slice(&octal);
    }
    buf.extend_from_slice(b"\"\n");
}

/// The blob ids symlinks with these targets would have, from one `git` run.
pub(crate) fn hash_link_targets(
    repo: &GitRepoDirs,
    targets: &[&[u8]],
    cancel: &Arc<AtomicBool>,
) -> Result<Vec<Vec<u8>>> {
    if targets.is_empty() {
        return Ok(Vec::new());
    }
    let dir = tempfile::tempdir().context("Failed to create a directory for link targets")?;
    let names: Vec<String> = (0..targets.len()).map(|index| index.to_string()).collect();
    for (name, target) in names.iter().zip(targets) {
        std::fs::write(dir.path().join(name), target).context("Failed to write a link target")?;
    }
    let names: Vec<&[u8]> = names.iter().map(String::as_bytes).collect();
    hash_regular_paths(repo, dir.path(), &names, None, cancel)
}

/// Hash working-tree regular files with `git hash-object --no-filters --stdin-paths`.
pub(crate) fn hash_regular_paths(
    repo: &GitRepoDirs,
    work_tree: &Path,
    paths: &[&[u8]],
    write_into: Option<&TempGitEnv>,
    cancel: &Arc<AtomicBool>,
) -> Result<Vec<Vec<u8>>> {
    if paths.is_empty() {
        return Ok(Vec::new());
    }
    let mut stdin = Vec::with_capacity(paths.len() * 32);
    for p in paths {
        append_stdin_path(&mut stdin, p);
    }
    let mut args: Vec<OsString> = [
        "--no-pager", "--no-optional-locks", "-c", "core.fsmonitor=false", "-c",
        "core.autocrlf=false", "hash-object", "--no-filters", "--stdin-paths",
    ]
    .into_iter()
    .map(OsString::from)
    .collect();
    if write_into.is_some() {
        args.push(OsString::from("-w"));
    }
    let stdout = run_git_cmd(repo, Some(work_tree), write_into, None, &args, Some(stdin), cancel)
        .context("git hash-object --stdin-paths failed")?;
    let oids: Vec<Vec<u8>> = stdout
        .split(|&b| b == b'\n')
        .map(|l| l.strip_suffix(b"\r").unwrap_or(l))
        .filter(|l| !l.is_empty())
        .map(Vec::from)
        .collect();
    anyhow::ensure!(
        oids.len() == paths.len(),
        "git hash-object returned {} OIDs for {} paths",
        oids.len(),
        paths.len()
    );
    Ok(oids)
}

pub(crate) fn hash_blob_bytes(
    repo: &GitRepoDirs,
    bytes: &[u8],
    write_into: Option<&TempGitEnv>,
    cancel: &Arc<AtomicBool>,
) -> Result<Vec<u8>> {
    let mut args: Vec<OsString> = [
        "--no-pager", "--no-optional-locks", "-c", "core.fsmonitor=false", "-c",
        "core.autocrlf=false", "hash-object", "--no-filters", "--stdin",
    ]
    .into_iter()
    .map(OsString::from)
    .collect();
    if write_into.is_some() {
        args.push(OsString::from("-w"));
    }
    let stdout = run_git_cmd(repo, None, write_into, None, &args, Some(bytes.to_vec()), cancel)
        .context("git hash-object --stdin failed")?;
    Ok(stdout.trim_ascii().to_vec())
}

pub(crate) fn seed_temp_index(
    repo: &GitRepoDirs,
    work_tree: &Path,
    temp: &TempGitEnv,
    tree_ref: &str,
    cancel: &Arc<AtomicBool>,
) -> Result<()> {
    let resolved = or_empty_tree(tree_ref);
    if resolved == EMPTY_TREE_HASH {
        return Ok(());
    }
    let args: Vec<OsString> =
        ["--no-pager", "--no-optional-locks", "-c", "core.fsmonitor=false", "read-tree", resolved]
            .into_iter()
            .map(OsString::from)
            .collect();
    run_git_cmd(repo, Some(work_tree), Some(temp), None, &args, None, cancel)
        .context("Failed to seed temporary index from tree")?;
    Ok(())
}

pub(crate) fn remove_paths_from_temp_index(
    repo: &GitRepoDirs,
    work_tree: &Path,
    temp: &TempGitEnv,
    deletes: &[Vec<u8>],
    oid_len: usize,
    cancel: &Arc<AtomicBool>,
) -> Result<()> {
    if deletes.is_empty() {
        return Ok(());
    }
    let zeros = "0".repeat(oid_len.max(40));
    let mut stdin = Vec::with_capacity(deletes.len() * 64);
    for path in deletes {
        stdin.extend_from_slice(b"0 ");
        stdin.extend_from_slice(zeros.as_bytes());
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
        .context("Failed to remove deleted paths from temporary index")?;
    Ok(())
}

pub(crate) fn write_tree_with_updates(
    repo: &GitRepoDirs,
    work_tree: &Path,
    temp: &TempGitEnv,
    writes: &[WorkingWrite],
    respect_filemode: bool,
    cancel: &Arc<AtomicBool>,
) -> Result<String> {
    if !writes.is_empty() {
        let regular_paths: Vec<&[u8]> = writes
            .iter()
            .filter_map(|w| match &w.kind {
                WorkingKind::Regular { oid: None, .. } => Some(w.rel_path.as_slice()),
                _ => None,
            })
            .collect();
        let regular_oids = hash_regular_paths(repo, work_tree, &regular_paths, Some(temp), cancel)?;
        let mut reg_iter = regular_oids.into_iter();

        let mut stdin = Vec::with_capacity(writes.len() * 80);
        for w in writes {
            let (mode, oid) = match &w.kind {
                WorkingKind::Regular { executable, oid } => {
                    let mode = if respect_filemode && *executable { "100755" } else { "100644" };
                    let oid = match oid {
                        Some(known) => known.clone(),
                        None => reg_iter.next().context("missing regular OID")?,
                    };
                    (mode, oid)
                }
                WorkingKind::Symlink { target } => {
                    let oid = hash_blob_bytes(repo, target, Some(temp), cancel)?;
                    ("120000", oid)
                }
            };
            stdin.extend_from_slice(mode.as_bytes());
            stdin.push(b' ');
            stdin.extend_from_slice(&oid);
            stdin.push(b'\t');
            stdin.extend_from_slice(&w.rel_path);
            stdin.push(b'\0');
        }

        let update_args: Vec<OsString> = [
            "--no-pager", "--no-optional-locks", "-c", "core.fsmonitor=false", "update-index",
            "-z", "--index-info",
        ]
        .into_iter()
        .map(OsString::from)
        .collect();
        run_git_cmd(repo, Some(work_tree), Some(temp), None, &update_args, Some(stdin), cancel)
            .context("Failed to update temporary index")?;
    }

    let write_args: Vec<OsString> =
        ["--no-pager", "--no-optional-locks", "-c", "core.fsmonitor=false", "write-tree"]
            .into_iter()
            .map(OsString::from)
            .collect();
    let stdout = run_git_cmd(repo, Some(work_tree), Some(temp), None, &write_args, None, cancel)
        .context("git write-tree failed")?;
    Ok(String::from_utf8_lossy(&stdout).trim().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    use std::process::Command;

    fn init_repo() -> (tempfile::TempDir, GitRepoDirs) {
        let dir = tempfile::tempdir().unwrap();
        let status = Command::new("git").args(["init", "-q"]).current_dir(dir.path()).status();
        assert!(status.unwrap().success());
        let git_dir = dir.path().join(".git");
        let repo = GitRepoDirs { objects_dir: git_dir.join("objects"), git_dir };
        (dir, repo)
    }

    /// The names Git stores after reading these as quoted paths.
    fn names_git_reads(names: &[Vec<u8>]) -> Vec<Vec<u8>> {
        let (dir, repo) = init_repo();
        let cancel = Arc::new(AtomicBool::new(false));
        let mut stdin = Vec::new();
        for name in names {
            stdin.extend_from_slice(b"100644 e69de29bb2d1d6434b8b29ae775ad8c2e48c5391\t");
            append_stdin_path(&mut stdin, name);
        }
        let update: Vec<OsString> =
            ["update-index", "--add", "--index-info"].map(OsString::from).to_vec();
        run_git_cmd(&repo, Some(dir.path()), None, None, &update, Some(stdin), &cancel).unwrap();
        let list: Vec<OsString> = ["ls-files", "-z"].map(OsString::from).to_vec();
        let out = run_git_cmd(&repo, Some(dir.path()), None, None, &list, None, &cancel).unwrap();
        out.split(|&b| b == 0).filter(|name| !name.is_empty()).map(Vec::from).collect()
    }

    proptest! {
        #![proptest_config(ProptestConfig { cases: 32, failure_persistence: None, .. ProptestConfig::default() })]

        // Bytes that are not UTF-8 included: the index holds names no file system here would.
        #[test]
        fn git_reads_back_the_bytes_of_a_quoted_path(
            tails in prop::collection::vec(
                prop::collection::vec((1u8..=255).prop_filter("separator", |b| *b != b'/'), 0..24),
                1..8,
            ),
        ) {
            let mut names: Vec<Vec<u8>> = tails
                .into_iter()
                .enumerate()
                .map(|(index, tail)| [format!("n{index}-").into_bytes(), tail].concat())
                .collect();
            names.sort();
            prop_assert_eq!(names_git_reads(&names), names);
        }
    }

    #[cfg(unix)]
    #[test]
    fn files_and_links_with_awkward_names_hash_like_their_contents() {
        let (dir, repo) = init_repo();
        let cancel = Arc::new(AtomicBool::new(false));
        let names = [
            "\"quoted\"", "back\\slash", "line\nbreak", "return\r", "tab\t", "bell\u{7}",
            "caf\u{e9}", " spaces ", "~tilde", "del\u{7f}",
        ];
        for name in names {
            std::fs::write(dir.path().join(name), format!("content of {name:?}")).unwrap();
        }
        let paths: Vec<&[u8]> = names.iter().map(|name| name.as_bytes()).collect();
        let oids = hash_regular_paths(&repo, dir.path(), &paths, None, &cancel).unwrap();
        for (name, oid) in names.iter().zip(oids) {
            let content = format!("content of {name:?}");
            let expected = hash_blob_bytes(&repo, content.as_bytes(), None, &cancel).unwrap();
            assert_eq!(oid, expected, "{name:?}");
        }

        let targets: [&[u8]; 3] = [b"a", b"../b c", b"\xff\n"];
        let oids = hash_link_targets(&repo, &targets, &cancel).unwrap();
        for (target, oid) in targets.iter().zip(oids) {
            assert_eq!(oid, hash_blob_bytes(&repo, target, None, &cancel).unwrap());
        }
    }
}
