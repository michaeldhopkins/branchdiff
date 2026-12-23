//! Fork point, upstream divergence, and the mutable stack tip above `@`.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use vcs_runner::{run_jj, run_jj_cancellable};

use super::{is_trunk_base, no_snapshot, parse_jj_summary};
use crate::vcs::UpstreamDivergence;

/// Resolve the shared `.jj/repo` directory for a jj repository or secondary workspace.
pub(super) fn resolve_jj_repo_dir(repo_path: &Path) -> PathBuf {
    let jj_dir = repo_path.join(".jj");
    let repo = jj_dir.join("repo");
    if repo.is_file() {
        std::fs::read_to_string(&repo)
            .ok()
            .map(|contents| {
                let target = Path::new(contents.trim());
                if target.is_absolute() { target.to_path_buf() } else { jj_dir.join(target) }
            })
            .map(|joined| std::fs::canonicalize(&joined).unwrap_or(joined))
            .unwrap_or(repo)
    } else {
        repo
    }
}

/// Resolve the shared `op_store` directory for a jj repo.
pub(super) fn resolve_jj_op_store(repo_path: &Path) -> PathBuf {
    resolve_jj_repo_dir(repo_path).join("op_store")
}

/// Find the fork point: the most recent common ancestor of trunk() and @.
/// Returns None if @ is already on top of trunk (no divergence) or if
/// from_rev isn't trunk().
#[cfg(test)]
pub(super) fn resolve_fork_point(
    repo_path: &Path,
    from_rev: &str,
    cancel: &Arc<AtomicBool>,
) -> Option<String> {
    resolve_fork_point_for(repo_path, from_rev, "@", cancel)
}

/// Find the fork point: the most recent common ancestor of `from_rev` and `target_rev`.
pub(super) fn resolve_fork_point_for(
    repo_path: &Path,
    from_rev: &str,
    target_rev: &str,
    cancel: &Arc<AtomicBool>,
) -> Option<String> {
    if !is_trunk_base(from_rev) {
        return None;
    }
    let fork_revset = format!("heads(::({from_rev}) & ::({target_rev}))");
    let fork_args = no_snapshot(&[
        "--color=never", "log", "-r", &fork_revset, "--no-graph", "--limit", "1", "-T",
        "commit_id.short(12)",
    ]);
    let trunk_args = no_snapshot(&[
        "--color=never", "log", "-r", from_rev, "--no-graph", "--limit", "1", "-T",
        "commit_id.short(12)",
    ]);
    // Independent lookups, so they run together.
    let (fork_output, trunk_output) = std::thread::scope(|scope| {
        let trunk = scope.spawn(|| run_jj_cancellable(repo_path, &trunk_args, Arc::clone(cancel)));
        let fork = run_jj_cancellable(repo_path, &fork_args, Arc::clone(cancel));
        (fork, joined(trunk))
    });
    let fork_id =
        fork_output.ok().map(|o| o.stdout_lossy().trim().to_string()).filter(|s| !s.is_empty())?;

    // Check if fork point equals trunk tip — if so, no divergence
    let trunk_commit = trunk_output.ok().map(|o| o.stdout_lossy().trim().to_string())?;

    if fork_id == trunk_commit {
        // @ is already on top of trunk — no divergence
        return None;
    }

    Some(fork_id)
}

/// Compute upstream divergence for jj: how many commits and which files
/// changed between the fork point and trunk().
pub(super) fn compute_jj_divergence(
    repo_path: &Path,
    fork_point: &str,
    from_rev: &str,
    cancel: &Arc<AtomicBool>,
) -> Option<UpstreamDivergence> {
    // Count commits between fork point and trunk, and list the files changed
    // between them; the file list is only kept when there are commits, and the
    // two calls do not depend on each other.
    let revset = format!("\"{fork_point}\"..({from_rev})");
    let count_args = no_snapshot(&["log", "-r", &revset, "--no-graph", "-T", r#""\n""#]);
    let diff_args = no_snapshot(&["diff", "--from", fork_point, "--to", from_rev, "--summary"]);
    let (count_output, diff_output) = std::thread::scope(|scope| {
        let diff = scope.spawn(|| run_jj_cancellable(repo_path, &diff_args, Arc::clone(cancel)));
        let count = run_jj_cancellable(repo_path, &count_args, Arc::clone(cancel));
        (count, joined(diff))
    });
    let behind_count = count_output
        .map(|o| o.stdout_lossy().lines().filter(|l| !l.is_empty()).count())
        .unwrap_or(0);

    if behind_count == 0 {
        return None;
    }

    let upstream_files = diff_output
        .map(|o| parse_jj_summary(&o.stdout_lossy()).into_iter().map(|f| f.path).collect())
        .unwrap_or_default();

    Some(UpstreamDivergence { behind_count, upstream_files })
}

/// Info about the stack tip when @ is not at the top.
#[derive(Debug)]
pub(super) struct StackTip {
    /// Short change_id of the chosen tip commit.
    pub(super) change_id: String,
    /// How many independent heads descend from @ (1 = linear stack).
    pub(super) head_count: usize,
}

/// Find the tip(s) of the mutable stack above @.
/// Returns None when @ is already the tip or from_rev isn't trunk().
pub(super) fn resolve_stack_tip(
    repo_path: &Path,
    from_rev: &str,
    cancel: &Arc<AtomicBool>,
) -> Option<StackTip> {
    if !is_trunk_base(from_rev) {
        return None;
    }

    let tip_revset = format!("heads(({from_rev})..(@::))");
    let args = no_snapshot(&[
        "--color=never",
        "log",
        "-r",
        &tip_revset,
        "--no-graph",
        "-T",
        r#"change_id.short(12) ++ "\n""#,
    ]);
    // `@`'s own id is compared with the heads below, and needs no head to be
    // looked up, so the two calls run together.
    let (output, at_id) = std::thread::scope(|scope| {
        let at_id = scope.spawn(|| get_change_id_static(repo_path, "@", cancel));
        (run_jj_cancellable(repo_path, &args, Arc::clone(cancel)), joined(at_id))
    });
    let output = output.ok()?;
    let stdout = output.stdout_lossy();
    let heads: Vec<&str> = stdout.lines().filter(|l| !l.is_empty()).collect();

    if heads.is_empty() {
        return None;
    }

    // Check if the only head IS @ (meaning @ is already at the tip)
    let at_id = at_id?;
    if heads.len() == 1 && heads[0].trim() == at_id.trim() {
        return None;
    }

    Some(StackTip { change_id: heads[0].trim().to_string(), head_count: heads.len() })
}

/// Recover a useful tip when `@` is an empty commit orphaned by abandoning the
/// commit you were editing. In that case jj moves `@` to a fresh empty commit on
/// the abandoned commit's parent and rebases the remainder as a *sibling* line,
/// so `resolve_stack_tip` (which only walks `@`'s own descendants) finds nothing
/// and the diff collapses to `@`'s empty range. Follow to the most recent
/// non-empty leaf on the sibling line instead.
///
/// Returns `None` in every normal case. The discriminator is "`@` is empty AND
/// its parent has another child": a normal working copy — whether on a linear
/// stack or one of several independent stacks — is its parent's only child, so
/// there is no sibling and we never navigate away from a deliberate `@`.
#[cfg(test)]
pub(super) fn resolve_orphaned_tip(
    repo_path: &Path,
    from_rev: &str,
    cancel: &Arc<AtomicBool>,
) -> Option<StackTip> {
    if !is_trunk_base(from_rev) {
        return None;
    }
    orphaned_tip_given(has_siblings(repo_path, cancel), repo_path, cancel)
}

/// Whether `@` shares its parent with another commit. Read-only, so it can
/// be asked before it is known that the answer is needed.
fn has_siblings(repo_path: &Path, cancel: &Arc<AtomicBool>) -> bool {
    // Cheap bail for the common case: `(@-)+ ~ @` is the set of `@`'s siblings,
    // which is empty for any ordinary working copy. This keeps the extra jj
    // calls of `orphaned_tip_given` off the hot path.
    run_jj_cancellable(
        repo_path,
        &no_snapshot(&["log", "-r", "(@-)+ ~ @", "--no-graph", "--limit", "1", "-T", r#""x""#]),
        Arc::clone(cancel),
    )
    .is_ok_and(|siblings| !siblings.stdout_lossy().trim().is_empty())
}

/// The stack tip above `@` and, when there is none, the orphaned sibling tip.
///
/// The sibling check runs with the stack tip lookup; the calls that follow it
/// (one snapshots the working copy) still run only when there is no stack tip
/// and a sibling exists.
pub(super) fn resolve_tips(
    repo_path: &Path,
    from_rev: &str,
    cancel: &Arc<AtomicBool>,
) -> (Option<StackTip>, Option<StackTip>) {
    let (stack_tip, siblings) = std::thread::scope(|scope| {
        let siblings = scope.spawn(|| is_trunk_base(from_rev) && has_siblings(repo_path, cancel));
        (resolve_stack_tip(repo_path, from_rev, cancel), joined(siblings))
    });
    let orphaned = match stack_tip {
        None => orphaned_tip_given(siblings, repo_path, cancel),
        Some(_) => None,
    };
    (stack_tip, orphaned)
}

fn orphaned_tip_given(
    siblings: bool,
    repo_path: &Path,
    cancel: &Arc<AtomicBool>,
) -> Option<StackTip> {
    if !siblings {
        return None;
    }

    // Most recent non-empty leaf descending from `@`'s parent, excluding `@`'s
    // own line and any active working copy — checked read-only first so sibling
    // workspaces (whose `@` shares `@-` with this one) exit before any snapshot.
    //
    // `~ working_copies() ~ ::working_copies()` excludes *other workspaces*: when
    // several jj workspaces branch from the same trunk commit, that commit is the
    // shared parent, so every sibling workspace's `@` (and the work beneath it)
    // would otherwise land in the candidate set and a fresh, empty workspace would
    // show another workspace's diff. A genuinely abandoned tip in *this* workspace
    // is neither a working copy nor an ancestor of one, so it survives.
    let args = no_snapshot(&[
        "--color=never",
        "log",
        "-r",
        "latest((heads((@-)::) ~ (@::) ~ working_copies() ~ ::working_copies()) ~ empty())",
        "--no-graph",
        "--limit",
        "1",
        "-T",
        "change_id.short(12)",
    ]);
    let id = run_jj_cancellable(repo_path, &args, Arc::clone(cancel))
        .ok()
        .map(|o| o.stdout_lossy().trim().to_string())
        .filter(|s| !s.is_empty())?;

    // Check `@` read-only (`--ignore-working-copy`) and inspect disk without
    // snapshotting, so neither `.jj/repo/op_store` nor colocated `.git/index`
    // is ever mutated when checking for an orphaned tip.
    let at_empty = run_jj_cancellable(
        repo_path,
        &no_snapshot(&[
            "--color=never", "log", "-r", "@ & empty()", "--no-graph", "--limit", "1", "-T",
            r#""x""#,
        ]),
        Arc::clone(cancel),
    )
    .ok()?;
    if at_empty.stdout_lossy().trim().is_empty() {
        return None;
    }
    if super::unified_diff::has_unsnapshotted_changes(repo_path, cancel) {
        return None;
    }

    // head_count is unused for an orphaned tip (compute_stack_position returns
    // None because `@` is not an ancestor of the sibling tip), so 1 is fine.
    Some(StackTip { change_id: id, head_count: 1 })
}

/// Get a change_id without requiring a JjVcs instance.
pub(super) fn get_change_id_static(
    repo_path: &Path,
    rev: &str,
    cancel: &Arc<AtomicBool>,
) -> Option<String> {
    let args = no_snapshot(&[
        "--color=never", "log", "-r", rev, "--no-graph", "--limit", "1", "-T",
        "change_id.short(12)",
    ]);
    run_jj_cancellable(repo_path, &args, Arc::clone(cancel))
        .ok()
        .map(|o| o.stdout_lossy().trim().to_string())
}

/// Compute @'s position in the stack from trunk to tip.
/// Returns (1-based position of @, total commits in stack).
pub(super) fn compute_stack_position(
    repo_path: &Path,
    tip_id: &str,
    from_rev: &str,
) -> Option<(usize, usize)> {
    let revset = format!("({from_rev})..\"{tip_id}\"");
    let args = no_snapshot(&[
        "log",
        "-r",
        &revset,
        "--no-graph",
        "-T",
        r#"if(self.contained_in("@"), "@", ".") ++ "\n""#,
    ]);
    let output = run_jj(repo_path, &args).ok()?;
    let stdout = output.stdout_lossy();
    let entries: Vec<&str> = stdout.lines().filter(|l| !l.is_empty()).collect();
    let total = entries.len();
    if total == 0 {
        return None;
    }

    // jj log outputs newest-first; @ marker tells us position
    // Position from bottom: total - index_from_top
    let index_from_top = entries.iter().position(|e| e.trim() == "@")?;
    let current = total - index_from_top;

    Some((current, total))
}

/// What a refresh needs to know about the commits around `@` before it can
/// list changed files.
pub(super) struct Anchors<B> {
    pub(super) fork_point: Option<String>,
    pub(super) divergence: Option<UpstreamDivergence>,
    pub(super) stack_tip: Option<StackTip>,
    /// The sibling tip standing in for an empty orphaned `@`; looked for only
    /// when `@` has no stack above it.
    pub(super) orphaned: Option<StackTip>,
    pub(super) bookmark_boundary: Option<B>,
}

/// Resolves the fork point (then divergence) alongside the stack tip (then
/// the orphaned tip), then the bookmark boundary: the two chains are
/// independent read-only jj calls, each about 15 ms, run serially before.
pub(super) fn resolve_anchors<B: Send>(
    repo_path: &Path,
    from_rev: &str,
    head_rev: Option<&str>,
    cancel: &Arc<AtomicBool>,
    bookmark_boundary: impl FnOnce() -> Option<B> + Send,
) -> Anchors<B> {
    let target_rev = head_rev.unwrap_or("@");
    std::thread::scope(|scope| {
        let fork = scope.spawn(|| {
            let fork_point = resolve_fork_point_for(repo_path, from_rev, target_rev, cancel);
            let divergence = fork_point
                .as_deref()
                .and_then(|fp| compute_jj_divergence(repo_path, fp, from_rev, cancel));
            (fork_point, divergence)
        });
        // The orphaned-tip check snapshots the working copy; the boundary
        // diff must read the tree after that, so it waits for the tips.
        // With an explicit `--head`, skip `@`'s stack and orphaned tips.
        let (stack_tip, orphaned) = match head_rev {
            Some(_) => (None, None),
            None => resolve_tips(repo_path, from_rev, cancel),
        };
        let bookmark_boundary = bookmark_boundary();
        let (fork_point, divergence) = joined(fork);
        Anchors { fork_point, divergence, stack_tip, orphaned, bookmark_boundary }
    })
}

/// The fork point and the tips, for a single-file update: the same anchoring
/// as `resolve_anchors` without the divergence and bookmark boundary.
pub(super) fn resolve_fork_and_tips(
    repo_path: &Path,
    from_rev: &str,
    head_rev: Option<&str>,
    cancel: &Arc<AtomicBool>,
) -> (Option<String>, Option<StackTip>, Option<StackTip>) {
    let target_rev = head_rev.unwrap_or("@");
    std::thread::scope(|scope| {
        let fork = scope.spawn(|| resolve_fork_point_for(repo_path, from_rev, target_rev, cancel));
        let (stack_tip, orphaned) = match head_rev {
            Some(_) => (None, None),
            None => resolve_tips(repo_path, from_rev, cancel),
        };
        (joined(fork), stack_tip, orphaned)
    })
}

pub(super) fn joined<T>(handle: std::thread::ScopedJoinHandle<'_, T>) -> T {
    handle.join().unwrap_or_else(|panic| std::panic::resume_unwind(panic))
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::process::Command;
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;

    use super::*;

    fn jj_present() -> bool {
        Command::new("jj").arg("--version").output().is_ok_and(|o| o.status.success())
    }

    fn jj(repo: &Path, args: &[&str]) -> String {
        let out = Command::new("jj").args(args).current_dir(repo).output().unwrap();
        assert!(
            out.status.success(),
            "jj {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap().trim().to_string()
    }

    /// Trunk pushed, then a second commit on `main` so trunk moves past the
    /// branch point. Returns `(repo, remote, base commit id, base commit_id.short(12))`.
    fn diverged_repo() -> (tempfile::TempDir, tempfile::TempDir, String, String) {
        let remote = tempfile::tempdir().unwrap();
        Command::new("git").args(["init", "--bare"]).current_dir(remote.path()).output().unwrap();
        let repo = tempfile::tempdir().unwrap();
        jj(repo.path(), &["git", "init"]);
        std::fs::write(repo.path().join("base.txt"), "trunk content\n").unwrap();
        jj(repo.path(), &["commit", "-m", "base"]);
        jj(repo.path(), &["bookmark", "set", "main", "-r", "@-"]);
        jj(repo.path(), &["git", "remote", "add", "origin", &remote.path().to_string_lossy()]);
        jj(repo.path(), &["git", "push", "--bookmark", "main"]);
        let base_commit = jj(repo.path(), &["log", "-r", "@-", "--no-graph", "-T", "commit_id"]);
        let base_short = jj(
            repo.path(),
            &["log", "-r", &base_commit, "--no-graph", "-T", "commit_id.short(12)"],
        );
        std::fs::write(repo.path().join("ahead.txt"), "ahead\n").unwrap();
        jj(repo.path(), &["commit", "-m", "trunk ahead"]);
        jj(repo.path(), &["bookmark", "set", "main", "-r", "@-"]);
        jj(repo.path(), &["git", "push", "--bookmark", "main"]);
        (repo, remote, base_commit, base_short)
    }

    /// Feature line forked from the recorded base, with `@` on the first
    /// feature commit and one child above it. Returns the child's change id.
    fn stack_above(repo: &Path, base_commit: &str) -> String {
        jj(repo, &["new", base_commit]);
        std::fs::write(repo.join("feature.txt"), "one\n").unwrap();
        jj(repo, &["commit", "-m", "feature one"]);
        std::fs::write(repo.join("feature.txt"), "one\ntip\n").unwrap();
        jj(repo, &["commit", "-m", "feature tip"]);
        let tip = jj(repo, &["log", "-r", "@-", "--no-graph", "-T", "change_id.short(12)"]);
        jj(repo, &["edit", "@--"]);
        tip
    }

    #[test]
    fn diverged_stack_reports_the_fork_commit_and_the_tip() {
        if !jj_present() {
            return;
        }
        let (repo_dir, _remote, base_commit, base_short) = diverged_repo();
        let repo = repo_dir.path();
        let tip_change = stack_above(repo, &base_commit);
        let trunk_short =
            jj(repo, &["log", "-r", "trunk()", "--no-graph", "-T", "commit_id.short(12)"]);
        assert_ne!(base_short, trunk_short);

        let cancel = Arc::new(AtomicBool::new(false));
        assert_eq!(
            resolve_fork_point_for(repo, "trunk()", "@", &cancel).as_deref(),
            Some(base_short.as_str())
        );

        let (fork, tip, orphaned) = resolve_fork_and_tips(repo, "trunk()", None, &cancel);
        assert_eq!(fork.as_deref(), Some(base_short.as_str()));
        let tip = tip.expect("the child of @ is the stack tip");
        assert_eq!(tip.change_id, tip_change);
        assert_eq!(tip.head_count, 1);
        assert!(orphaned.is_none());

        let (fork_at_head, no_tip, no_orphan) =
            resolve_fork_and_tips(repo, "trunk()", Some("@"), &cancel);
        assert_eq!(fork_at_head.as_deref(), Some(base_short.as_str()));
        assert!(no_tip.is_none());
        assert!(no_orphan.is_none());
    }
}
