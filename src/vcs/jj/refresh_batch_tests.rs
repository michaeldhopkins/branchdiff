//! Regression tests for batched jj historical reads: symlink handling across
//! repo layouts and full-refresh vs single-file-refresh parity over odd entries.

#![cfg(unix)]

use std::os::unix::fs::symlink;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use crate::diff::{FileDiff, LineSource};
use crate::file_list::{self, FileEntry, FileStatus};
use crate::vcs::jj::JjVcs;
use crate::vcs::jj::tests::jj_available;
use crate::vcs::{Vcs, VcsOptions};

fn jj(repo: &Path, args: &[&str]) {
    let output = Command::new("jj")
        .args(args)
        .current_dir(repo)
        .env("JJ_USER", "Test")
        .env("JJ_EMAIL", "test@example.com")
        .output()
        .expect("spawn jj");
    assert!(
        output.status.success(),
        "jj {args:?} failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[derive(Debug, PartialEq, Eq)]
struct LineSnapshot {
    source: LineSource,
    prefix: char,
    content: String,
    old_content: Option<String>,
    old_line_number: Option<u32>,
    line_number: Option<usize>,
}

fn snapshot_diff(diff: &FileDiff) -> (Option<String>, Vec<LineSnapshot>) {
    let lines = diff
        .lines
        .iter()
        .map(|l| LineSnapshot {
            source: l.source,
            prefix: l.prefix,
            content: l.content.clone(),
            old_content: l.old_content.clone(),
            old_line_number: l.old_line_number,
            line_number: l.line_number,
        })
        .collect();
    (diff.old_path.clone(), lines)
}

fn diff_for<'a>(files: &'a [FileDiff], path: &str) -> Option<&'a FileDiff> {
    files.iter().find(|f| f.lines.first().and_then(|l| l.file_path.as_deref()) == Some(path))
}

fn entry_for(files: &[FileDiff], path: &str) -> Option<FileEntry> {
    file_list::entries(files).into_iter().find(|e| e.path == path)
}

fn assert_no_link_targets_in_diff(files: &[FileDiff], forbidden: &[&str], context: &str) {
    for file in files {
        let header = file.lines.first().map(|l| l.content.as_str()).unwrap_or("");
        for line in file.lines.iter().skip(1) {
            for target in forbidden {
                assert!(
                    !line.content.contains(target),
                    "{context}: symlink target `{target}` leaked into diff of `{header}`: {:?}",
                    file.lines
                );
            }
        }
    }
}

#[test]
fn symlinks_in_colocated_repo_never_leak_link_targets_or_phantom_deletions() {
    if !jj_available() {
        return;
    }

    let tmp = tempfile::tempdir().expect("tempdir");
    let repo = tmp.path();
    jj(repo, &["git", "init", "--colocate"]);

    std::fs::write(repo.join("target_a.txt"), "target_a_content\n").unwrap();
    std::fs::write(repo.join("target_b.txt"), "target_b_content\n").unwrap();
    std::fs::create_dir(repo.join("folder")).unwrap();
    std::fs::write(repo.join("folder/inside.txt"), "inside\n").unwrap();
    std::fs::write(repo.join("reg_to_link"), "was_regular\n").unwrap();
    symlink("target_a.txt", repo.join("link_to_file")).unwrap();
    symlink("nonexistent_a", repo.join("link_dangling")).unwrap();
    symlink("folder", repo.join("link_to_dir")).unwrap();
    symlink("target_a.txt", repo.join("link_deleted")).unwrap();
    symlink("target_a.txt", repo.join("link_to_reg")).unwrap();
    jj(repo, &["commit", "-m", "base"]);
    jj(repo, &["bookmark", "set", "main", "-r", "@-"]);

    // Commit changes to symlinks in `@-`.
    std::fs::remove_file(repo.join("link_to_file")).unwrap();
    symlink("target_b.txt", repo.join("link_to_file")).unwrap();
    std::fs::remove_file(repo.join("link_dangling")).unwrap();
    symlink("nonexistent_b", repo.join("link_dangling")).unwrap();
    std::fs::remove_file(repo.join("link_deleted")).unwrap();
    std::fs::remove_file(repo.join("link_to_reg")).unwrap();
    std::fs::write(repo.join("link_to_reg"), "now_regular\n").unwrap();
    std::fs::remove_file(repo.join("reg_to_link")).unwrap();
    symlink("target_a.txt", repo.join("reg_to_link")).unwrap();
    symlink("target_b.txt", repo.join("link_added")).unwrap();
    jj(repo, &["commit", "-m", "symlink transitions"]);

    // Working copy (`@`) adds another edit on top.
    std::fs::remove_file(repo.join("link_to_file")).unwrap();
    symlink("target_a.txt", repo.join("link_to_file")).unwrap();
    std::fs::remove_file(repo.join("link_dangling")).unwrap();
    symlink("nonexistent_c", repo.join("link_dangling")).unwrap();

    let forbidden =
        ["target_a.txt", "target_b.txt", "nonexistent_a", "nonexistent_b", "nonexistent_c"];

    // 1. Working-copy refresh
    let vcs = JjVcs::new(repo.to_path_buf()).unwrap();
    let cancel = Arc::new(AtomicBool::new(false));
    let refresh = vcs.refresh(&cancel).unwrap();
    assert_no_link_targets_in_diff(&refresh.files, &forbidden, "colocated working copy");

    let entries = file_list::entries(&refresh.files);
    assert!(
        entry_for(&refresh.files, "link_dangling").is_none(),
        "dangling symlink must not become a phantom deletion: {entries:?}"
    );
    assert!(
        entry_for(&refresh.files, "link_deleted").is_none(),
        "deleted symlink must not show a link-target deletion: {entries:?}"
    );
    assert!(
        entry_for(&refresh.files, "link_to_dir").is_none(),
        "directory symlink must not become a phantom deletion: {entries:?}"
    );

    let added = entry_for(&refresh.files, "link_added").expect("link_added");
    assert_eq!(added.status, FileStatus::Added, "link_added: {added:?}");
    assert_eq!((added.additions, added.deletions), (1, 0));

    let to_file = entry_for(&refresh.files, "link_to_file").expect("link_to_file");
    assert_eq!(to_file.status, FileStatus::Added, "link_to_file: {to_file:?}");
    assert_eq!((to_file.additions, to_file.deletions), (1, 0));

    // 2. `--head @` refresh (historical commits on both sides)
    jj(repo, &["status"]);
    let head_vcs = JjVcs::with_options(
        repo.to_path_buf(),
        VcsOptions { base: None, head: Some("@"), highlight: None },
    )
    .unwrap();
    let head_refresh = head_vcs.refresh(&cancel).unwrap();
    assert_no_link_targets_in_diff(&head_refresh.files, &forbidden, "colocated --head @");

    let head_entries = file_list::entries(&head_refresh.files);
    let head_paths: Vec<&str> = head_entries.iter().map(|e| e.path.as_str()).collect();
    assert_eq!(
        head_paths,
        vec!["link_to_reg", "reg_to_link"],
        "only regular-file transitions should appear in --head @: {head_entries:?}"
    );
    let head_reg_to_link = diff_for(&head_refresh.files, "reg_to_link").expect("head reg_to_link");
    assert!(
        !head_reg_to_link.lines[0].content.contains("(deleted"),
        "reg_to_link in --head @ should match pre-batch non-deleted header: {:?}",
        head_reg_to_link.lines[0]
    );

    // 3. Secondary workspace at the symlink-transitions commit (disk-walk path)
    assert_secondary_workspace_symlinks(repo, &forbidden);
}

fn assert_secondary_workspace_symlinks(repo: &Path, forbidden: &[&str]) {
    let tmp_ws = tempfile::tempdir().expect("ws tempdir");
    let ws_dir = tmp_ws.path().join("secondary");
    jj(repo, &["workspace", "add", "-r", "@-", &ws_dir.to_string_lossy()]);
    let ws_vcs = JjVcs::new(ws_dir).unwrap();
    let cancel = Arc::new(AtomicBool::new(false));
    let ws_refresh = ws_vcs.refresh(&cancel).unwrap();
    assert_no_link_targets_in_diff(&ws_refresh.files, forbidden, "secondary workspace");
    assert!(entry_for(&ws_refresh.files, "link_dangling").is_none());
    assert!(entry_for(&ws_refresh.files, "link_deleted").is_none());
    assert!(entry_for(&ws_refresh.files, "link_to_dir").is_none());
    let ws_reg_to_link = diff_for(&ws_refresh.files, "reg_to_link").expect("ws reg_to_link");
    assert!(
        ws_reg_to_link
            .lines
            .iter()
            .any(|l| l.source == LineSource::DeletedBase && l.content == "was_regular"),
        "ws reg_to_link should preserve DeletedBase: {:?}",
        ws_reg_to_link.lines
    );
    assert!(
        ws_reg_to_link.lines.iter().any(|l| l.is_addition() && l.content == "target_a_content"),
        "ws reg_to_link should show target_a_content addition: {:?}",
        ws_reg_to_link.lines
    );
    let ws_link_to_reg = diff_for(&ws_refresh.files, "link_to_reg").expect("ws link_to_reg");
    assert!(
        ws_link_to_reg
            .lines
            .iter()
            .any(|l| l.source == LineSource::Committed && l.content == "now_regular"),
        "ws link_to_reg should show Committed now_regular: {:?}",
        ws_link_to_reg.lines
    );
}

#[test]
fn clean_secondary_workspace_and_non_colocated_repo_with_symlinks_have_no_phantom_deletions() {
    if !jj_available() {
        return;
    }

    let seed_symlinks = |repo: &Path| {
        std::fs::write(repo.join("real.txt"), "hello\n").unwrap();
        std::fs::create_dir(repo.join("subdir")).unwrap();
        std::fs::write(repo.join("subdir/child.txt"), "child\n").unwrap();
        symlink("real.txt", repo.join("untouched_file_link")).unwrap();
        symlink("subdir", repo.join("untouched_dir_link")).unwrap();
        symlink("does_not_exist", repo.join("untouched_dangling_link")).unwrap();
        jj(repo, &["commit", "-m", "base"]);
        jj(repo, &["bookmark", "set", "main", "-r", "@-"]);
    };

    let assert_clean_symlink_workspace = |dir: &Path, label: &str| {
        let vcs = JjVcs::new(dir.to_path_buf()).unwrap();
        let cancel = Arc::new(AtomicBool::new(false));
        let refresh = vcs.refresh(&cancel).unwrap();
        assert_no_link_targets_in_diff(
            &refresh.files,
            &["real.txt", "subdir", "does_not_exist"],
            label,
        );
        let entries = file_list::entries(&refresh.files);
        assert_eq!(entries.len(), 1, "{label}: expected only untouched_file_link, got {entries:?}");
        assert_eq!(entries[0].path, "untouched_file_link");
        assert_eq!(entries[0].status, FileStatus::Added);
        assert_eq!((entries[0].additions, entries[0].deletions), (1, 0));
    };

    // Case 1: Clean secondary workspace
    let tmp_primary = tempfile::tempdir().expect("primary tempdir");
    jj(tmp_primary.path(), &["git", "init", "--colocate"]);
    seed_symlinks(tmp_primary.path());

    let tmp_ws = tempfile::tempdir().expect("ws tempdir");
    let ws_dir = tmp_ws.path().join("secondary");
    jj(tmp_primary.path(), &["workspace", "add", &ws_dir.to_string_lossy()]);
    assert_clean_symlink_workspace(&ws_dir, "clean secondary workspace");

    // Case 2: Clean `--no-colocate` repo
    let tmp_nocolocate = tempfile::tempdir().expect("nocolocate tempdir");
    jj(tmp_nocolocate.path(), &["git", "init", "--no-colocate"]);
    seed_symlinks(tmp_nocolocate.path());
    assert_clean_symlink_workspace(tmp_nocolocate.path(), "clean non-colocated repo");
}

fn assert_full_and_single_agree(vcs: &dyn Vcs, paths: &[&str], label: &str) {
    let cancel = Arc::new(AtomicBool::new(false));
    let full = vcs.refresh(&cancel).expect("full refresh");

    for &path in paths {
        let full_diff = diff_for(&full.files, path);
        let single_diff = vcs.single_file_diff(path);

        let full_entry = full_diff.and_then(|d| file_list::entries(std::slice::from_ref(d)).pop());
        let single_entry =
            single_diff.as_ref().and_then(|d| file_list::entries(std::slice::from_ref(d)).pop());
        assert_eq!(
            single_entry, full_entry,
            "{label}: file_list entry mismatch for `{path}`\nfull={full_diff:?}\nsingle={single_diff:?}"
        );

        match (full_diff, single_diff.as_ref()) {
            (Some(f), Some(s)) => {
                assert_eq!(
                    snapshot_diff(s),
                    snapshot_diff(f),
                    "{label}: diff lines mismatch for `{path}`"
                );
            }
            (Some(f), None) => {
                let has_rows = f.lines.iter().any(|l| l.source != LineSource::FileHeader);
                assert!(
                    !has_rows,
                    "{label}: full refresh had diff rows for `{path}` but single_file_diff returned None: {:?}",
                    f.lines
                );
            }
            (None, Some(s)) => {
                let has_rows = s.lines.iter().any(|l| l.source != LineSource::FileHeader);
                assert!(
                    !has_rows,
                    "{label}: single_file_diff had diff rows for `{path}` but full refresh omitted it: {:?}",
                    s.lines
                );
            }
            (None, None) => {}
        }
    }
}

#[test]
fn full_refresh_and_single_file_diff_agree_across_odd_entries_table() {
    if !jj_available() {
        return;
    }

    let tmp = tempfile::tempdir().expect("tempdir");
    let repo = tmp.path();
    jj(repo, &["git", "init", "--colocate"]);

    let special_modified = [
        "-dash.txt", "a:b.txt", "a'b.txt", "a^b.txt", "a~1.txt", " leading.txt", "trailing.txt ",
        "has\ttab.txt", "sub/nested:file~1.txt",
    ];

    std::fs::create_dir_all(repo.join("sub")).unwrap();
    std::fs::create_dir_all(repo.join("folder")).unwrap();
    std::fs::write(repo.join("folder/inside.txt"), "inside\n").unwrap();
    std::fs::write(repo.join("target.txt"), "target_body\n").unwrap();
    for path in special_modified {
        std::fs::write(repo.join(path), format!("base line for {path}\nshared\n")).unwrap();
    }
    std::fs::write(repo.join("deleted.txt"), "old_deleted\n").unwrap();
    std::fs::write(repo.join("reg_to_link"), "was_regular\n").unwrap();
    symlink("target.txt", repo.join("link_to_file")).unwrap();
    symlink("no_such_target", repo.join("link_dangling")).unwrap();
    symlink("folder", repo.join("link_to_dir")).unwrap();
    symlink("target.txt", repo.join("link_to_reg")).unwrap();
    jj(repo, &["commit", "-m", "base"]);
    jj(repo, &["bookmark", "set", "main", "-r", "@-"]);

    // Intermediate commit (`@-`) distinct from `main`.
    for path in special_modified {
        std::fs::write(repo.join(path), format!("committed line for {path}\nshared\n")).unwrap();
    }
    std::fs::remove_file(repo.join("link_to_reg")).unwrap();
    std::fs::write(repo.join("link_to_reg"), "now_regular\n").unwrap();
    std::fs::remove_file(repo.join("reg_to_link")).unwrap();
    symlink("target.txt", repo.join("reg_to_link")).unwrap();
    jj(repo, &["commit", "-m", "middle"]);

    // Working-copy edits (`@`).
    for path in special_modified {
        std::fs::write(repo.join(path), format!("working line for {path}\nshared\n")).unwrap();
    }
    std::fs::remove_file(repo.join("deleted.txt")).unwrap();
    std::fs::write(repo.join("added.txt"), "brand_new\n").unwrap();
    std::fs::remove_file(repo.join("link_to_file")).unwrap();
    symlink("target.txt", repo.join("link_to_file")).unwrap();
    std::fs::remove_file(repo.join("link_dangling")).unwrap();
    symlink("still_missing", repo.join("link_dangling")).unwrap();

    let all_paths: Vec<&str> = special_modified
        .into_iter()
        .chain([
            "deleted.txt", "added.txt", "link_to_file", "link_dangling", "link_to_dir",
            "link_to_reg", "reg_to_link",
        ])
        .collect();

    let vcs = JjVcs::new(repo.to_path_buf()).unwrap();
    assert_full_and_single_agree(&vcs, &all_paths, "colocated working copy");

    // Verify each fileset-special path is classified as Modified (not Added) on single_file_diff.
    for path in [
        "-dash.txt", "a:b.txt", "a'b.txt", "a^b.txt", "a~1.txt", " leading.txt", "trailing.txt ",
        "sub/nested:file~1.txt",
    ] {
        let diff = vcs.single_file_diff(path).unwrap_or_else(|| panic!("missing `{path}`"));
        let entry = file_list::entries(&[diff]).pop().expect("entry");
        assert_eq!(
            entry.status,
            FileStatus::Modified,
            "single_file_diff misclassified `{path}` as {:?} (dropped base lines)",
            entry.status
        );
    }

    // Snapshot and check `--head @` parity as well.
    jj(repo, &["status"]);
    let head_vcs = JjVcs::with_options(
        repo.to_path_buf(),
        VcsOptions { base: None, head: Some("@"), highlight: None },
    )
    .unwrap();
    assert_full_and_single_agree(&head_vcs, &all_paths, "colocated --head @");
}

#[test]
fn non_git_jj_repo_full_and_single_file_diff_agree_on_special_paths_and_symlinks() {
    if !jj_available() {
        return;
    }

    let tmp = tempfile::tempdir().expect("tempdir");
    let init = Command::new("jj")
        .args(["debug", "init-simple", "repo"])
        .current_dir(tmp.path())
        .env("JJ_USER", "Test")
        .env("JJ_EMAIL", "test@example.com")
        .output()
        .expect("spawn jj init-simple");
    if !init.status.success() {
        return;
    }
    let repo = tmp.path().join("repo");

    let special_paths = ["-dash.txt", "a:b.txt", "a'b.txt", "a^b.txt", "a~1.txt"];
    std::fs::write(repo.join("target.txt"), "target_body\n").unwrap();
    for path in special_paths {
        std::fs::write(repo.join(path), format!("old {path}\nshared\n")).unwrap();
    }
    symlink("target.txt", repo.join("link_file")).unwrap();
    symlink("nowhere", repo.join("link_dead")).unwrap();
    jj(&repo, &["commit", "-m", "base"]);

    for path in special_paths {
        std::fs::write(repo.join(path), format!("new {path}\nshared\n")).unwrap();
    }

    let vcs = JjVcs::new(repo).unwrap();
    let all: Vec<&str> = special_paths.into_iter().chain(["link_file", "link_dead"]).collect();
    assert_full_and_single_agree(&vcs, &all, "non-git init-simple");

    for path in special_paths {
        let diff = vcs.single_file_diff(path).unwrap_or_else(|| panic!("missing `{path}`"));
        let saw_old = diff.lines.iter().any(|l| {
            l.content == format!("old {path}")
                || l.old_content.as_deref() == Some(format!("old {path}").as_str())
        });
        assert!(saw_old, "non-git `{path}` dropped base line: {:?}", diff.lines);
        let entry = file_list::entries(&[diff]).pop().expect("entry");
        assert_eq!(entry.status, FileStatus::Modified, "non-git `{path}`: {entry:?}");
    }
}
