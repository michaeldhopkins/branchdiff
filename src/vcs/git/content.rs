//! File content and binary-file queries for the git backend.

use std::collections::{HashMap, HashSet};
use std::io::{BufReader, BufWriter, Cursor, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::Result;
use vcs_runner::{Cmd, is_transient_error as vcs_is_transient, run_git, run_git_with_retry};

use super::parse::{
    parse_numstat_binaries, read_cat_file_batch, read_cat_file_batch_with_modes,
    read_cat_file_tree_modes, split_parent_and_name, verify_cat_file_commit_header,
};

/// Get file content at a specific ref (commit, branch, or index).
/// Use `:path` for staged content (index).
pub(super) fn get_file_at_ref(
    repo_path: &Path,
    file_path: &str,
    git_ref: &str,
) -> Result<Option<String>> {
    let ref_path =
        if git_ref.is_empty() { format!(":{file_path}") } else { format!("{git_ref}:{file_path}") };

    match run_git_with_retry(repo_path, &["show", &ref_path], vcs_is_transient) {
        Ok(output) => Ok(Some(output.stdout_lossy().into_owned())),
        Err(e) if e.is_non_zero_exit() => Ok(None),
        Err(e) => Err(e.into()),
    }
}

/// Fetch content of multiple files at a given ref using `git cat-file --batch`.
///
/// Spawns a single `git cat-file --batch` process rather than N `git show` calls.
/// For index (staged) content, pass an empty string as `git_ref`.
/// Returns a map from file path to content for files that exist at the ref.
pub(super) fn batch_file_contents(
    repo_path: &Path,
    file_paths: &[&str],
    git_ref: &str,
) -> HashMap<String, String> {
    if file_paths.is_empty() {
        return HashMap::new();
    }

    let mut child = match Command::new("git")
        .args(["cat-file", "--batch"])
        .current_dir(repo_path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(child) => child,
        Err(_) => return HashMap::new(),
    };

    let child_stdin = child.stdin.take().expect("stdin was piped");
    let child_stdout = child.stdout.take().expect("stdout was piped");

    let specs: Vec<String> = file_paths
        .iter()
        .map(
            |path| {
                if git_ref.is_empty() { format!(":{path}") } else { format!("{git_ref}:{path}") }
            },
        )
        .collect();

    let writer_handle = std::thread::spawn(move || {
        let mut writer = BufWriter::new(child_stdin);
        for spec in &specs {
            let _ = writeln!(writer, "{spec}");
        }
        let _ = writer.flush();
    });

    let results = read_cat_file_batch(&mut BufReader::new(child_stdout), file_paths);

    let _ = writer_handle.join();
    let _ = child.wait();

    results
}

/// Fetch content of multiple files at a committed git object via one
/// `git --git-dir <git_dir> cat-file --batch` call, respecting `cancel`.
///
/// Streams the commit header (verifying the commit exists and discovering the
/// hash length), each unique parent directory's raw tree object (for entry
/// modes), and each requested path's object, then resolves each path through
/// [`super::parse::historical_content_for_mode`]. Returns `None` on
/// cancellation, invalid path shape, spawn/exit failure, missing or non-commit
/// `git_commit`, or truncated/malformed output.
pub(crate) fn batch_commit_file_contents(
    git_dir: &Path,
    file_paths: &[&str],
    git_commit: &str,
    cancel: &Arc<AtomicBool>,
) -> Option<HashMap<String, String>> {
    if cancel.load(Ordering::Relaxed) {
        return None;
    }
    if file_paths.is_empty() {
        return Some(HashMap::new());
    }

    let mut parent_index: HashMap<&str, usize> = HashMap::new();
    let mut parent_groups: Vec<(&str, HashMap<&[u8], &str>)> = Vec::new();
    for &path in file_paths {
        let (parent, name) = split_parent_and_name(path)?;
        let idx = match parent_index.get(parent) {
            Some(&i) => i,
            None => {
                let i = parent_groups.len();
                parent_index.insert(parent, i);
                parent_groups.push((parent, HashMap::new()));
                i
            }
        };
        parent_groups[idx].1.insert(name.as_bytes(), path);
    }

    let mut stdin_bytes = Vec::with_capacity(
        git_commit.len()
            + 1
            + parent_groups.iter().map(|(d, _)| git_commit.len() + d.len() + 8).sum::<usize>()
            + file_paths.iter().map(|p| git_commit.len() + p.len() + 2).sum::<usize>(),
    );
    stdin_bytes.extend_from_slice(git_commit.as_bytes());
    stdin_bytes.push(b'\n');
    for (parent_dir, _) in &parent_groups {
        stdin_bytes.extend_from_slice(git_commit.as_bytes());
        if parent_dir.is_empty() {
            stdin_bytes.extend_from_slice(b"^{tree}\n");
        } else {
            stdin_bytes.push(b':');
            stdin_bytes.extend_from_slice(parent_dir.as_bytes());
            stdin_bytes.push(b'\n');
        }
    }
    for path in file_paths {
        stdin_bytes.extend_from_slice(git_commit.as_bytes());
        stdin_bytes.push(b':');
        stdin_bytes.extend_from_slice(path.as_bytes());
        stdin_bytes.push(b'\n');
    }

    let output = Cmd::new("git")
        .in_dir(git_dir)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .arg("--git-dir")
        .arg(git_dir)
        .args(["cat-file", "--batch"])
        .stdin(stdin_bytes)
        .cancel(Arc::clone(cancel))
        .run()
        .ok()?;

    let mut cursor = Cursor::new(output.stdout.as_slice());
    let oid_byte_len = verify_cat_file_commit_header(&mut cursor)?;
    let modes = read_cat_file_tree_modes(&mut cursor, &parent_groups, oid_byte_len)?;
    read_cat_file_batch_with_modes(&mut cursor, file_paths, &modes)
}

/// Get working tree file content.
pub(super) fn get_working_tree_file(repo_path: &Path, file_path: &str) -> Result<Option<String>> {
    crate::vcs::shared::read_working_file(repo_path, file_path)
}

/// Get file content as raw bytes at a specific ref (for binary files like images).
/// Use `:path` for staged content (index).
pub fn get_file_bytes_at_ref(
    repo_path: &Path,
    file_path: &str,
    git_ref: &str,
) -> Result<Option<Vec<u8>>> {
    let ref_path =
        if git_ref.is_empty() { format!(":{file_path}") } else { format!("{git_ref}:{file_path}") };

    match run_git_with_retry(repo_path, &["show", &ref_path], vcs_is_transient) {
        Ok(output) => Ok(Some(output.stdout)),
        Err(e) if e.is_non_zero_exit() => Ok(None),
        Err(e) => Err(e.into()),
    }
}

/// Get working tree file content as raw bytes (for binary files like images).
pub fn get_working_tree_bytes(repo_path: &Path, file_path: &str) -> Result<Option<Vec<u8>>> {
    crate::vcs::shared::read_working_file_bytes(repo_path, file_path)
}

/// Check if a file is binary (single file check - prefer `get_binary_files` for batch operations).
pub fn is_binary_file(repo_path: &Path, file_path: &str) -> bool {
    run_git(repo_path, &["diff", "--numstat", "--", file_path])
        .map(|o| o.stdout_lossy().starts_with("-\t-\t"))
        .unwrap_or(false)
}

/// Git's well-known SHA-1 for the empty tree (`git hash-object -t tree /dev/null`).
const EMPTY_TREE_HASH: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";

fn or_empty_tree(git_ref: &str) -> &str {
    if git_ref.is_empty() { EMPTY_TREE_HASH } else { git_ref }
}

/// Check if a file is binary between two committed refs.
pub fn is_binary_file_between(
    repo_path: &Path,
    file_path: &str,
    from_ref: &str,
    to_ref: &str,
) -> bool {
    let base_ref = or_empty_tree(from_ref);
    run_git(repo_path, &["diff", "--numstat", base_ref, to_ref, "--", file_path])
        .map(|o| o.stdout_lossy().starts_with("-\t-\t"))
        .unwrap_or(false)
}

/// Get all binary files in the diff between `merge_base` and working tree.
pub fn get_binary_files(repo_path: &Path, merge_base: &str) -> HashSet<String> {
    let base_ref = or_empty_tree(merge_base);

    run_git(repo_path, &["diff", "--numstat", base_ref])
        .map(|output| parse_numstat_binaries(&output.stdout_lossy()))
        .unwrap_or_default()
}

/// Get all binary files in the diff between `merge_base` and `to_ref`.
pub fn get_binary_files_between(
    repo_path: &Path,
    merge_base: &str,
    to_ref: &str,
) -> HashSet<String> {
    let base_ref = or_empty_tree(merge_base);
    run_git(repo_path, &["diff", "--numstat", base_ref, to_ref])
        .map(|output| parse_numstat_binaries(&output.stdout_lossy()))
        .unwrap_or_default()
}
