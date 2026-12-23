//! Git-compatible unified diff output for the library API and `--diff` CLI.

use std::io::{self, Write};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use anyhow::{Context, Result};

use crate::comments::load_comments;
use crate::comments::patch::prepend_comments_to_raw_patch;
use crate::vcs::{self, Vcs, VcsOptions};

/// Produce raw git-compatible unified diff bytes for the repository at `repo_path`.
///
/// Resolves the same comparison target (`--base`, `--head`) as `branchdiff` and
/// returns lossless diff bytes suitable for `git apply`. Untracked non-ignored
/// files are included without modifying the repository's index.
pub fn unified_diff(repo_path: &Path, options: VcsOptions<'_>) -> Result<Vec<u8>> {
    let canonical = repo_path
        .canonicalize()
        .with_context(|| format!("Failed to resolve repository path {}", repo_path.display()))?;
    let vcs = vcs::detect_with_options(&canonical, options)?;
    vcs.unified_diff(&Arc::new(AtomicBool::new(false)))
}

/// Produce `--diff` CLI output bytes for `vcs`, injecting `#` review comments
/// only when an explicit `--comments` source is provided (no autodetection).
pub fn render_for_cli(
    vcs: &dyn Vcs,
    comments_path: Option<&Path>,
    cancel: &Arc<AtomicBool>,
) -> Result<Vec<u8>> {
    let comments = match comments_path {
        Some(path) => load_comments(Some(path), vcs.repo_path())?,
        None => Vec::new(),
    };
    let raw = vcs.unified_diff(cancel)?;
    Ok(prepend_comments_to_raw_patch(&raw, &comments))
}

/// Write `bytes` to `writer`, exiting quietly on `BrokenPipe`.
pub fn write_diff_to(writer: &mut impl Write, bytes: &[u8]) -> Result<()> {
    match writer.write_all(bytes).and_then(|()| writer.flush()) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::BrokenPipe => Ok(()),
        Err(err) => Err(err.into()),
    }
}

/// Render and write `--diff` output to `writer`, exiting quietly if
/// downstream closes the pipe early.
pub fn print_for_cli(
    vcs: &dyn Vcs,
    comments_path: Option<&Path>,
    writer: &mut impl Write,
) -> Result<()> {
    let cancel = Arc::new(AtomicBool::new(false));
    let bytes = render_for_cli(vcs, comments_path, &cancel)?;
    write_diff_to(writer, &bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    fn run_git(dir: &Path, args: &[&str]) {
        let out = Command::new("git")
            .args(args)
            .current_dir(dir)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()
            .expect("spawn git");
        assert!(
            out.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    fn git_repo_with_changes() -> tempfile::TempDir {
        let tmp = tempfile::tempdir().expect("tempdir");
        let dir = tmp.path();
        run_git(dir, &["init", "-q", "-b", "main"]);
        run_git(dir, &["config", "user.email", "t@example.com"]);
        run_git(dir, &["config", "user.name", "T"]);
        std::fs::write(dir.join("a.txt"), "base\n").unwrap();
        run_git(dir, &["add", "."]);
        run_git(dir, &["commit", "-q", "-m", "base"]);
        std::fs::write(dir.join("a.txt"), "changed\n").unwrap();
        std::fs::write(dir.join("u.txt"), "untracked\n").unwrap();
        tmp
    }

    #[test]
    fn unified_diff_returns_raw_patch_and_rejects_non_repo() {
        let repo = git_repo_with_changes();
        let bytes = unified_diff(repo.path(), VcsOptions::default()).expect("unified_diff");
        let text = String::from_utf8_lossy(&bytes);
        assert!(text.contains("diff --git a/a.txt b/a.txt"), "{text}");
        assert!(text.contains("-base\n+changed\n"), "{text}");
        assert!(text.contains("diff --git a/u.txt b/u.txt"), "{text}");
        assert!(text.contains("+untracked\n"), "{text}");

        let not_a_repo = tempfile::tempdir().expect("tempdir");
        assert!(unified_diff(not_a_repo.path(), VcsOptions::default()).is_err());
    }

    #[test]
    fn render_for_cli_uses_explicit_comments_and_never_autodetects() {
        let repo = git_repo_with_changes();
        std::fs::write(
            repo.path().join(".git/comments.jsonl"),
            "{\"path\":\"a.txt\",\"line\":1,\"body\":\"AUTO_IGNORED\"}\n",
        )
        .unwrap();
        let explicit = repo.path().join(".git/explicit.jsonl");
        std::fs::write(&explicit, "{\"path\":\"a.txt\",\"line\":1,\"body\":\"EXPLICIT_NOTE\"}\n")
            .unwrap();
        let empty = repo.path().join(".git/empty.jsonl");
        std::fs::write(&empty, "").unwrap();

        let vcs = vcs::detect(repo.path()).expect("detect git");
        let cancel = Arc::new(AtomicBool::new(false));

        let plain = render_for_cli(vcs.as_ref(), None, &cancel).expect("render plain");
        let plain_text = String::from_utf8_lossy(&plain);
        assert!(plain_text.contains("diff --git a/a.txt b/a.txt"), "{plain_text}");
        assert!(!plain_text.contains("AUTO_IGNORED"), "{plain_text}");
        assert!(!plain_text.contains("# 💬"), "{plain_text}");

        let from_empty = render_for_cli(vcs.as_ref(), Some(&empty), &cancel).expect("empty");
        assert_eq!(from_empty, plain);

        let with_comments =
            render_for_cli(vcs.as_ref(), Some(&explicit), &cancel).expect("render commented");
        let commented_text = String::from_utf8_lossy(&with_comments);
        let note_at = commented_text.find("# 💬 a.txt · new line 1\n").expect(&commented_text);
        let diff_at = commented_text.find("diff --git a/a.txt b/a.txt").expect(&commented_text);
        assert!(note_at < diff_at, "{commented_text}");
        assert!(commented_text.contains("# │ EXPLICIT_NOTE\n"), "{commented_text}");
    }

    #[test]
    fn print_for_cli_writes_patch_and_ignores_broken_pipe() {
        let repo = git_repo_with_changes();
        let explicit = repo.path().join(".git/explicit.jsonl");
        std::fs::write(&explicit, "{\"path\":\"a.txt\",\"line\":1,\"body\":\"PRINTED\"}\n")
            .unwrap();
        let vcs = vcs::detect(repo.path()).expect("detect git");

        let mut out = Vec::new();
        print_for_cli(vcs.as_ref(), Some(&explicit), &mut out).expect("print_for_cli");
        let text = String::from_utf8_lossy(&out);
        assert!(text.contains("# │ PRINTED\n"), "{text}");
        assert!(text.contains("diff --git a/a.txt b/a.txt"), "{text}");

        print_for_cli(vcs.as_ref(), None, &mut BrokenPipeOnWrite)
            .expect("broken pipe exits quietly");
    }

    struct BrokenPipeOnWrite;

    impl Write for BrokenPipeOnWrite {
        fn write(&mut self, _buf: &[u8]) -> io::Result<usize> {
            Err(io::Error::new(io::ErrorKind::BrokenPipe, "broken pipe on write"))
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    struct BrokenPipeOnFlush;

    impl Write for BrokenPipeOnFlush {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Err(io::Error::new(io::ErrorKind::BrokenPipe, "broken pipe on flush"))
        }
    }

    struct OtherErrorWriter;

    impl Write for OtherErrorWriter {
        fn write(&mut self, _buf: &[u8]) -> io::Result<usize> {
            Err(io::Error::new(io::ErrorKind::PermissionDenied, "denied"))
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn write_diff_to_treats_broken_pipe_as_clean_exit() {
        assert!(write_diff_to(&mut BrokenPipeOnWrite, b"diff --git a/a b/a\n").is_ok());
        assert!(write_diff_to(&mut BrokenPipeOnFlush, b"diff --git a/a b/a\n").is_ok());
    }

    #[test]
    fn write_diff_to_propagates_non_pipe_io_errors() {
        let err = write_diff_to(&mut OtherErrorWriter, b"diff").unwrap_err();
        let io_err = err.downcast_ref::<io::Error>().expect("io::Error");
        assert_eq!(io_err.kind(), io::ErrorKind::PermissionDenied);
    }
}
