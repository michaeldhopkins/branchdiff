//! `--patch` mode: reading a unified diff from stdin or a file and rendering
//! it with the one-shot formats, plus the conflicting-flag refusals.

use std::io::Write;
use std::process::{Command, Stdio};

use tempfile::TempDir;

const FIXTURE: &str = "diff --git a/hello.txt b/hello.txt\n\
                        index 1234567..89abcde 100644\n\
                        --- a/hello.txt\n\
                        +++ b/hello.txt\n\
                        @@ -1,3 +1,4 @@\n\
                        \x20line one\n\
                        -line two\n\
                        +line two changed\n\
                        \x20line three\n\
                        +line four\n";

fn strip_ansi(text: &str) -> String {
    let mut out = String::new();
    let mut in_escape = false;
    for ch in text.chars() {
        if in_escape {
            if ch == 'm' {
                in_escape = false;
            }
        } else if ch == '\x1b' {
            in_escape = true;
        } else {
            out.push(ch);
        }
    }
    out
}

fn branchdiff(args: &[&str]) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_branchdiff"));
    cmd.args(args);
    cmd
}

#[test]
fn patch_from_stdin_prints_the_expected_text() {
    let dir = TempDir::new().expect("create temp dir");
    let repo_name = dir.path().file_name().unwrap().to_string_lossy().to_string();

    let mut child = branchdiff(&["--patch", "-", "--print"])
        .current_dir(dir.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn branchdiff --patch - --print");
    let mut stdin = child.stdin.take().expect("piped stdin");
    stdin.write_all(FIXTURE.as_bytes()).expect("write fixture to stdin");
    drop(stdin);
    let output = child.wait_with_output().expect("wait for branchdiff");
    assert!(
        output.status.success(),
        "branchdiff --patch - --print failed; stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );

    let text = strip_ansi(&String::from_utf8_lossy(&output.stdout));
    let expected = format!(
        "{repo_name} | patch vs stdin | 1 file | 3 lines\n\
         \n\
         \x20   ── hello.txt ──\n\
         1 1   line one\n\
         2   - line two\n\
         \x20 2 + line two changed\n\
         3 3   line three\n\
         \x20 4 + line four\n"
    );
    assert_eq!(text, expected);
}

#[test]
fn patch_from_a_file_prints_the_expected_text() {
    let dir = TempDir::new().expect("create temp dir");
    let repo_name = dir.path().file_name().unwrap().to_string_lossy().to_string();
    let patch_path = dir.path().join("change.diff");
    std::fs::write(&patch_path, FIXTURE).expect("write fixture patch");

    let output = branchdiff(&["--patch", "change.diff", "--print"])
        .current_dir(dir.path())
        .output()
        .expect("run branchdiff --patch change.diff --print");
    assert!(
        output.status.success(),
        "branchdiff --patch change.diff --print failed; stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );

    let text = strip_ansi(&String::from_utf8_lossy(&output.stdout));
    let expected = format!(
        "{repo_name} | patch vs change.diff | 1 file | 3 lines\n\
         \n\
         \x20   ── hello.txt ──\n\
         1 1   line one\n\
         2   - line two\n\
         \x20 2 + line two changed\n\
         3 3   line three\n\
         \x20 4 + line four\n"
    );
    assert_eq!(text, expected);
}

#[test]
fn patch_combines_with_html() {
    let mut child = branchdiff(&["--patch", "-", "--html"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn branchdiff --patch - --html");
    let mut stdin = child.stdin.take().expect("piped stdin");
    stdin.write_all(FIXTURE.as_bytes()).expect("write fixture to stdin");
    drop(stdin);
    let output = child.wait_with_output().expect("wait for branchdiff");
    assert!(
        output.status.success(),
        "branchdiff --patch - --html failed; stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );

    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("<html"), "stdout missing <html:\n{stdout}");
    assert!(stdout.contains("line two changed"), "stdout missing the changed line:\n{stdout}");
}

#[test]
fn patch_is_refused_with_repository_options() {
    for args in [
        vec!["--patch", "-", "--head", "feature"],
        vec!["--patch", "-", "--base", "main"],
        vec!["--patch", "-", "--highlight", "main..feature"],
        vec!["--patch", "-", "--no-auto-fetch"],
        vec!["--patch", "-", "--benchmark", "10"],
        vec!["--patch", "-", "/some/repo"],
    ] {
        let output = branchdiff(&args).output().expect("run branchdiff");
        assert!(!output.status.success(), "{args:?} should be refused for --patch");
        let stderr = String::from_utf8_lossy(&output.stderr).to_string();
        assert!(
            stderr.contains("cannot be used with") || stderr.contains("cannot be used together"),
            "{args:?} refusal should explain the conflict; stderr:\n{stderr}"
        );
    }
}

#[test]
fn patch_is_refused_with_diff_files_and_fingerprint_with_a_clear_message() {
    for flag in ["--diff", "--files", "--fingerprint"] {
        let output = branchdiff(&["--patch", "-", flag]).output().expect("run branchdiff");
        assert!(!output.status.success(), "--patch {flag} should be refused");
        let stderr = String::from_utf8_lossy(&output.stderr).to_string();
        assert!(
            stderr.contains("--patch cannot be combined with") && stderr.contains(flag),
            "--patch {flag} refusal should name both flags; stderr:\n{stderr}"
        );
    }
}

#[test]
fn malformed_patch_input_reports_its_line_number() {
    let mut child = branchdiff(&["--patch", "-", "--print"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn branchdiff --patch - --print");
    let mut stdin = child.stdin.take().expect("piped stdin");
    stdin.write_all(b"this is not a diff\n").expect("write garbage to stdin");
    drop(stdin);
    let output = child.wait_with_output().expect("wait for branchdiff");

    assert!(!output.status.success(), "garbage input should be an error");
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();
    assert!(
        stderr.contains("line 1") && stderr.contains("header"),
        "error should name line 1 and the problem; stderr:\n{stderr}"
    );
}

#[test]
fn hostile_hunk_header_numbers_are_an_error_not_a_panic() {
    // Start at usize::MAX, counts at usize::MAX, and a start + count that
    // overflows by exactly one: each must give a line-numbered error.
    let inputs = [
        "--- a/x\n+++ b/x\n@@ -18446744073709551615 +18446744073709551615 @@\n-x\n",
        "--- a/x\n+++ b/x\n@@ -1,18446744073709551615 +1,18446744073709551615 @@\n-a\n",
        "--- a/x\n+++ b/x\n@@ -18446744073709551614,2 +1,2 @@\n-x\n-y\n",
    ];
    for input in inputs {
        let mut child = branchdiff(&["--patch", "-", "--print"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn branchdiff --patch - --print");
        let mut stdin = child.stdin.take().expect("piped stdin");
        stdin.write_all(input.as_bytes()).expect("write hostile hunk header to stdin");
        drop(stdin);
        let output = child.wait_with_output().expect("wait for branchdiff");

        assert!(!output.status.success(), "hostile numbers should be an error");
        let stderr = String::from_utf8_lossy(&output.stderr).to_string();
        assert!(
            !stderr.contains("panicked"),
            "hostile numbers must never panic; stderr:\n{stderr}"
        );
        assert!(
            stderr.contains("line 3") && stderr.contains("impossible hunk header"),
            "error should name the hunk header's line; stderr:\n{stderr}"
        );
    }
}

#[test]
fn an_oversized_patch_is_refused_rather_than_read() {
    let mut child = branchdiff(&["--patch", "-", "--print"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn branchdiff --patch - --print");
    let mut stdin = child.stdin.take().expect("piped stdin");
    let chunk = [b'x'; 64 * 1024];
    for _ in 0..(branchdiff::patch_input::MAX_PATCH_BYTES / (64 * 1024) + 2) {
        if stdin.write_all(&chunk).is_err() {
            break; // the reader side hung up after refusing the input
        }
    }
    drop(stdin);
    let output = child.wait_with_output().expect("wait for branchdiff");

    assert!(!output.status.success(), "oversized input should be an error");
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();
    assert!(
        stderr.contains("exceeds") && stderr.to_lowercase().contains("limit"),
        "error should explain the size limit; stderr:\n{stderr}"
    );
}
