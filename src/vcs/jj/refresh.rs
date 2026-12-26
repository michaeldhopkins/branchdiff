//! A full refresh, and the one-shot load built from its labels.

use vcs_runner::run_jj_with_retry_cancellable;

use super::*;

/// The file-link map for the first line of each rendered file.
fn file_links_for(files: &[FileDiff]) -> HashMap<String, String> {
    let file_paths: Vec<&str> = files
        .iter()
        .filter_map(|f| f.lines.first())
        .filter_map(|l| l.file_path.as_deref())
        .collect();
    crate::file_links::compute_file_links(&file_paths)
}

impl JjVcs {
    pub(super) fn refresh_anchored(&self, cancel_flag: &Arc<AtomicBool>) -> Result<RefreshResult> {
        let target_rev = self.target_rev();
        let base_rev = self.base_rev();
        // The fork point (for divergence and fork-point mode), the stack tip (is
        // @ mid-stack? if not, an orphaned empty @ left by an abandon?) and the
        // bookmark boundary (for BookmarkOnly view mode).
        let Anchors { fork_point, divergence, stack_tip, orphaned, bookmark_boundary } =
            resolve_anchors(
                &self.repo_path,
                &self.from_rev,
                self.head_rev.as_deref(),
                cancel_flag,
                || {
                    resolve_bookmark_boundary_for(
                        &self.repo_path, &self.from_rev, target_rev, cancel_flag,
                    )
                },
            );
        let effective_from = match self.load_diff_base() {
            DiffBase::ForkPoint => fork_point.as_deref().unwrap_or(base_rev.as_ref()),
            DiffBase::TrunkTip => base_rev.as_ref(),
        };
        let orphaned_tip = orphaned.is_some();

        // The commit treated as the current commit (`@`). Normally literally `@`;
        // for an orphaned empty `@` it's the sibling tip, or `--head` when passed.
        let at_rev = self
            .head_rev
            .as_deref()
            .or_else(|| orphaned.as_ref().map(|t| t.change_id.as_str()))
            .unwrap_or("@");
        // Visible tip to enumerate and diff against.
        let effective_to = self
            .head_rev
            .as_deref()
            .or_else(|| stack_tip.as_ref().or(orphaned.as_ref()).map(|t| t.change_id.as_str()))
            .unwrap_or("@");
        // The "above @" (Unstaged) layer only exists for a real stack tip above a
        // mid-stack @; an orphaned tip *is* the anchor, so nothing sits above it.
        let tip_rev = stack_tip.as_ref().map(|t| t.change_id.as_str());
        let read_from_disk = self.head_rev.is_none() && effective_to == "@";

        let bookmark_changed_files = bookmark_boundary.as_ref().map(|b| &b.changed_files);

        let (changed_files, binary_files) =
            self.discover_changes(effective_from, effective_to, read_from_disk, cancel_flag)?;

        let highlight_plan = JjHighlightPlan::resolve(
            self, effective_from, effective_to, read_from_disk, &changed_files, cancel_flag,
        );

        // Normally the "to" label is @ (where the working copy sits). When we
        // re-anchored to an orphaned sibling tip, @ is an empty throwaway commit,
        // so label the tip we actually diffed against instead.
        let to_rev = if let Some(head) = &self.head_rev {
            head.as_str()
        } else if orphaned_tip {
            effective_to
        } else {
            "@"
        };
        // The labels and stack position need only the revisions, so their jj
        // calls run while the files are read.
        let (results, ((base_identifier, base_label_str), (_, current_branch_str), stack_position)) =
            std::thread::scope(|scope| {
                let base = scope.spawn(|| self.rev_metadata_no_snapshot(effective_from));
                let to = scope.spawn(|| self.rev_metadata_no_snapshot(to_rev));
                let position = scope.spawn(|| {
                    stack_tip.as_ref().and_then(|tip| {
                        let (current, total) = compute_stack_position(
                            &self.repo_path, &tip.change_id, &self.from_rev,
                        )?;
                        Some(StackPosition { current, total, head_count: tip.head_count })
                    })
                });
                let results = process_files_parallel(&changed_files, cancel_flag, |changed| {
                    process_jj_file(
                        &self.repo_path,
                        effective_from,
                        changed,
                        &binary_files,
                        tip_rev,
                        at_rev,
                        read_from_disk,
                        bookmark_changed_files,
                        highlight_plan.as_deref(),
                        cancel_flag,
                    )
                });
                (results, (joined(base), joined(to), joined(position)))
            });

        if cancel_flag.load(Ordering::Relaxed) {
            anyhow::bail!("refresh cancelled");
        }

        let assembled = assemble_results(results);
        let mut files = assembled.files;
        if let Some(plan) = &highlight_plan {
            plan.stamp_assembled_files(&mut files);
        }
        let all_lines = assembled.lines;

        let metrics = DiffMetrics { total_lines: all_lines.len(), file_count: files.len() };

        let file_links = file_links_for(&files);

        let result = RefreshResult {
            files,
            lines: all_lines,
            base_identifier,
            base_label: Some(base_label_str),
            current_branch: Some(current_branch_str),
            metrics,
            file_links,
            stack_position,
            bookmark_name: bookmark_boundary.map(|b| b.bookmark_name),
            revision_id: None,
            divergence,
            // Populated by the worker thread / initial-load path, not the backend.
        };
        Ok(result)
    }

    /// Changed files and the binary subset. When the working copy is the diff
    /// target (the common case), this reads disk/git without snapshotting.
    /// Explicit `--head` uses `--ignore-working-copy`; stack/orphaned-tip uses
    /// the jj summary and the committed-diff stat.
    fn discover_changes(
        &self,
        effective_from: &str,
        effective_to: &str,
        read_from_disk: bool,
        cancel_flag: &Arc<AtomicBool>,
    ) -> Result<(Vec<ChangedFile>, HashSet<String>)> {
        let changed_files = if read_from_disk {
            self.discover_working_changes(effective_from, cancel_flag)?
        } else if self.head_rev.is_some() {
            self.get_changed_files_no_snapshot(effective_from, effective_to, cancel_flag)?
        } else {
            self.get_changed_files_with_from(effective_from, effective_to, cancel_flag)?
        };

        if cancel_flag.load(Ordering::Relaxed) {
            anyhow::bail!("refresh cancelled");
        }

        let binary_files = if read_from_disk {
            self.working_binary_files(&changed_files)
        } else {
            self.get_binary_files_set(effective_from, effective_to, cancel_flag)
        };

        if cancel_flag.load(Ordering::Relaxed) {
            anyhow::bail!("refresh cancelled");
        }
        Ok((changed_files, binary_files))
    }

    pub(super) fn single_file_diff_anchored(&self, file_path: &str) -> Option<FileDiff> {
        let cancel = Arc::new(AtomicBool::new(false));
        let base_rev = self.base_rev();
        let (fork_point, stack_tip, orphaned) = resolve_fork_and_tips(
            &self.repo_path,
            &self.from_rev,
            self.head_rev.as_deref(),
            &cancel,
        );
        let effective_from = match self.load_diff_base() {
            DiffBase::ForkPoint => fork_point.as_deref().unwrap_or(base_rev.as_ref()),
            DiffBase::TrunkTip => base_rev.as_ref(),
        };
        let at_rev = self
            .head_rev
            .as_deref()
            .or_else(|| orphaned.as_ref().map(|t| t.change_id.as_str()))
            .unwrap_or("@");
        let effective_to = self
            .head_rev
            .as_deref()
            .or_else(|| stack_tip.as_ref().or(orphaned.as_ref()).map(|t| t.change_id.as_str()))
            .unwrap_or("@");
        let read_from_disk = self.head_rev.is_none() && effective_to == "@";

        let changed_files = if read_from_disk {
            self.discover_working_changes(effective_from, &cancel).ok()?
        } else if self.head_rev.is_some() {
            self.get_changed_files_no_snapshot(effective_from, effective_to, &cancel).ok()?
        } else {
            self.get_changed_files_with_from(effective_from, effective_to, &cancel).ok()?
        };
        let changed = changed_files.iter().find(|f| f.path == file_path)?;
        let old_path = changed.old_path.as_deref();

        let base_path = old_path.unwrap_or(file_path);
        let base = file_content_no_snapshot(&self.repo_path, base_path, effective_from, &cancel);

        let at_parent = format!("({at_rev})-");
        let parent = file_content_no_snapshot(&self.repo_path, file_path, &at_parent, &cancel)
            .or_else(|| {
                old_path.and_then(|old| {
                    file_content_no_snapshot(&self.repo_path, old, &at_parent, &cancel)
                })
            });

        let index = if read_from_disk {
            crate::vcs::shared::read_working_file(&self.repo_path, file_path).ok().flatten()
        } else {
            file_content_no_snapshot(&self.repo_path, file_path, at_rev, &cancel)
        };
        let tip_content = stack_tip.as_ref().and_then(|t| {
            file_content_no_snapshot(&self.repo_path, file_path, &t.change_id, &cancel)
        });
        let has_tip = stack_tip.is_some();

        if base.is_none() && index.is_none() && tip_content.is_none() {
            return None;
        }

        let is_binary = if read_from_disk {
            crate::vcs::shared::working_file_is_binary(&self.repo_path, file_path)
        } else {
            self.get_binary_files_set(effective_from, effective_to, &cancel).contains(file_path)
        };
        if is_binary {
            return None;
        }

        let working = if has_tip { tip_content.as_deref() } else { index.as_deref() };

        let mut file_diff = compute_four_way_diff(DiffInput {
            path: file_path,
            base: base.as_deref(),
            head: parent.as_deref(),
            index: index.as_deref(),
            working,
            old_path,
        });

        if let Some(boundary) = resolve_bookmark_boundary_for(
            &self.repo_path,
            &self.from_rev,
            self.target_rev(),
            &cancel,
        ) {
            let in_bookmark = boundary.changed_files.contains(file_path);
            mark_bookmark_provenance(&mut file_diff, in_bookmark);
        }

        if let Some(plan) = JjHighlightPlan::resolve(
            self, effective_from, effective_to, read_from_disk, &changed_files, &cancel,
        ) {
            file_diff.highlight = plan.compute_for_file(
                &self.repo_path,
                &file_diff,
                file_path,
                old_path,
                base.as_deref(),
                working,
                &cancel,
            );
        }

        Some(file_diff)
    }

    /// The display label of `rev`, or `rev` itself when jj cannot say.
    pub(super) fn label_of(&self, rev: &str) -> String {
        let template =
            r#"bookmarks ++ "\0" ++ change_id.short(12) ++ "\0" ++ change_id.shortest(4)"#;
        // No snapshot: the working side is read from disk (see `get_changed_files_with_from` for the exception).
        let args = no_snapshot(&["log", "-r", rev, "-T", template, "--no-graph", "--limit", "1"]);
        match run_jj_with_retry(&self.repo_path, &args, is_transient_error) {
            Ok(output) => parse_rev_metadata(&output.stdout_lossy()).1,
            Err(_) => rev.to_string(),
        }
    }

    pub(super) fn comparison_with(
        &self,
        from_label: String,
        to_label: String,
    ) -> ComparisonContext {
        // stack_position is computed by refresh() and applied via
        // apply_refresh_result — no need to resolve it here too.
        ComparisonContext {
            from_label,
            to_label,
            stack_position: None,
            vcs_backend: VcsBackend::Jj,
            bookmark_name: None,
            divergence: None,
        }
    }
}

/// Wide terminal width for `jj diff --stat` so long paths are never truncated
/// by an inherited `COLUMNS` environment variable or a narrow terminal.
const STAT_COLUMNS: &str = "10000";

pub(super) fn run_jj_stat(
    repo_path: &Path,
    args: &[&str],
    cancel: Arc<AtomicBool>,
) -> std::result::Result<vcs_runner::RunOutput, vcs_runner::RunError> {
    vcs_runner::Cmd::new("jj")
        .in_dir(repo_path)
        .env("COLUMNS", STAT_COLUMNS)
        .args(args)
        .retry(vcs_runner::RetryPolicy::default().when(is_transient_error))
        .cancel(cancel)
        .run()
}

/// The labels and the refresh a one-shot run needs.
///
/// A refresh labels the revision it diffed from and the one it treated as
/// current (the orphaned tip, when re-anchored). Those are the labels the
/// app shows once the refresh is applied, so the comparison is built from
/// them and no further jj process runs. A label the refresh could not read
/// falls back to a lookup.
pub(super) fn comparison_and_refresh(
    vcs: &JjVcs,
    cancel_flag: &Arc<AtomicBool>,
) -> Result<(ComparisonContext, RefreshResult)> {
    let result = vcs.refresh_anchored(cancel_flag)?;
    let from_label = match &result.base_label {
        Some(label) => label.clone(),
        None => vcs.label_of(&vcs.base_rev()),
    };
    let to_label = match &result.current_branch {
        Some(label) => label.clone(),
        None => vcs.label_of(vcs.target_rev()),
    };
    Ok((vcs.comparison_with(from_label, to_label), result))
}

impl JjVcs {
    /// Get changed files between a from revision and effective_to.
    /// The first call per refresh triggers the working copy auto-snapshot;
    /// all subsequent commands use `--ignore-working-copy`.
    pub(super) fn get_changed_files_with_from(
        &self,
        from: &str,
        effective_to: &str,
        cancel: &Arc<AtomicBool>,
    ) -> Result<Vec<ChangedFile>> {
        let output = run_jj_with_retry_cancellable(
            &self.repo_path,
            &["diff", "--from", from, "--to", effective_to, "--summary"],
            is_transient_error,
            Arc::clone(cancel),
        )?;
        Ok(parse_jj_summary(&output.stdout_lossy()))
    }

    /// Get changed files between two revisions without snapshotting the working copy.
    pub(super) fn get_changed_files_no_snapshot(
        &self,
        from: &str,
        effective_to: &str,
        cancel: &Arc<AtomicBool>,
    ) -> Result<Vec<ChangedFile>> {
        let args = no_snapshot(&["diff", "--from", from, "--to", effective_to, "--summary"]);
        let output = run_jj_with_retry_cancellable(
            &self.repo_path,
            &args,
            is_transient_error,
            Arc::clone(cancel),
        )?;
        Ok(parse_jj_summary(&output.stdout_lossy()))
    }
}

#[cfg(test)]
mod tests {
    use std::process::Command;

    use super::super::tests::{
        jj_available, jj_out, setup_orphaned_after_abandon, setup_repo_with_remote,
    };

    use super::*;
    use crate::vcs::Vcs;

    fn jj(repo: &Path, args: &[&str]) {
        let output = Command::new("jj").args(args).current_dir(repo).output().unwrap();
        assert!(output.status.success(), "jj {args:?} failed");
    }

    /// The comparison a one-shot run starts with is what the app shows after
    /// applying the refresh: the labels of the revisions the refresh diffed.
    fn comparison_labels(repo: &Path) -> (ComparisonContext, RefreshResult) {
        let vcs = JjVcs::new(repo.to_path_buf()).unwrap();
        let cancel = Arc::new(AtomicBool::new(false));
        let (comparison, refresh) = vcs.comparison_and_refresh(&cancel).unwrap();
        assert_eq!(Some(&comparison.from_label), refresh.base_label.as_ref());
        assert_eq!(Some(&comparison.to_label), refresh.current_branch.as_ref());
        (comparison, refresh)
    }

    #[test]
    fn labels_are_the_refreshs_when_the_stack_sits_on_trunk() {
        if !jj_available() {
            return;
        }
        let (temp, _remote) = setup_repo_with_remote();
        std::fs::write(temp.path().join("s.txt"), "s\n").unwrap();
        jj(temp.path(), &["commit", "-m", "stack"]);
        let vcs = JjVcs::new(temp.path().to_path_buf()).unwrap();
        let (comparison, _) = comparison_labels(temp.path());
        assert_eq!(comparison.from_label, vcs.label_of(&vcs.from_rev));
        assert_eq!(comparison.to_label, vcs.label_of("@"));
    }

    #[test]
    fn labels_are_the_refreshs_when_trunk_moved_on_since_the_fork() {
        if !jj_available() {
            return;
        }
        let (temp, _remote) = setup_repo_with_remote();
        let repo = temp.path();
        std::fs::write(repo.join("s.txt"), "s\n").unwrap();
        jj(repo, &["commit", "-m", "stack"]);
        let stack = jj_out(repo, &["log", "-r", "@-", "--no-graph", "-T", "change_id.short(12)"]);
        jj(repo, &["new", "main", "-m", "upstream"]);
        std::fs::write(repo.join("up.txt"), "up\n").unwrap();
        jj(repo, &["bookmark", "set", "main", "-r", "@"]);
        jj(repo, &["git", "push", "--bookmark", "main"]);
        jj(repo, &["new", &stack]);
        let (comparison, _) = comparison_labels(repo);
        assert_eq!(comparison.to_label, JjVcs::new(repo.to_path_buf()).unwrap().label_of("@"));
    }

    #[test]
    fn to_label_names_the_orphaned_tip_not_the_empty_working_copy() {
        if !jj_available() {
            return;
        }
        let (temp, _remote, tip) = setup_orphaned_after_abandon();
        let vcs = JjVcs::new(temp.path().to_path_buf()).unwrap();
        let (comparison, _) = comparison_labels(temp.path());
        assert_eq!(comparison.to_label, vcs.label_of(&tip));
        assert_ne!(comparison.to_label, vcs.label_of("@"));
    }

    #[test]
    fn binary_file_with_long_path_is_detected_under_columns_50_and_unset() {
        if !jj_available() {
            return;
        }
        if std::env::var_os("BRANCHDIFF_STAT_COLUMNS_PROBE").is_none() {
            let exe = std::env::current_exe().unwrap();
            let name = "vcs::jj::refresh::tests::binary_file_with_long_path_is_detected_under_columns_50_and_unset";
            for mode in ["50", "unset"] {
                let mut cmd = Command::new(&exe);
                cmd.args(["--exact", name]).env("BRANCHDIFF_STAT_COLUMNS_PROBE", mode);
                if mode == "unset" {
                    cmd.env_remove("COLUMNS");
                } else {
                    cmd.env("COLUMNS", mode);
                }
                let out = cmd.output().unwrap();
                let stdout = String::from_utf8_lossy(&out.stdout);
                assert!(
                    out.status.success() && stdout.contains("1 passed"),
                    "probe ({mode}) failed:\nstdout: {stdout}\nstderr: {}",
                    String::from_utf8_lossy(&out.stderr)
                );
            }
            return;
        }

        let (temp, _remote) = setup_repo_with_remote();
        let repo = temp.path();
        let long_rel = "deeply/nested/directory/structure/with/a/very/long/subpath/that/exceeds/fifty/and/one/hundred/twenty/columns/easily/image_asset.bin";
        assert!(long_rel.len() > 120);
        let full_path = repo.join(long_rel);
        std::fs::create_dir_all(full_path.parent().unwrap()).unwrap();
        std::fs::write(&full_path, b"\x00\x01\x02\xff\x00binary-payload").unwrap();
        jj(repo, &["commit", "-m", "add binary"]);
        std::fs::write(repo.join("tip.txt"), "tip\n").unwrap();
        jj(repo, &["commit", "-m", "stack tip"]);
        // Move `@` to the mid-stack commit so `effective_to` is the committed stack tip
        // (`!= "@"`), exercising `get_binary_files_set` (`jj diff --stat`).
        jj(repo, &["edit", "@--"]);

        let vcs = JjVcs::new(repo.to_path_buf()).unwrap();
        let cancel = Arc::new(AtomicBool::new(false));
        let binaries = vcs.get_binary_files_set(&vcs.from_rev, "@+", &cancel);
        assert!(
            binaries.contains(long_rel),
            "expected full binary path `{long_rel}` in {binaries:?}"
        );
        let refresh = vcs.refresh(&cancel).unwrap();
        let bin_diff = refresh
            .files
            .iter()
            .find(|d| {
                d.lines.first().and_then(|l| l.file_path.as_deref()).is_some_and(|p| p == long_rel)
            })
            .expect("full long binary path must be present in refresh files");
        assert!(
            bin_diff.lines.iter().any(|l| l.content.contains("[binary file]")),
            "long-path binary file must be marked [binary file], got: {:?}",
            bin_diff.lines
        );
    }

    #[test]
    fn linked_go_handler_and_test_are_paired() {
        if !jj_available() {
            return;
        }
        let (temp, _remote) = setup_repo_with_remote();
        let repo = temp.path();
        std::fs::write(repo.join("handler.go"), "package p\n").unwrap();
        std::fs::write(repo.join("handler_test.go"), "package p\n").unwrap();
        let vcs = JjVcs::new(repo.to_path_buf()).unwrap();
        let cancel = Arc::new(AtomicBool::new(false));
        let refresh = vcs.refresh(&cancel).unwrap();
        assert_eq!(
            refresh.file_links.get("handler.go").map(String::as_str),
            Some("handler_test.go")
        );
        assert_eq!(
            refresh.file_links.get("handler_test.go").map(String::as_str),
            Some("handler.go")
        );
        assert!(!refresh.file_links.contains_key("xyzzy"));
        assert!(!refresh.file_links.contains_key(""));
    }

    #[test]
    fn head_at_sign_ignores_unsnapshotted_edits() {
        if !jj_available() {
            return;
        }
        let (temp, _remote) = setup_repo_with_remote();
        let repo = temp.path();
        std::fs::write(repo.join("file.txt"), "snapshotted\n").unwrap();
        jj(repo, &["describe", "-m", "snap"]);
        // After this write, no jj command: it would snapshot the dirty line into `@`.
        std::fs::write(repo.join("file.txt"), "snapshotted\ndirty-line\n").unwrap();
        let vcs = JjVcs::with_options(
            repo.to_path_buf(),
            crate::vcs::VcsOptions { base: None, head: Some("@"), highlight: None },
        )
        .unwrap();
        let single = vcs.single_file_diff("file.txt").expect("file.txt");
        assert!(
            single.lines.iter().any(|l| l.content == "snapshotted"),
            "{:?}",
            single.lines.iter().map(|l| l.content.as_str()).collect::<Vec<_>>()
        );
        assert!(
            !single.lines.iter().any(|l| l.content.contains("dirty")),
            "unsnapshotted bytes must stay out of --head @: {:?}",
            single.lines.iter().map(|l| l.content.as_str()).collect::<Vec<_>>()
        );
    }

    #[cfg(unix)]
    fn find_on_path(name: &str) -> PathBuf {
        let path_var = std::env::var_os("PATH").expect("PATH");
        for dir in std::env::split_paths(&path_var) {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return candidate;
            }
        }
        panic!("binary `{name}` not found on PATH");
    }

    #[cfg(unix)]
    fn run_with_vcs_log_stubs(test_name: &str) {
        use std::os::unix::fs::PermissionsExt;

        let stub_dir = tempfile::tempdir().unwrap();
        let log_file = stub_dir.path().join("vcs.log");
        std::fs::write(&log_file, "").unwrap();
        for bin in ["jj", "git"] {
            let real = find_on_path(bin);
            let script = format!(
                "#!/bin/sh\nprintf '%s %s\\n' \"{bin}\" \"$*\" >> \"$BRANCHDIFF_VCS_LOG\"\nexec \"{}\" \"$@\"\n",
                real.display()
            );
            let dst = stub_dir.path().join(bin);
            std::fs::write(&dst, script).unwrap();
            let mut perms = std::fs::metadata(&dst).unwrap().permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(&dst, perms).unwrap();
        }
        let orig_path = std::env::var_os("PATH").unwrap_or_default();
        let mut paths = vec![stub_dir.path().to_path_buf()];
        paths.extend(std::env::split_paths(&orig_path));
        let joined_path = std::env::join_paths(paths).unwrap();

        let exe = std::env::current_exe().unwrap();
        let out = Command::new(&exe)
            .args(["--exact", test_name, "--nocapture"])
            .env("PATH", joined_path)
            .env("BRANCHDIFF_VCS_LOG", &log_file)
            .env("JJ_USER", "Test")
            .env("JJ_EMAIL", "test@example.com")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            out.status.success() && stdout.contains("1 passed"),
            "probe {test_name} failed:\nstdout:\n{stdout}\nstderr:\n{stderr}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn refresh_batches_git_blob_reads_instead_of_per_file_jj_file_show() {
        use crate::diff::LineSource;

        if !jj_available() {
            return;
        }
        let Some(log_path) = std::env::var_os("BRANCHDIFF_VCS_LOG") else {
            run_with_vcs_log_stubs(
                "vcs::jj::refresh::tests::refresh_batches_git_blob_reads_instead_of_per_file_jj_file_show",
            );
            return;
        };
        let log_path = PathBuf::from(log_path);

        // 1. Colocated repo with base != parent (2 commits above local `main`):
        //    edits, multi-stage edits, rename+edit, deletion, and additions.
        let temp = tempfile::TempDir::new().unwrap();
        let repo = temp.path();
        jj(repo, &["git", "init", "--colocate"]);
        std::fs::write(repo.join("edit_a.txt"), "a1\na2\n").unwrap();
        std::fs::write(repo.join("edit_b.txt"), "b1\nb2\n").unwrap();
        std::fs::write(repo.join("edit_c.txt"), "c1\nc2\n").unwrap();
        std::fs::write(repo.join("rename_old.txt"), "r1\nr2\nr3\nr4\n").unwrap();
        std::fs::write(repo.join("delete_me.txt"), "gone1\ngone2\n").unwrap();
        jj(repo, &["commit", "-m", "seed"]);
        jj(repo, &["bookmark", "set", "main", "-r", "@-"]);

        // First branch commit (will be `(@)-`, distinct from `main`).
        std::fs::write(repo.join("edit_a.txt"), "a1\na2-committed\n").unwrap();
        jj(repo, &["commit", "-m", "committed edit"]);

        // Working copy edits: edit, rename+edit, delete, add.
        std::fs::write(repo.join("edit_a.txt"), "a1\na2-committed\na3-staged\n").unwrap();
        std::fs::write(repo.join("edit_b.txt"), "b1\nb2-staged\n").unwrap();
        std::fs::write(repo.join("edit_c.txt"), "c1\nc2-staged\n").unwrap();
        std::fs::rename(repo.join("rename_old.txt"), repo.join("rename_new.txt")).unwrap();
        std::fs::write(repo.join("rename_new.txt"), "r1\nr2\nr3\nr4-renamed\n").unwrap();
        std::fs::remove_file(repo.join("delete_me.txt")).unwrap();
        std::fs::write(repo.join("added_1.txt"), "new-one\n").unwrap();
        std::fs::write(repo.join("added_2.txt"), "new-two\n").unwrap();

        let vcs = JjVcs::new(repo.to_path_buf()).unwrap();
        let cancel = Arc::new(AtomicBool::new(false));
        std::fs::write(&log_path, "").unwrap();
        let refresh = vcs.refresh(&cancel).unwrap();
        let log = std::fs::read_to_string(&log_path).unwrap();

        let jj_file_shows: Vec<&str> =
            log.lines().filter(|l| l.starts_with("jj ") && l.contains("file show")).collect();
        let git_cat_batches: Vec<&str> =
            log.lines().filter(|l| l.starts_with("git ") && l.contains("cat-file --batch")).collect();
        assert!(
            jj_file_shows.is_empty(),
            "expected 0 `jj file show` calls on git-backed jj refresh, got {}:\n{log}",
            jj_file_shows.len()
        );
        assert!(
            (1..=2).contains(&git_cat_batches.len()),
            "expected 1..=2 `git cat-file --batch` calls, got {}:\n{log}",
            git_cat_batches.len()
        );

        let find_file = |name: &str| {
            refresh
                .files
                .iter()
                .find(|f| f.lines.first().and_then(|l| l.file_path.as_deref()) == Some(name))
                .unwrap_or_else(|| panic!("missing diff for {name}"))
        };
        let edit_a = find_file("edit_a.txt");
        assert!(
            edit_a.lines.iter().any(|l| l.source == LineSource::Committed && l.content == "a2-committed"),
            "edit_a should retain Committed provenance: {:?}",
            edit_a.lines
        );
        assert!(
            edit_a.lines.iter().any(|l| l.source == LineSource::Staged && l.content == "a3-staged"),
            "edit_a should retain Staged provenance: {:?}",
            edit_a.lines
        );
        let renamed = find_file("rename_new.txt");
        assert!(
            renamed.lines[0].content.contains("rename_old.txt"),
            "rename header should reference old path: {:?}",
            renamed.lines[0]
        );
        assert!(renamed.lines.iter().any(|l| l.content == "r4-renamed"));
        let deleted = find_file("delete_me.txt");
        assert!(deleted.lines[0].content.contains("(deleted"));
        assert!(deleted.lines.iter().any(|l| l.content == "gone1"));
        assert!(find_file("added_1.txt").lines.iter().any(|l| l.content == "new-one"));
        assert!(find_file("added_2.txt").lines.iter().any(|l| l.content == "new-two"));

        // 2. Secondary workspace (no local `.git` dir; `.jj/repo` points to shared repo).
        let ws_parent = tempfile::tempdir().unwrap();
        let ws_dir = ws_parent.path().join("secondary");
        jj(repo, &["workspace", "add", &ws_dir.to_string_lossy()]);
        std::fs::write(ws_dir.join("edit_a.txt"), "a1\nws-edit-a\n").unwrap();
        std::fs::write(ws_dir.join("edit_b.txt"), "b1\nws-edit-b\n").unwrap();
        std::fs::write(ws_dir.join("edit_c.txt"), "c1\nws-edit-c\n").unwrap();
        std::fs::remove_file(ws_dir.join("delete_me.txt")).unwrap();
        std::fs::write(ws_dir.join("ws_added.txt"), "ws-new\n").unwrap();

        let ws_vcs = JjVcs::new(ws_dir.clone()).unwrap();
        assert!(!ws_dir.join(".git").exists(), "secondary workspace has no local .git");
        std::fs::write(&log_path, "").unwrap();
        let ws_refresh = ws_vcs.refresh(&cancel).unwrap();
        let ws_log = std::fs::read_to_string(&log_path).unwrap();

        let ws_file_shows: Vec<&str> =
            ws_log.lines().filter(|l| l.starts_with("jj ") && l.contains("file show")).collect();
        let ws_cat_batches: Vec<&str> = ws_log
            .lines()
            .filter(|l| l.starts_with("git ") && l.contains("cat-file --batch"))
            .collect();
        assert!(
            ws_file_shows.is_empty(),
            "expected 0 `jj file show` calls in secondary workspace, got {}:\n{ws_log}",
            ws_file_shows.len()
        );
        assert!(
            !ws_cat_batches.is_empty(),
            "expected `git cat-file --batch` in secondary workspace:\n{ws_log}"
        );
        let ws_find = |name: &str| {
            ws_refresh
                .files
                .iter()
                .find(|f| f.lines.first().and_then(|l| l.file_path.as_deref()) == Some(name))
                .unwrap_or_else(|| panic!("secondary workspace missing diff for {name}"))
        };
        assert!(ws_find("edit_a.txt").lines.iter().any(|l| l.content == "ws-edit-a"));
        assert!(ws_find("delete_me.txt").lines[0].content.contains("(deleted"));
        assert!(ws_find("ws_added.txt").lines.iter().any(|l| l.content == "ws-new"));
    }
}
