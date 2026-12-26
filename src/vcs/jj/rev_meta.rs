//! Single-call jj revision metadata and commit-status resolution.
//!
//! Fetches labels, commit SHA, conflict status, and single-parent SHA together
//! so batched git blob reads avoid extra `jj log` subprocesses.

use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use vcs_runner::run_jj_cancellable;

use crate::vcs::StackPosition;

use super::batch::{FileReadTarget, JjBatchContents, PrefetchTargets, read_file_revisions};
use super::no_snapshot;
use super::parse::{ChangedFile, parse_rev_metadata};
use super::stack::{StackTip, compute_stack_position, joined};

const REV_FULL_META_TEMPLATE: &str = concat!(
    r#"bookmarks ++ "\0" ++ change_id.short(12) ++ "\0" ++ change_id.shortest(4)"#,
    r#" ++ "\0" ++ commit_id ++ "\0" ++ conflict"#,
    r#" ++ "\0" ++ parents.map(|p| p.commit_id() ++ ":" ++ p.conflict()).join(",")"#,
    r#" ++ "\n""#,
);

const COMMIT_STATUS_TEMPLATE: &str = r#"commit_id ++ "\t" ++ conflict ++ "\n""#;

/// Resolution of a jj revset to a git commit object for batch reading.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum ResolvedCommit {
    /// A single non-conflicted git commit SHA.
    Commit(String),
    /// jj's root commit, an empty revset, or a multi-commit revset (such as
    /// `(@)-` on a merge commit) where `jj file show` always fails.
    Empty,
    /// Conflicted commit or jj lookup error: fall back to `jj file show`.
    Fallback,
}

/// Revision labels plus commit and single-parent SHAs from one `jj log` call.
#[derive(Debug, Clone)]
pub(super) struct RevMeta {
    pub(super) change_id: String,
    pub(super) label: String,
    pub(super) commit: ResolvedCommit,
    pub(super) single_parent: ResolvedCommit,
}

/// Fetch revision labels, commit SHA, conflict status, and single-parent SHA in
/// one `jj log` call.
pub(super) fn rev_full_metadata(repo_path: &Path, rev: &str, cancel: &Arc<AtomicBool>) -> RevMeta {
    let args = no_snapshot(&[
        "--color=never", "log", "-r", rev, "-T", REV_FULL_META_TEMPLATE, "--no-graph", "--limit",
        "2",
    ]);
    match run_jj_cancellable(repo_path, &args, Arc::clone(cancel)) {
        Ok(output) => parse_rev_full_meta(&output.stdout_lossy(), rev),
        Err(_) => RevMeta {
            change_id: rev.to_string(),
            label: rev.to_string(),
            commit: ResolvedCommit::Fallback,
            single_parent: ResolvedCommit::Fallback,
        },
    }
}

/// Resolve a revset to its commit SHA + [`ResolvedCommit`] in one `jj log` call.
/// Returns `None` if jj fails or the revset resolves to nothing.
pub(super) fn resolve_commit_with_id(
    repo_path: &Path,
    rev: &str,
    cancel: &Arc<AtomicBool>,
) -> Option<(String, ResolvedCommit)> {
    let args = no_snapshot(&[
        "--color=never", "log", "-r", rev, "-T", COMMIT_STATUS_TEMPLATE, "--no-graph", "--limit",
        "2",
    ]);
    let output = run_jj_cancellable(repo_path, &args, Arc::clone(cancel)).ok()?;
    let stdout = output.stdout_lossy();
    let lines: Vec<&str> = stdout.lines().filter(|l| !l.trim().is_empty()).collect();
    let first = *lines.first()?;
    let (id, conflict) = first.split_once('\t')?;
    let id = id.trim();
    if id.is_empty() {
        return None;
    }
    let resolved = if lines.len() > 1 {
        ResolvedCommit::Empty
    } else {
        parse_resolved_commit(id, conflict.trim())
    };
    Some((id.to_string(), resolved))
}

/// Resolve a revset to a [`ResolvedCommit`] in one `jj log` call.
pub(super) fn resolve_commit(
    repo_path: &Path,
    rev: &str,
    cancel: &Arc<AtomicBool>,
) -> ResolvedCommit {
    let args = no_snapshot(&[
        "--color=never", "log", "-r", rev, "-T", COMMIT_STATUS_TEMPLATE, "--no-graph", "--limit",
        "2",
    ]);
    let Ok(output) = run_jj_cancellable(repo_path, &args, Arc::clone(cancel)) else {
        return ResolvedCommit::Fallback;
    };
    parse_commit_status(&output.stdout_lossy())
}

fn is_root_commit_id(id: &str) -> bool {
    !id.is_empty() && id.bytes().all(|b| b == b'0')
}

pub(super) fn parse_resolved_commit(commit_id: &str, conflict: &str) -> ResolvedCommit {
    if conflict != "false" {
        return ResolvedCommit::Fallback;
    }
    if is_root_commit_id(commit_id) {
        return ResolvedCommit::Empty;
    }
    if !commit_id.is_empty() && commit_id.bytes().all(|b| b.is_ascii_hexdigit()) {
        ResolvedCommit::Commit(commit_id.to_string())
    } else {
        ResolvedCommit::Fallback
    }
}

pub(super) fn parse_commit_status(raw: &str) -> ResolvedCommit {
    let lines: Vec<&str> = raw.lines().filter(|l| !l.trim().is_empty()).collect();
    match lines.as_slice() {
        [only] => match only.split_once('\t') {
            Some((id, conflict)) => parse_resolved_commit(id.trim(), conflict.trim()),
            None => ResolvedCommit::Fallback,
        },
        // Empty or multi-commit revset: `jj file show -r <rev>` fails on both.
        _ => ResolvedCommit::Empty,
    }
}

pub(super) fn parse_rev_full_meta(raw: &str, rev: &str) -> RevMeta {
    let lines: Vec<&str> = raw.lines().filter(|l| !l.is_empty()).collect();
    let Some(&first) = lines.first() else {
        return RevMeta {
            change_id: rev.to_string(),
            label: rev.to_string(),
            commit: ResolvedCommit::Empty,
            single_parent: ResolvedCommit::Empty,
        };
    };

    let parts: Vec<&str> = first.splitn(6, '\0').collect();
    if parts.len() < 6 {
        let (change_id, label) = parse_rev_metadata(first);
        return RevMeta {
            change_id,
            label,
            commit: ResolvedCommit::Fallback,
            single_parent: ResolvedCommit::Fallback,
        };
    }

    let meta_prefix = format!("{}\0{}\0{}", parts[0], parts[1], parts[2]);
    let (change_id, label) = parse_rev_metadata(&meta_prefix);

    if lines.len() > 1 {
        return RevMeta {
            change_id,
            label,
            commit: ResolvedCommit::Empty,
            single_parent: ResolvedCommit::Empty,
        };
    }

    let commit = parse_resolved_commit(parts[3].trim(), parts[4].trim());
    let parents: Vec<&str> =
        parts[5].trim().split(',').map(str::trim).filter(|p| !p.is_empty()).collect();
    let single_parent = match parents.as_slice() {
        [only] => match only.split_once(':') {
            Some((sha, conflict)) => parse_resolved_commit(sha.trim(), conflict.trim()),
            None => ResolvedCommit::Fallback,
        },
        // Root (no parents) or merge commit: `(<rev>)-` does not name one revision.
        _ => ResolvedCommit::Empty,
    };

    RevMeta { change_id, label, commit, single_parent }
}

/// Labels, stack position, and pre-fetched blobs gathered before diffing files.
pub(super) struct PreparedRefresh {
    pub(super) base_identifier: String,
    pub(super) base_label: String,
    pub(super) current_branch: String,
    pub(super) stack_position: Option<StackPosition>,
    pub(super) batch: JjBatchContents,
}

/// Inputs for [`prepare_refresh_batch`].
pub(super) struct PrepareRefreshArgs<'a> {
    pub(super) repo_path: &'a Path,
    pub(super) from_rev: &'a str,
    pub(super) effective_from: &'a str,
    pub(super) at_rev: &'a str,
    pub(super) stack_tip: Option<&'a StackTip>,
    pub(super) read_from_disk: bool,
    pub(super) changed_files: &'a [ChangedFile],
    pub(super) binary_files: &'a HashSet<String>,
}

/// Resolve revision metadata and stack position in parallel, then pre-fetch all
/// needed historical blobs through `git cat-file --batch`.
pub(super) fn prepare_refresh_batch(
    args: &PrepareRefreshArgs<'_>,
    cancel: &Arc<AtomicBool>,
) -> anyhow::Result<PreparedRefresh> {
    let tip_rev = args.stack_tip.map(|t| t.change_id.as_str());
    let (from_meta, at_meta, tip_commit, stack_position) = std::thread::scope(|scope| {
        let from = scope.spawn(|| rev_full_metadata(args.repo_path, args.effective_from, cancel));
        let at = scope.spawn(|| rev_full_metadata(args.repo_path, args.at_rev, cancel));
        let tip = scope.spawn(|| tip_rev.map(|rev| resolve_commit(args.repo_path, rev, cancel)));
        let position = args.stack_tip.and_then(|tip| {
            let (current, total) =
                compute_stack_position(args.repo_path, &tip.change_id, args.from_rev)?;
            Some(StackPosition { current, total, head_count: tip.head_count })
        });
        (joined(from), joined(at), joined(tip), position)
    });
    if cancel.load(Ordering::Relaxed) {
        anyhow::bail!("refresh cancelled");
    }

    let batch = JjBatchContents::prefetch(
        args.repo_path,
        args.changed_files,
        args.binary_files,
        PrefetchTargets {
            from: &from_meta.commit,
            parent: &at_meta.single_parent,
            at: (!args.read_from_disk).then_some(&at_meta.commit),
            tip: tip_commit.as_ref(),
        },
        cancel,
    );
    if cancel.load(Ordering::Relaxed) {
        anyhow::bail!("refresh cancelled");
    }

    Ok(PreparedRefresh {
        base_identifier: from_meta.change_id,
        base_label: from_meta.label,
        current_branch: at_meta.label,
        stack_position,
        batch,
    })
}

/// Inputs for [`prefetch_single_file`].
pub(super) struct SingleFilePrefetchArgs<'a> {
    pub(super) repo_path: &'a Path,
    pub(super) effective_from: &'a str,
    pub(super) at_rev: &'a str,
    pub(super) tip_rev: Option<&'a str>,
    pub(super) read_from_disk: bool,
    pub(super) changed: &'a ChangedFile,
}

/// Resolve commit metadata and pre-fetch historical versions for one changed
/// file, sharing the exact same batch path as [`prepare_refresh_batch`].
pub(super) fn prefetch_single_file(
    args: &SingleFilePrefetchArgs<'_>,
    cancel: &Arc<AtomicBool>,
) -> JjBatchContents {
    let (from_commit, at_meta, tip_commit) = std::thread::scope(|scope| {
        let from = scope.spawn(|| resolve_commit(args.repo_path, args.effective_from, cancel));
        let at = scope.spawn(|| rev_full_metadata(args.repo_path, args.at_rev, cancel));
        let tip =
            scope.spawn(|| args.tip_rev.map(|rev| resolve_commit(args.repo_path, rev, cancel)));
        (joined(from), joined(at), joined(tip))
    });
    JjBatchContents::prefetch(
        args.repo_path,
        std::slice::from_ref(args.changed),
        &HashSet::new(),
        PrefetchTargets {
            from: &from_commit,
            parent: &at_meta.single_parent,
            at: (!args.read_from_disk).then_some(&at_meta.commit),
            tip: tip_commit.as_ref(),
        },
        cancel,
    )
}

/// Owned revision contents for a single-file refresh.
pub(super) struct SingleFileContents {
    pub(super) base: Option<String>,
    pub(super) parent: Option<String>,
    pub(super) index: Option<String>,
    pub(super) tip: Option<String>,
}

/// Resolve commit metadata, pre-fetch via the shared git batch path, and read
/// all four versions of one changed file.
pub(super) fn read_single_file_contents(
    args: &SingleFilePrefetchArgs<'_>,
    cancel: &Arc<AtomicBool>,
) -> Option<SingleFileContents> {
    let batch = prefetch_single_file(args, cancel);
    let target = FileReadTarget {
        repo_path: args.repo_path,
        from_rev: args.effective_from,
        tip_rev: args.tip_rev,
        at_rev: args.at_rev,
        read_from_disk: args.read_from_disk,
        batch: &batch,
    };
    let got = read_file_revisions(&target, args.changed, cancel)?;
    Some(SingleFileContents {
        base: got.base.map(std::borrow::Cow::into_owned),
        parent: got.parent.map(std::borrow::Cow::into_owned),
        index: got.index.map(std::borrow::Cow::into_owned),
        tip: got.tip.map(std::borrow::Cow::into_owned),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_rev_full_meta_extracts_labels_commit_and_single_parent() {
        let raw = "main*\0abcdef123456\0abcd\x00111122223333444455556666777788889999aaaa\0false\0bbbbccccddddeeeeffff00001111222233334444:false\n";
        let meta = parse_rev_full_meta(raw, "@");
        assert_eq!(meta.change_id, "abcdef123456");
        assert_eq!(meta.label, "abcd (main)");
        assert_eq!(
            meta.commit,
            ResolvedCommit::Commit("111122223333444455556666777788889999aaaa".to_string())
        );
        assert_eq!(
            meta.single_parent,
            ResolvedCommit::Commit("bbbbccccddddeeeeffff00001111222233334444".to_string())
        );
    }

    #[test]
    fn parse_rev_full_meta_marks_conflicted_and_root_and_merge_parents_correctly() {
        let root = "0".repeat(40);
        let raw = format!("\0abc123456789\0abc\0aaaa1111\0true\0{root}:false\n");
        let meta = parse_rev_full_meta(&raw, "@");
        assert_eq!(meta.commit, ResolvedCommit::Fallback);
        assert_eq!(meta.single_parent, ResolvedCommit::Empty);

        let merge_raw = "\0abc123456789\0abc\0aaaa1111\0false\0bbbb1111:false,cccc2222:false\n";
        let merge_meta = parse_rev_full_meta(merge_raw, "@");
        assert_eq!(merge_meta.commit, ResolvedCommit::Commit("aaaa1111".to_string()));
        assert_eq!(merge_meta.single_parent, ResolvedCommit::Empty);

        let conflicted_parent = "\0abc123456789\0abc\0aaaa1111\0false\0bbbb1111:true\n";
        let cp_meta = parse_rev_full_meta(conflicted_parent, "@");
        assert_eq!(cp_meta.single_parent, ResolvedCommit::Fallback);
    }

    #[test]
    fn parse_commit_status_handles_empty_single_conflicted_root_and_multi() {
        assert_eq!(parse_commit_status(""), ResolvedCommit::Empty);
        assert_eq!(
            parse_commit_status("deadbeef\tfalse\n"),
            ResolvedCommit::Commit("deadbeef".to_string())
        );
        assert_eq!(parse_commit_status("deadbeef\ttrue\n"), ResolvedCommit::Fallback);
        assert_eq!(
            parse_commit_status(&format!("{}\tfalse\n", "0".repeat(40))),
            ResolvedCommit::Empty
        );
        assert_eq!(parse_commit_status("aaaa\tfalse\nbbbb\tfalse\n"), ResolvedCommit::Empty);
        assert_eq!(parse_commit_status("malformed-no-tab\n"), ResolvedCommit::Fallback);
    }

    #[test]
    fn parse_resolved_commit_rejects_empty_and_non_hex_ids() {
        assert_eq!(parse_resolved_commit("", "false"), ResolvedCommit::Fallback);
        assert_eq!(parse_resolved_commit("not-hex", "false"), ResolvedCommit::Fallback);
        assert_eq!(parse_resolved_commit("1234g6", "false"), ResolvedCommit::Fallback);
    }

    #[test]
    fn parse_rev_full_meta_handles_truncated_multi_line_and_empty_parent_outputs() {
        let truncated = parse_rev_full_meta("main*\0abcdef123456\0abcd\n", "@");
        assert_eq!(truncated.change_id, "abcdef123456");
        assert_eq!(truncated.label, "abcd (main)");
        assert_eq!(truncated.commit, ResolvedCommit::Fallback);
        assert_eq!(truncated.single_parent, ResolvedCommit::Fallback);

        let multi_line = "main*\0abcdef123456\0abcd\0aaaa1111\0false\0bbbb1111:false\n\
            \0fedcba654321\0fedc\0cccc2222\0false\0dddd2222:false\n";
        let multi = parse_rev_full_meta(multi_line, "@");
        assert_eq!(multi.change_id, "abcdef123456");
        assert_eq!(multi.label, "abcd (main)");
        assert_eq!(multi.commit, ResolvedCommit::Empty);
        assert_eq!(multi.single_parent, ResolvedCommit::Empty);

        let root_like = parse_rev_full_meta("\0abc123456789\0abc\0aaaa1111\0false\0\n", "@");
        assert_eq!(root_like.commit, ResolvedCommit::Commit("aaaa1111".to_string()));
        assert_eq!(root_like.single_parent, ResolvedCommit::Empty);

        let bad_parent =
            parse_rev_full_meta("\0abc123456789\0abc\0aaaa1111\0false\0bbbb1111\n", "@");
        assert_eq!(bad_parent.single_parent, ResolvedCommit::Fallback);
    }

    #[test]
    fn resolve_commit_with_id_marks_multi_commit_revset_as_empty() {
        if !super::super::tests::jj_available() {
            return;
        }
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path();
        let run = |args: &[&str]| {
            let out = std::process::Command::new("jj")
                .args(args)
                .current_dir(repo)
                .env("JJ_USER", "Test")
                .env("JJ_EMAIL", "test@example.com")
                .output()
                .unwrap();
            assert!(out.status.success(), "jj {args:?} failed");
        };
        run(&["git", "init", "--colocate"]);
        std::fs::write(repo.join("a.txt"), "one\n").unwrap();
        run(&["commit", "-m", "one"]);
        std::fs::write(repo.join("a.txt"), "two\n").unwrap();
        run(&["commit", "-m", "two"]);

        let cancel = Arc::new(AtomicBool::new(false));
        let (single_id, single_resolved) =
            resolve_commit_with_id(repo, "@-", &cancel).expect("single commit");
        assert_eq!(single_resolved, ResolvedCommit::Commit(single_id));

        let (multi_id, multi_resolved) =
            resolve_commit_with_id(repo, "@- | @--", &cancel).expect("multi commit");
        assert!(!multi_id.is_empty());
        assert_eq!(multi_resolved, ResolvedCommit::Empty);
    }

    #[test]
    fn prefetch_single_file_prefetches_at_only_when_not_reading_from_disk() {
        use super::super::batch::BatchLookup;

        if !super::super::tests::jj_available() {
            return;
        }
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path();
        let run = |args: &[&str]| {
            let out = std::process::Command::new("jj")
                .args(args)
                .current_dir(repo)
                .env("JJ_USER", "Test")
                .env("JJ_EMAIL", "test@example.com")
                .output()
                .unwrap();
            assert!(out.status.success(), "jj {args:?} failed");
        };
        run(&["git", "init", "--colocate"]);
        std::fs::write(repo.join("a.txt"), "base\n").unwrap();
        run(&["commit", "-m", "base"]);
        run(&["bookmark", "set", "main", "-r", "@-"]);
        std::fs::write(repo.join("a.txt"), "snapshotted\n").unwrap();
        run(&["describe", "-m", "work"]);

        let changed = ChangedFile { path: "a.txt".to_string(), old_path: None };
        let cancel = Arc::new(AtomicBool::new(false));

        let from_commit = prefetch_single_file(
            &SingleFilePrefetchArgs {
                repo_path: repo,
                effective_from: "main",
                at_rev: "@",
                tip_rev: None,
                read_from_disk: false,
                changed: &changed,
            },
            &cancel,
        );
        assert_eq!(from_commit.at("a.txt"), BatchLookup::Resolved(Some("snapshotted\n")));

        let from_disk = prefetch_single_file(
            &SingleFilePrefetchArgs {
                repo_path: repo,
                effective_from: "main",
                at_rev: "@",
                tip_rev: None,
                read_from_disk: true,
                changed: &changed,
            },
            &cancel,
        );
        assert_eq!(from_disk.at("a.txt"), BatchLookup::Fallback);
    }
}
