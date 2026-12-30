//! Parity tests for `--diff` (and `branchdiff::unified_diff`) against `git diff` / `git apply`.

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use tempfile::TempDir;

#[derive(Debug, Clone, PartialEq, Eq)]
enum TreeEntry {
    File { executable: bool, bytes: Vec<u8> },
    Symlink { target: PathBuf },
}

fn collect_tree(root: &Path, ignored: &[&str]) -> BTreeMap<PathBuf, TreeEntry> {
    let mut map = BTreeMap::new();
    walk_tree(root, root, ignored, &mut map);
    map
}

fn walk_tree(root: &Path, dir: &Path, ignored: &[&str], out: &mut BTreeMap<PathBuf, TreeEntry>) {
    let mut entries: Vec<_> =
        std::fs::read_dir(dir).expect("read_dir").map(|e| e.expect("dir entry")).collect();
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let path = entry.path();
        let rel = path.strip_prefix(root).expect("strip_prefix").to_path_buf();
        let first = rel.components().next().map(|c| c.as_os_str().to_string_lossy().into_owned());
        if matches!(first.as_deref(), Some(".git" | ".jj")) {
            continue;
        }
        if ignored.iter().any(|ig| Path::new(ig) == rel) {
            continue;
        }
        let meta = std::fs::symlink_metadata(&path).expect("symlink_metadata");
        if meta.file_type().is_symlink() {
            let target = std::fs::read_link(&path).expect("read_link");
            out.insert(rel, TreeEntry::Symlink { target });
        } else if meta.is_dir() {
            walk_tree(root, &path, ignored, out);
        } else {
            let executable = (meta.permissions().mode() & 0o111) != 0;
            let bytes = std::fs::read(&path).expect("read file bytes");
            out.insert(rel, TreeEntry::File { executable, bytes });
        }
    }
}

fn git_cmd(dir: &Path, home: &Path) -> Command {
    let mut cmd = Command::new("git");
    cmd.current_dir(dir)
        .env("HOME", home)
        .env("GIT_AUTHOR_NAME", "Test")
        .env("GIT_AUTHOR_EMAIL", "test@example.com")
        .env("GIT_COMMITTER_NAME", "Test")
        .env("GIT_COMMITTER_EMAIL", "test@example.com")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1");
    cmd
}

fn run_git(dir: &Path, home: &Path, args: &[&str]) -> Vec<u8> {
    let out = git_cmd(dir, home).args(args).output().expect("spawn git");
    assert!(
        out.status.success(),
        "git {args:?} failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    out.stdout
}

fn jj_available() -> bool {
    Command::new("jj").arg("--version").output().is_ok_and(|o| o.status.success())
}

fn write_jj_config(home: &Path) -> PathBuf {
    let cfg = home.join("jj.toml");
    std::fs::write(
        &cfg,
        "[user]\nname = \"Test\"\nemail = \"test@example.com\"\n[ui]\ncolor = \"never\"\n",
    )
    .expect("write jj config");
    cfg
}

fn run_jj(dir: &Path, home: &Path, jj_config: &Path, args: &[&str]) -> Vec<u8> {
    let out = Command::new("jj")
        .args(args)
        .current_dir(dir)
        .env("HOME", home)
        .env("JJ_CONFIG", jj_config)
        .env("JJ_USER", "Test")
        .env("JJ_EMAIL", "test@example.com")
        .output()
        .expect("spawn jj");
    assert!(
        out.status.success(),
        "jj {args:?} failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    out.stdout
}

fn run_branchdiff_diff(repo: &Path, home: &Path, extra_args: &[&str]) -> Vec<u8> {
    let path = std::env::var("PATH").expect("PATH");
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_branchdiff"));
    cmd.arg(repo)
        .arg("--diff")
        .arg("--no-auto-fetch")
        .args(extra_args)
        .env_clear()
        .env("PATH", path)
        .env("HOME", home)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1");
    let out = cmd.output().expect("spawn branchdiff --diff");
    assert!(
        out.status.success(),
        "branchdiff --diff {extra_args:?} failed:\nstderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    out.stdout
}

fn apply_patch_to_checkout(base_git_dir: &Path, base_rev: &str, patch: &[u8]) -> TempDir {
    let apply_root = TempDir::new().expect("apply tempdir");
    let work = apply_root.path().join("checkout");
    let home = apply_root.path().join("home");
    std::fs::create_dir_all(&home).expect("mkdir home");
    std::fs::create_dir_all(&work).expect("mkdir checkout");
    run_git(&work, &home, &["init", "-q"]);
    run_git(&work, &home, &["fetch", "-q", base_git_dir.to_str().expect("utf8"), base_rev]);
    run_git(&work, &home, &["checkout", "-q", "FETCH_HEAD"]);

    if !patch.is_empty() {
        let mut child = git_cmd(&work, &home)
            .args(["apply", "--verbose"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn git apply");
        child.stdin.take().expect("stdin").write_all(patch).expect("write patch");
        let out = child.wait_with_output().expect("wait git apply");
        assert!(
            out.status.success(),
            "git apply failed:\nstderr: {}\npatch:\n{}",
            String::from_utf8_lossy(&out.stderr),
            String::from_utf8_lossy(patch)
        );
    }
    apply_root
}

fn assert_git_round_trip(repo: &Path, home: &Path, base_rev: &str, ignored: &[&str]) {
    let patch = run_branchdiff_diff(repo, home, &[]);
    let expected = collect_tree(repo, ignored);
    let applied = apply_patch_to_checkout(repo, base_rev, &patch);
    let actual = collect_tree(&applied.path().join("checkout"), ignored);
    assert_eq!(
        actual,
        expected,
        "applied tree differs from target tree\npatch:\n{}",
        String::from_utf8_lossy(&patch)
    );
}

fn init_git_repo() -> (TempDir, PathBuf, PathBuf) {
    let tmp = TempDir::new().expect("tempdir");
    let home = tmp.path().join("home");
    let repo = tmp.path().join("repo");
    std::fs::create_dir_all(&home).expect("mkdir home");
    std::fs::create_dir_all(&repo).expect("mkdir repo");
    run_git(&repo, &home, &["init", "-q", "-b", "main"]);
    (tmp, home, repo)
}

#[test]
fn audit_1_git_pure_and_modified_renames_round_trip() {
    let (_tmp, home, repo) = init_git_repo();
    std::fs::write(repo.join("pure_old.txt"), "alpha\nbeta\ngamma\n").unwrap();
    std::fs::write(repo.join("mod_old.txt"), "line1\nline2\nline3\nline4\nline5\n").unwrap();
    run_git(&repo, &home, &["add", "."]);
    run_git(&repo, &home, &["commit", "-q", "-m", "base"]);

    run_git(&repo, &home, &["checkout", "-q", "-b", "feature"]);
    run_git(&repo, &home, &["mv", "pure_old.txt", "pure_new.txt"]);
    run_git(&repo, &home, &["mv", "mod_old.txt", "mod_new.txt"]);
    std::fs::write(repo.join("mod_new.txt"), "line1\nline2 changed\nline3\nline4\nline5\n")
        .unwrap();
    run_git(&repo, &home, &["add", "."]);
    run_git(&repo, &home, &["commit", "-q", "-m", "renames"]);

    let patch = run_branchdiff_diff(&repo, &home, &[]);
    let patch_text = String::from_utf8_lossy(&patch);
    assert!(patch_text.contains("rename from pure_old.txt"), "{patch_text}");
    assert!(patch_text.contains("rename to pure_new.txt"), "{patch_text}");
    assert!(patch_text.contains("rename from mod_old.txt"), "{patch_text}");
    assert!(patch_text.contains("rename to mod_new.txt"), "{patch_text}");
    assert_git_round_trip(&repo, &home, "main", &[]);
}

#[test]
fn audit_2_git_modes_symlinks_empty_files_index_and_quoted_paths_round_trip() {
    let (_tmp, home, repo) = init_git_repo();
    std::fs::write(repo.join("script.sh"), "#!/bin/sh\necho hi\n").unwrap();
    std::fs::write(repo.join("to_empty.txt"), "will be emptied\n").unwrap();
    std::fs::write(repo.join("to_fill.txt"), "").unwrap();
    std::fs::write(repo.join("del_empty.txt"), "").unwrap();
    std::fs::write(repo.join("target.txt"), "hello\n").unwrap();
    std::os::unix::fs::symlink("target.txt", repo.join("sym_mod")).unwrap();
    std::fs::write(repo.join("typechange"), "was regular\n").unwrap();
    run_git(&repo, &home, &["add", "."]);
    run_git(&repo, &home, &["commit", "-q", "-m", "base"]);

    run_git(&repo, &home, &["checkout", "-q", "-b", "feature"]);
    // Pure mode change (100644 -> 100755) + new executable file
    let mut perms = std::fs::metadata(repo.join("script.sh")).unwrap().permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(repo.join("script.sh"), perms).unwrap();
    std::fs::write(repo.join("new_exec.sh"), "#!/bin/sh\nexit 0\n").unwrap();
    let mut perms2 = std::fs::metadata(repo.join("new_exec.sh")).unwrap().permissions();
    perms2.set_mode(0o755);
    std::fs::set_permissions(repo.join("new_exec.sh"), perms2).unwrap();

    // Emptied, filled, added empty, deleted empty
    std::fs::write(repo.join("to_empty.txt"), "").unwrap();
    std::fs::write(repo.join("to_fill.txt"), "filled now\n").unwrap();
    std::fs::write(repo.join("new_empty.txt"), "").unwrap();
    std::fs::remove_file(repo.join("del_empty.txt")).unwrap();

    // Symlinks: new, modified target, regular->symlink typechange
    std::os::unix::fs::symlink("script.sh", repo.join("sym_new")).unwrap();
    std::fs::remove_file(repo.join("sym_mod")).unwrap();
    std::os::unix::fs::symlink("new_exec.sh", repo.join("sym_mod")).unwrap();
    std::fs::remove_file(repo.join("typechange")).unwrap();
    std::os::unix::fs::symlink("target.txt", repo.join("typechange")).unwrap();

    // Quoted path (quotes + non-ASCII)
    std::fs::write(repo.join("quote\"and café.txt"), "utf8 path\n").unwrap();

    run_git(&repo, &home, &["add", "-A"]);
    run_git(&repo, &home, &["commit", "-q", "-m", "all metadata cases"]);

    let patch = run_branchdiff_diff(&repo, &home, &[]);
    let patch_text = String::from_utf8_lossy(&patch);
    assert!(patch_text.contains("\nindex "), "missing index header:\n{patch_text}");
    assert!(
        patch_text.contains("\"a/quote\\\"and caf\\303\\251.txt\""),
        "expected git C-quoted path:\n{patch_text}"
    );
    assert_git_round_trip(&repo, &home, "main", &[]);
}

#[test]
fn audit_3_git_binary_files_round_trip() {
    let (_tmp, home, repo) = init_git_repo();
    std::fs::write(repo.join("mod.bin"), [0u8, 1, 2, 255, 254, 10]).unwrap();
    std::fs::write(repo.join("del.bin"), [0x89u8, b'P', b'N', b'G', 0, 1, 2]).unwrap();
    run_git(&repo, &home, &["add", "."]);
    run_git(&repo, &home, &["commit", "-q", "-m", "base"]);

    run_git(&repo, &home, &["checkout", "-q", "-b", "feature"]);
    std::fs::write(repo.join("mod.bin"), [0u8, 9, 8, 255, 0, 42]).unwrap();
    std::fs::remove_file(repo.join("del.bin")).unwrap();
    std::fs::write(repo.join("add.bin"), [0x00u8, 0xff, 0x7f, 0x80, 0x00]).unwrap();
    run_git(&repo, &home, &["add", "-A"]);
    run_git(&repo, &home, &["commit", "-q", "-m", "binaries"]);

    assert_git_round_trip(&repo, &home, "main", &[]);
}

#[test]
fn audit_4_git_no_newline_trailing_ws_crlf_and_non_utf8_round_trip() {
    let (_tmp, home, repo) = init_git_repo();
    std::fs::write(repo.join("nonl.txt"), b"first\nsecond_no_nl").unwrap();
    std::fs::write(repo.join("ws.txt"), b"ctx trailing  \t\nchange me\nend  \n").unwrap();
    std::fs::write(repo.join("ws_only.txt"), b"plain\n").unwrap();
    std::fs::write(repo.join("crlf.txt"), b"one\r\ntwo\r\nthree\r\n").unwrap();
    std::fs::write(repo.join("bytes.dat"), b"head\n\xff\xfe\xfd\ntail\n").unwrap();
    run_git(&repo, &home, &["add", "."]);
    run_git(&repo, &home, &["commit", "-q", "-m", "base"]);

    run_git(&repo, &home, &["checkout", "-q", "-b", "feature"]);
    std::fs::write(repo.join("nonl.txt"), b"first\nchanged_no_nl").unwrap();
    std::fs::write(repo.join("ws.txt"), b"ctx trailing  \t\nchanged line  \nend  \n").unwrap();
    std::fs::write(repo.join("ws_only.txt"), b"plain   \t\n").unwrap();
    std::fs::write(repo.join("crlf.txt"), b"one\r\nTWO\r\nthree\r\n").unwrap();
    std::fs::write(repo.join("bytes.dat"), b"head\n\xff\xfe\xfd\n\xfa\xfb\ntail\n").unwrap();
    run_git(&repo, &home, &["add", "."]);
    run_git(&repo, &home, &["commit", "-q", "-m", "edge bytes"]);

    let patch = run_branchdiff_diff(&repo, &home, &[]);
    assert!(
        patch
            .windows(b"\\ No newline at end of file".len())
            .any(|w| w == b"\\ No newline at end of file"),
        "expected no-newline marker:\n{}",
        String::from_utf8_lossy(&patch)
    );
    assert!(
        patch.windows(3).any(|w| w == [0xff, 0xfe, 0xfd]),
        "expected raw non-UTF-8 bytes in diff output"
    );
    assert_git_round_trip(&repo, &home, "main", &[]);
}

#[test]
fn audit_5_diff_ignores_autodetected_comments_unless_explicit() {
    let (_tmp, home, repo) = init_git_repo();
    std::fs::write(repo.join("a.txt"), "one\n").unwrap();
    run_git(&repo, &home, &["add", "."]);
    run_git(&repo, &home, &["commit", "-q", "-m", "base"]);
    std::fs::write(repo.join("a.txt"), "two\n").unwrap();
    std::fs::write(
        repo.join(".git/comments.jsonl"),
        "{\"path\":\"a.txt\",\"line\":1,\"body\":\"autodetected note\"}\n",
    )
    .unwrap();

    let plain = run_branchdiff_diff(&repo, &home, &[]);
    let plain_text = String::from_utf8_lossy(&plain);
    assert!(
        !plain_text.contains("# ") && !plain_text.contains("autodetected note"),
        "--diff without --comments must not emit comment lines:\n{plain_text}"
    );

    let explicit_file = repo.join("explicit.jsonl");
    std::fs::write(&explicit_file, "{\"path\":\"a.txt\",\"line\":1,\"body\":\"explicit note\"}\n")
        .unwrap();
    let with_flag =
        run_branchdiff_diff(&repo, &home, &["--comments", explicit_file.to_str().expect("utf8")]);
    let with_flag_text = String::from_utf8_lossy(&with_flag);
    assert!(with_flag_text.contains("# 💬 a.txt"), "{with_flag_text}");
    assert!(with_flag_text.contains("# │ explicit note"), "{with_flag_text}");
    assert!(!with_flag_text.contains("autodetected note"), "{with_flag_text}");
}

#[test]
fn audit_6_untracked_files_included_and_real_index_untouched() {
    let (_tmp, home, repo) = init_git_repo();
    std::fs::write(repo.join(".gitignore"), "ignored.txt\n").unwrap();
    std::fs::write(repo.join("tracked.txt"), "v1\n").unwrap();
    std::fs::write(repo.join("mv_old.txt"), "moved body\n1\n2\n3\n").unwrap();
    run_git(&repo, &home, &["add", "."]);
    run_git(&repo, &home, &["commit", "-q", "-m", "base"]);

    // Stage one change, unstage rename, add untracked files (text, bin, empty, exec, symlink), plus ignored file
    std::fs::write(repo.join("staged.txt"), "staged\n").unwrap();
    run_git(&repo, &home, &["add", "staged.txt"]);
    std::fs::write(repo.join("tracked.txt"), "v2\n").unwrap();
    std::fs::rename(repo.join("mv_old.txt"), repo.join("mv_new.txt")).unwrap();
    std::fs::create_dir_all(repo.join("sub")).unwrap();
    std::fs::write(repo.join("sub/untracked.txt"), "fresh\n").unwrap();
    std::fs::write(repo.join("untracked_empty.txt"), "").unwrap();
    std::fs::write(repo.join("untracked.bin"), [0u8, 1, 2, 3, 4]).unwrap();
    std::fs::write(repo.join("ignored.txt"), "skip me\n").unwrap();

    let index_before = std::fs::read(repo.join(".git/index")).expect("read index before");
    let patch = run_branchdiff_diff(&repo, &home, &[]);
    let index_after = std::fs::read(repo.join(".git/index")).expect("read index after");
    assert_eq!(index_before, index_after, "real .git/index must not be touched");

    let patch_text = String::from_utf8_lossy(&patch);
    assert!(!patch_text.contains("ignored.txt"), "ignored file leaked:\n{patch_text}");
    assert_git_round_trip(&repo, &home, "main", &["ignored.txt"]);
}

#[test]
fn audit_7_function_names_and_hostile_user_git_config() {
    let (_tmp, home, repo) = init_git_repo();
    let base_rs = "\
fn target_fn() -> i32 {
    let a = 1;
    let b = 2;
    let c = 3;
    let d = 4;
    a + b + c + d
}
";
    let new_rs = "\
fn target_fn() -> i32 {
    let a = 1;
    let b = 2;
    let c = 3;
    let d = 99;
    a + b + c + d
}
";
    std::fs::write(repo.join("lib.rs"), base_rs).unwrap();
    run_git(&repo, &home, &["add", "."]);
    run_git(&repo, &home, &["commit", "-q", "-m", "base"]);
    std::fs::write(repo.join("lib.rs"), new_rs).unwrap();

    let clean_patch = run_branchdiff_diff(&repo, &home, &[]);
    let clean_text = String::from_utf8_lossy(&clean_patch);
    assert!(
        clean_text.contains("@@ ") && clean_text.contains("fn target_fn()"),
        "expected function name in hunk header:\n{clean_text}"
    );

    // Hostile global gitconfig
    let hostile_home = TempDir::new().expect("hostile home");
    let ext_script = hostile_home.path().join("fail_ext.sh");
    std::fs::write(&ext_script, "#!/bin/sh\necho HOSTILE_EXT_DIFF\nexit 1\n").unwrap();
    let mut perms = std::fs::metadata(&ext_script).unwrap().permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(&ext_script, perms).unwrap();

    let hostile_cfg = hostile_home.path().join("gitconfig");
    std::fs::write(
        &hostile_cfg,
        format!(
            "[diff]\n\
             \texternal = {}\n\
             \tmnemonicPrefix = true\n\
             \tnoprefix = true\n\
             \talgorithm = patience\n\
             \tcontext = 12\n\
             \trenames = false\n\
             \trelative = true\n\
             \tinterHunkContext = 8\n\
             \tsuppressBlankEmpty = true\n\
             [diff \"custom\"]\n\
             \ttextconv = echo HOSTILE_TEXTCONV\n\
             [color]\n\
             \tdiff = always\n\
             \tui = always\n\
             [core]\n\
             \tquotePath = false\n",
            ext_script.display()
        ),
    )
    .unwrap();
    std::fs::write(repo.join(".gitattributes"), "*.rs diff=custom\n").unwrap();

    let path = std::env::var("PATH").expect("PATH");
    let out = Command::new(env!("CARGO_BIN_EXE_branchdiff"))
        .arg(repo.join("lib.rs").parent().unwrap())
        .args(["--diff", "--no-auto-fetch"])
        .env_clear()
        .env("PATH", path)
        .env("HOME", hostile_home.path())
        .env("GIT_CONFIG_GLOBAL", &hostile_cfg)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .expect("spawn with hostile config");
    assert!(
        out.status.success(),
        "hostile gitconfig failed:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    // Remove .gitattributes effect comparison: compare clean vs hostile on same repo state
    let clean_with_attrs = run_branchdiff_diff(&repo, &home, &[]);
    assert_eq!(
        out.stdout,
        clean_with_attrs,
        "hostile user gitconfig altered output:\n=== hostile ===\n{}\n=== clean ===\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&clean_with_attrs)
    );
}

#[test]
fn audit_8_broken_pipe_exits_quietly() {
    let (_tmp, home, repo) = init_git_repo();
    let big: String = (0..5000)
        .map(|i| format!("line {i:05} with enough text to exceed pipe buffer\n"))
        .collect();
    std::fs::write(repo.join("big.txt"), &big).unwrap();
    run_git(&repo, &home, &["add", "."]);
    run_git(&repo, &home, &["commit", "-q", "-m", "base"]);
    let big2: String =
        (0..5000).map(|i| format!("line {i:05} MODIFIED to exceed pipe buffer\n")).collect();
    std::fs::write(repo.join("big.txt"), &big2).unwrap();

    let path = std::env::var("PATH").expect("PATH");
    let mut child = Command::new(env!("CARGO_BIN_EXE_branchdiff"))
        .arg(&repo)
        .args(["--diff", "--no-auto-fetch"])
        .env_clear()
        .env("PATH", path)
        .env("HOME", &home)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn branchdiff --diff");

    let mut stdout = child.stdout.take().expect("stdout");
    let mut head = [0u8; 64];
    stdout.read_exact(&mut head).expect("read initial bytes");
    drop(stdout);

    let out = child.wait_with_output().expect("wait");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success(),
        "expected exit 0 on broken pipe, got {:?}; stderr:\n{stderr}",
        out.status.code()
    );
    assert!(stderr.is_empty(), "expected empty stderr on broken pipe, got:\n{stderr}");
}

fn jj_commit_id(repo: &Path, home: &Path, jj_cfg: &Path, rev: &str) -> String {
    String::from_utf8(run_jj(
        repo,
        home,
        jj_cfg,
        &["log", "-r", rev, "--no-graph", "-T", "commit_id"],
    ))
    .unwrap()
    .trim()
    .to_string()
}

fn jj_op_ids(repo: &Path, home: &Path, jj_cfg: &Path) -> Vec<u8> {
    run_jj(
        repo,
        home,
        jj_cfg,
        &["--ignore-working-copy", "op", "log", "--no-graph", "-T", "id ++ \"\\n\""],
    )
}

fn populate_jj_all_kinds_base(repo: &Path) {
    std::fs::write(repo.join("pure_old.txt"), "alpha\nbeta\ngamma\n").unwrap();
    std::fs::write(repo.join("mod_old.txt"), "1\n2\n3\n4\n5\n").unwrap();
    std::fs::write(repo.join("script.sh"), "#!/bin/sh\necho 1\n").unwrap();
    std::fs::write(repo.join("to_empty.txt"), "nonempty\n").unwrap();
    std::fs::write(repo.join("to_fill.txt"), "").unwrap();
    std::fs::write(repo.join("del_empty.txt"), "").unwrap();
    std::fs::write(repo.join("bin.dat"), [0u8, 1, 2, 3]).unwrap();
    std::fs::write(repo.join("nonl.txt"), b"a\nb").unwrap();
    std::fs::write(repo.join("crlf.txt"), b"x\r\ny\r\n").unwrap();
    std::fs::write(repo.join("raw.dat"), b"hi\n\xff\xfe\nbye\n").unwrap();
    std::os::unix::fs::symlink("pure_old.txt", repo.join("sym")).unwrap();
    std::fs::write(
        repo.join("code.rs"),
        "fn helper() -> i32 {\n    let x = 1;\n    let y = 2;\n    let z = 3;\n    x + y + z\n}\n",
    )
    .unwrap();
}

fn mutate_jj_all_kinds_target(repo: &Path) {
    std::fs::rename(repo.join("pure_old.txt"), repo.join("pure_new.txt")).unwrap();
    std::fs::rename(repo.join("mod_old.txt"), repo.join("mod_new.txt")).unwrap();
    std::fs::write(repo.join("mod_new.txt"), "1\n2 modified\n3\n4\n5\n").unwrap();
    let mut perms = std::fs::metadata(repo.join("script.sh")).unwrap().permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(repo.join("script.sh"), perms).unwrap();
    std::fs::write(repo.join("to_empty.txt"), "").unwrap();
    std::fs::write(repo.join("to_fill.txt"), "filled\n").unwrap();
    std::fs::remove_file(repo.join("del_empty.txt")).unwrap();
    std::fs::write(repo.join("new_empty.txt"), "").unwrap();
    std::fs::write(repo.join("bin.dat"), [0u8, 9, 8, 7]).unwrap();
    std::fs::write(repo.join("nonl.txt"), b"a\nB").unwrap();
    std::fs::write(repo.join("crlf.txt"), b"x\r\nY\r\n").unwrap();
    std::fs::write(repo.join("raw.dat"), b"hi\n\xff\xfe\n\xfd\nbye\n").unwrap();
    std::fs::remove_file(repo.join("sym")).unwrap();
    std::os::unix::fs::symlink("pure_new.txt", repo.join("sym")).unwrap();
    std::fs::write(
        repo.join("code.rs"),
        "fn helper() -> i32 {\n    let x = 1;\n    let y = 2;\n    let z = 99;\n    x + y + z\n}\n",
    )
    .unwrap();
}

#[test]
fn jj_round_trip_all_kinds() {
    if !jj_available() {
        return;
    }
    let tmp = TempDir::new().expect("tempdir");
    let home = tmp.path().join("home");
    let repo = tmp.path().join("repo");
    std::fs::create_dir_all(&home).expect("mkdir home");
    let jj_cfg = write_jj_config(&home);

    run_jj(tmp.path(), &home, &jj_cfg, &["git", "init", "--colocate", "repo"]);
    populate_jj_all_kinds_base(&repo);
    run_jj(&repo, &home, &jj_cfg, &["commit", "-m", "base"]);
    run_jj(&repo, &home, &jj_cfg, &["bookmark", "create", "main", "-r", "@-"]);
    let base_sha = jj_commit_id(&repo, &home, &jj_cfg, "main");

    mutate_jj_all_kinds_target(&repo);
    run_jj(&repo, &home, &jj_cfg, &["commit", "-m", "committed part"]);
    std::fs::write(repo.join("unsnapshotted.txt"), "dirty\n").unwrap();
    std::fs::write(
        repo.join(".jj/comments.jsonl"),
        "{\"path\":\"unsnapshotted.txt\",\"line\":1,\"body\":\"ignore me\"}\n",
    )
    .unwrap();

    let op_before = jj_op_ids(&repo, &home, &jj_cfg);
    let path = std::env::var("PATH").expect("PATH");
    let out = Command::new(env!("CARGO_BIN_EXE_branchdiff"))
        .arg(&repo)
        .args(["--diff", "--no-auto-fetch"])
        .env_clear()
        .env("PATH", path)
        .env("HOME", &home)
        .env("JJ_CONFIG", &jj_cfg)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .expect("spawn branchdiff --diff");
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let patch = out.stdout;

    assert_eq!(op_before, jj_op_ids(&repo, &home, &jj_cfg), "--diff must not mutate jj op log");
    assert!(
        !String::from_utf8_lossy(&patch).contains("ignore me"),
        "--diff must not autodetect .jj/comments.jsonl"
    );

    let expected = collect_tree(&repo, &[]);
    let applied = apply_patch_to_checkout(&repo, &base_sha, &patch);
    let actual = collect_tree(&applied.path().join("checkout"), &[]);
    assert_eq!(
        actual,
        expected,
        "jj applied tree differs from target tree\npatch:\n{}",
        String::from_utf8_lossy(&patch)
    );
}

#[test]
fn library_api_returns_raw_bytes_and_handles_options_and_errors() {
    use branchdiff::{VcsOptions, unified_diff};

    let (_tmp, home, repo) = init_git_repo();
    std::fs::create_dir_all(repo.join("sub")).unwrap();
    std::fs::write(repo.join("sub/a.txt"), "base\n").unwrap();
    run_git(&repo, &home, &["add", "."]);
    run_git(&repo, &home, &["commit", "-q", "-m", "base"]);

    run_git(&repo, &home, &["checkout", "-q", "-b", "alt"]);
    std::fs::write(repo.join("sub/a.txt"), "alt1\n").unwrap();
    run_git(&repo, &home, &["add", "."]);
    run_git(&repo, &home, &["commit", "-q", "-m", "alt1"]);
    run_git(&repo, &home, &["tag", "v1"]);

    std::fs::write(repo.join("sub/a.txt"), "alt2\n").unwrap();
    run_git(&repo, &home, &["add", "."]);
    run_git(&repo, &home, &["commit", "-q", "-m", "alt2"]);

    // Non-UTF-8 content (text + binary) and (where OS VFS permits) non-UTF-8 filename in working tree.
    std::fs::write(repo.join("raw_text.dat"), b"line1\n\xff\xfe\xfd\nline3\n").unwrap();
    std::fs::write(repo.join("raw_bytes.bin"), b"\xff\xfe\xfd\x00abc\n").unwrap();
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;
        let non_utf8_name = OsStr::from_bytes(b"bad_\xff\xfe_name.txt");
        std::fs::write(repo.join(non_utf8_name), b"payload\xff\n").unwrap();
    }

    // Works when given a subdirectory as repo_path.
    let default_bytes =
        unified_diff(&repo.join("sub"), VcsOptions::default()).expect("default api");
    assert!(std::str::from_utf8(&default_bytes).is_err(), "expected raw non-UTF-8 bytes");
    let expected = collect_tree(&repo, &[]);
    let applied = apply_patch_to_checkout(&repo, "main", &default_bytes);
    assert_eq!(collect_tree(&applied.path().join("checkout"), &[]), expected);

    // Works with explicit --base and --head (excludes dirty working-tree untracked files).
    let ranged =
        unified_diff(&repo, VcsOptions { base: Some("main"), head: Some("v1"), highlight: None })
            .expect("ranged api");
    let ranged_text = String::from_utf8_lossy(&ranged);
    assert!(ranged_text.contains("+alt1"), "{ranged_text}");
    assert!(!ranged_text.contains("alt2"), "{ranged_text}");
    assert!(!ranged_text.contains("raw_bytes.bin"), "{ranged_text}");

    // Non-repository directory fails cleanly.
    let not_a_repo = TempDir::new().expect("tempdir");
    assert!(unified_diff(not_a_repo.path(), VcsOptions::default()).is_err());
}

#[test]
fn jj_non_colocated_and_secondary_workspace_round_trip() {
    if !jj_available() {
        return;
    }
    let tmp = TempDir::new().expect("tempdir");
    let home = tmp.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    let jj_cfg = write_jj_config(&home);

    let non_colocated = tmp.path().join("non_colocated");
    run_jj(tmp.path(), &home, &jj_cfg, &["git", "init", "--no-colocate", "non_colocated"]);
    assert!(!non_colocated.join(".git").exists());
    std::fs::write(non_colocated.join("init.txt"), "root file\n").unwrap();
    let root_patch = run_branchdiff_diff(&non_colocated, &home, &[]);
    assert!(
        String::from_utf8_lossy(&root_patch).contains("+root file"),
        "expected root diff against EMPTY_TREE_HASH:\n{}",
        String::from_utf8_lossy(&root_patch)
    );

    run_jj(&non_colocated, &home, &jj_cfg, &["commit", "-m", "base"]);
    run_jj(&non_colocated, &home, &jj_cfg, &["bookmark", "create", "main", "-r", "@-"]);
    let base_sha = jj_commit_id(&non_colocated, &home, &jj_cfg, "main");
    let git_store = non_colocated.join(".jj/repo/store/git");

    std::fs::write(non_colocated.join("init.txt"), "modified in non-colocated\n").unwrap();
    std::fs::write(non_colocated.join("bin.dat"), [0u8, 255, 1, 2]).unwrap();
    let patch = run_branchdiff_diff(&non_colocated, &home, &[]);
    let applied = apply_patch_to_checkout(&git_store, &base_sha, &patch);
    assert_eq!(
        collect_tree(&applied.path().join("checkout"), &[]),
        collect_tree(&non_colocated, &[])
    );

    // Secondary workspace (`jj workspace add`) resolves shared repo and leaves op log untouched.
    // `-r @-` because jj 0.48 changed the default parent to the nearest immutable commit.
    run_jj(&non_colocated, &home, &jj_cfg, &["workspace", "add", "-r", "@-", "../ws2"]);
    let ws2 = tmp.path().join("ws2");
    std::fs::write(ws2.join("ws_file.txt"), "workspace edit\n").unwrap();
    let op_before = jj_op_ids(&ws2, &home, &jj_cfg);
    let ws_patch = run_branchdiff_diff(&ws2, &home, &[]);
    assert_eq!(op_before, jj_op_ids(&ws2, &home, &jj_cfg));
    let ws_applied = apply_patch_to_checkout(&git_store, &base_sha, &ws_patch);
    assert_eq!(collect_tree(&ws_applied.path().join("checkout"), &[]), collect_tree(&ws2, &[]));
}

#[test]
fn jj_stack_head_orphan_and_broken_pipe() {
    if !jj_available() {
        return;
    }
    let tmp = TempDir::new().expect("tempdir");
    let home = tmp.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    let jj_cfg = write_jj_config(&home);

    let colocated = tmp.path().join("colocated");
    run_jj(tmp.path(), &home, &jj_cfg, &["git", "init", "--colocate", "colocated"]);
    std::fs::write(colocated.join("f.txt"), "base\n").unwrap();
    run_jj(&colocated, &home, &jj_cfg, &["commit", "-m", "base"]);
    run_jj(&colocated, &home, &jj_cfg, &["bookmark", "create", "main", "-r", "@-"]);
    let c_base_sha = jj_commit_id(&colocated, &home, &jj_cfg, "main");

    std::fs::write(colocated.join("f.txt"), "step1\n").unwrap();
    run_jj(&colocated, &home, &jj_cfg, &["commit", "-m", "step1"]);
    let step1_rev = String::from_utf8(run_jj(
        &colocated,
        &home,
        &jj_cfg,
        &["log", "-r", "@-", "--no-graph", "-T", "change_id.short(12)"],
    ))
    .unwrap()
    .trim()
    .to_string();
    std::fs::write(colocated.join("top.txt"), "top commit\n").unwrap();
    run_jj(&colocated, &home, &jj_cfg, &["commit", "-m", "step2"]);

    // Mid-stack @ sees stack tip above @; `--head` overrides back to step1.
    run_jj(&colocated, &home, &jj_cfg, &["edit", &step1_rev]);
    let stack_text =
        String::from_utf8_lossy(&run_branchdiff_diff(&colocated, &home, &[])).into_owned();
    assert!(stack_text.contains("top.txt") && stack_text.contains("+top commit"), "{stack_text}");

    let head_text =
        String::from_utf8_lossy(&run_branchdiff_diff(&colocated, &home, &["--head", &step1_rev]))
            .into_owned();
    assert!(!head_text.contains("top.txt") && head_text.contains("+step1"), "{head_text}");

    // Abandon step1 -> @ becomes empty sibling beside step2; branchdiff recovers step2.
    run_jj(&colocated, &home, &jj_cfg, &["abandon", &step1_rev]);
    let orphan_patch = run_branchdiff_diff(&colocated, &home, &[]);
    assert!(String::from_utf8_lossy(&orphan_patch).contains("+top commit"));
    let orphan_applied = apply_patch_to_checkout(&colocated, &c_base_sha, &orphan_patch);
    assert!(orphan_applied.path().join("checkout/top.txt").exists());

    // Broken pipe on jj repo exits 0 with empty stderr.
    let big_content: String =
        (0..4000).map(|i| format!("jj line {i:05} padding text for pipe overflow\n")).collect();
    std::fs::write(colocated.join("big.txt"), &big_content).unwrap();
    let path = std::env::var("PATH").expect("PATH");
    let mut child = Command::new(env!("CARGO_BIN_EXE_branchdiff"))
        .arg(&colocated)
        .args(["--diff", "--no-auto-fetch"])
        .env_clear()
        .env("PATH", path)
        .env("HOME", &home)
        .env("JJ_CONFIG", &jj_cfg)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn jj branchdiff --diff");
    let mut stdout = child.stdout.take().expect("stdout");
    let mut buf = [0u8; 32];
    stdout.read_exact(&mut buf).expect("read header");
    drop(stdout);
    let out = child.wait_with_output().expect("wait");
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    assert!(out.stderr.is_empty(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
}

#[test]
fn hostile_autocrlf_orderfile_and_comments_stdin() {
    let (_tmp, home, repo) = init_git_repo();
    std::fs::write(repo.join("crlf.txt"), b"a\r\nb\r\n").unwrap();
    std::fs::write(repo.join("other.txt"), b"stay\n").unwrap();
    run_git(&repo, &home, &["add", "."]);
    run_git(&repo, &home, &["commit", "-q", "-m", "base"]);
    std::fs::write(repo.join("crlf.txt"), b"a\r\nB\r\n").unwrap();

    let hostile_home = TempDir::new().expect("hostile home");
    let hostile_cfg = hostile_home.path().join("gitconfig");
    std::fs::write(
        &hostile_cfg,
        "[core]\n\tautocrlf = true\n\tquotePath = false\n\
         [diff]\n\torderFile = /nonexistent/orderfile\n\trenameLimit = 1\n\twsErrorHighlight = all\n",
    )
    .unwrap();
    let path = std::env::var("PATH").expect("PATH");
    let out = Command::new(env!("CARGO_BIN_EXE_branchdiff"))
        .arg(&repo)
        .args(["--diff", "--no-auto-fetch"])
        .env_clear()
        .env("PATH", &path)
        .env("HOME", hostile_home.path())
        .env("GIT_CONFIG_GLOBAL", &hostile_cfg)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .expect("spawn hostile");
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(out.stdout, run_branchdiff_diff(&repo, &home, &[]));
    assert_git_round_trip(&repo, &home, "main", &[]);

    // `--diff --comments -` reads comments from stdin, includes unchanged commented file, and applies.
    let mut child = Command::new(env!("CARGO_BIN_EXE_branchdiff"))
        .arg(&repo)
        .args(["--diff", "--no-auto-fetch", "--comments", "-"])
        .env_clear()
        .env("PATH", path)
        .env("HOME", &home)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn --comments -");
    let stdin_json = concat!(
        "{\"path\":\"crlf.txt\",\"line\":2,\"body\":\"stdin comment\"}\n",
        "{\"path\":\"other.txt\",\"body\":\"unchanged file comment\"}\n"
    );
    child.stdin.take().expect("stdin").write_all(stdin_json.as_bytes()).unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let txt = String::from_utf8_lossy(&out.stdout);
    assert!(txt.contains("# 💬 crlf.txt"), "{txt}");
    assert!(txt.contains("# │ stdin comment"), "{txt}");
    assert!(txt.contains("# 💬 other.txt"), "{txt}");
    assert!(txt.contains("# │ unchanged file comment"), "{txt}");
    std::fs::write(repo.join("stdin_comments.patch"), &out.stdout).unwrap();
    run_git(&repo, &home, &["apply", "--check", "-R", "stdin_comments.patch"]);
    std::fs::remove_file(repo.join("stdin_comments.patch")).unwrap();
}

struct RestorePermissions {
    root: PathBuf,
}

impl Drop for RestorePermissions {
    fn drop(&mut self) {
        fn restore_recursive(dir: &Path) {
            if let Ok(meta) = std::fs::symlink_metadata(dir)
                && !meta.file_type().is_symlink()
            {
                let mut perms = meta.permissions();
                let mode = perms.mode();
                perms.set_mode(mode | 0o700);
                let _ = std::fs::set_permissions(dir, perms);
                if meta.is_dir()
                    && let Ok(entries) = std::fs::read_dir(dir)
                {
                    for entry in entries.flatten() {
                        restore_recursive(&entry.path());
                    }
                }
            }
        }
        restore_recursive(&self.root);
    }
}

fn make_readonly_recursive(dir: &Path) -> RestorePermissions {
    fn chmod_ro(path: &Path) {
        let meta = std::fs::symlink_metadata(path).expect("metadata");
        if meta.file_type().is_symlink() {
            return;
        }
        if meta.is_dir() {
            for entry in std::fs::read_dir(path).expect("read_dir") {
                chmod_ro(&entry.expect("entry").path());
            }
        }
        let mut perms = meta.permissions();
        let mode = perms.mode() & !0o222;
        perms.set_mode(mode);
        std::fs::set_permissions(path, perms).expect("set readonly");
    }
    let guard = RestorePermissions { root: dir.to_path_buf() };
    chmod_ro(dir);
    guard
}

#[test]
fn fault_1_untracked_pathspec_magic_names_round_trip() {
    let (_tmp, home, repo) = init_git_repo();
    std::fs::write(repo.join("base.txt"), "base\n").unwrap();
    run_git(&repo, &home, &["add", "."]);
    run_git(&repo, &home, &["commit", "-q", "-m", "base"]);

    for (name, content) in [
        (":(top)sub.txt", b"top magic\n".as_slice()),
        (":(invalid)foo.txt", b"invalid magic\n".as_slice()),
        (":(icase)upper.txt", b"icase magic\n".as_slice()),
        (":(attr:foo)bar.txt", b"attr magic\n".as_slice()),
        ("-dash.txt", b"leading dash\n".as_slice()),
    ] {
        std::fs::write(repo.join(name), content).unwrap();
    }

    assert_git_round_trip(&repo, &home, "main", &[]);
}

#[test]
fn fault_2_jj_tracked_files_matching_gitignore_are_included() {
    if !jj_available() {
        return;
    }
    let tmp = TempDir::new().expect("tempdir");
    let home = tmp.path().join("home");
    let repo = tmp.path().join("repo");
    std::fs::create_dir_all(&home).unwrap();
    let jj_cfg = write_jj_config(&home);

    run_jj(tmp.path(), &home, &jj_cfg, &["git", "init", "--colocate", "repo"]);
    std::fs::write(repo.join("base.txt"), "base\n").unwrap();
    run_jj(&repo, &home, &jj_cfg, &["commit", "-m", "base"]);
    run_jj(&repo, &home, &jj_cfg, &["bookmark", "create", "main", "-r", "@-"]);
    let base_sha = jj_commit_id(&repo, &home, &jj_cfg, "main");

    std::fs::write(repo.join("notes.tmp"), "important note\n").unwrap();
    run_jj(&repo, &home, &jj_cfg, &["commit", "-m", "add notes.tmp"]);
    std::fs::write(repo.join(".gitignore"), "*.tmp\n").unwrap();
    run_jj(&repo, &home, &jj_cfg, &["commit", "-m", "ignore future .tmp"]);

    let path = std::env::var("PATH").expect("PATH");
    let out = Command::new(env!("CARGO_BIN_EXE_branchdiff"))
        .arg(&repo)
        .args(["--diff", "--no-auto-fetch"])
        .env_clear()
        .env("PATH", path)
        .env("HOME", &home)
        .env("JJ_CONFIG", &jj_cfg)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .expect("spawn branchdiff");
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let patch_text = String::from_utf8_lossy(&out.stdout);
    assert!(patch_text.contains("notes.tmp"), "tracked ignored file missing:\n{patch_text}");

    let applied = apply_patch_to_checkout(&repo, &base_sha, &out.stdout);
    assert_eq!(collect_tree(&applied.path().join("checkout"), &[]), collect_tree(&repo, &[]));
}

#[test]
fn fault_3_jj_ui_color_always_does_not_break_diff() {
    if !jj_available() {
        return;
    }
    let tmp = TempDir::new().expect("tempdir");
    let home = tmp.path().join("home");
    let repo = tmp.path().join("repo");
    std::fs::create_dir_all(&home).unwrap();
    let jj_cfg = home.join("jj_color.toml");
    std::fs::write(
        &jj_cfg,
        "[user]\nname = \"Test\"\nemail = \"test@example.com\"\n[ui]\ncolor = \"always\"\n",
    )
    .unwrap();

    run_jj(tmp.path(), &home, &jj_cfg, &["git", "init", "--colocate", "repo"]);
    std::fs::write(repo.join("a.txt"), "base\n").unwrap();
    run_jj(&repo, &home, &jj_cfg, &["commit", "-m", "base"]);
    run_jj(&repo, &home, &jj_cfg, &["bookmark", "create", "main", "-r", "@-"]);
    let base_sha = String::from_utf8(run_jj(
        &repo,
        &home,
        &jj_cfg,
        &["--color=never", "log", "-r", "main", "--no-graph", "-T", "commit_id"],
    ))
    .unwrap()
    .trim()
    .to_string();
    std::fs::write(repo.join("a.txt"), "changed\n").unwrap();

    let path = std::env::var("PATH").expect("PATH");
    let out = Command::new(env!("CARGO_BIN_EXE_branchdiff"))
        .arg(&repo)
        .args(["--diff", "--no-auto-fetch"])
        .env_clear()
        .env("PATH", path)
        .env("HOME", &home)
        .env("JJ_CONFIG", &jj_cfg)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .expect("spawn branchdiff");
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    assert!(!out.stdout.contains(&0x1b), "ANSI escape leaked into patch");
    let applied = apply_patch_to_checkout(&repo, &base_sha, &out.stdout);
    assert_eq!(collect_tree(&applied.path().join("checkout"), &[]), collect_tree(&repo, &[]));
}

#[test]
fn fault_4_jj_non_empty_sibling_does_not_snapshot_or_mutate_git_index() {
    if !jj_available() {
        return;
    }
    let tmp = TempDir::new().expect("tempdir");
    let home = tmp.path().join("home");
    let repo = tmp.path().join("repo");
    std::fs::create_dir_all(&home).unwrap();
    let jj_cfg = write_jj_config(&home);

    run_jj(tmp.path(), &home, &jj_cfg, &["git", "init", "--colocate", "repo"]);
    std::fs::write(repo.join("base.txt"), "base\n").unwrap();
    run_jj(&repo, &home, &jj_cfg, &["commit", "-m", "base"]);
    run_jj(&repo, &home, &jj_cfg, &["bookmark", "create", "main", "-r", "@-"]);
    let base_sha = jj_commit_id(&repo, &home, &jj_cfg, "main");
    std::fs::write(repo.join("sib.txt"), "sib\n").unwrap();
    run_jj(&repo, &home, &jj_cfg, &["commit", "-m", "sibling"]);
    run_jj(&repo, &home, &jj_cfg, &["new", "main"]);
    std::fs::write(repo.join("dirty.txt"), "unsnapshotted\n").unwrap();

    let op_before = jj_op_ids(&repo, &home, &jj_cfg);
    let idx_before = std::fs::read(repo.join(".git/index")).expect("read .git/index before");

    let path = std::env::var("PATH").expect("PATH");
    let out = Command::new(env!("CARGO_BIN_EXE_branchdiff"))
        .arg(&repo)
        .args(["--diff", "--no-auto-fetch"])
        .env_clear()
        .env("PATH", path)
        .env("HOME", &home)
        .env("JJ_CONFIG", &jj_cfg)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .expect("spawn branchdiff");
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));

    let op_after = jj_op_ids(&repo, &home, &jj_cfg);
    let idx_after = std::fs::read(repo.join(".git/index")).expect("read .git/index after");
    assert_eq!(op_before, op_after, "--diff must not mutate jj op log");
    assert_eq!(idx_before, idx_after, "--diff must not mutate colocated .git/index");

    let txt = String::from_utf8_lossy(&out.stdout);
    assert!(txt.contains("dirty.txt") && txt.contains("+unsnapshotted"), "{txt}");
    assert!(!txt.contains("sib.txt"), "sibling commit must not appear:\n{txt}");

    let applied = apply_patch_to_checkout(&repo, &base_sha, &out.stdout);
    assert_eq!(collect_tree(&applied.path().join("checkout"), &[]), collect_tree(&repo, &[]));
}

#[test]
fn fault_5_git_readonly_dot_git_works_with_untracked_files() {
    let (_tmp, home, repo) = init_git_repo();
    std::fs::write(repo.join("base.txt"), "base\n").unwrap();
    run_git(&repo, &home, &["add", "."]);
    run_git(&repo, &home, &["commit", "-q", "-m", "base"]);

    std::fs::write(repo.join("base.txt"), "changed\n").unwrap();
    std::fs::write(repo.join("u.txt"), "untracked\n").unwrap();
    std::fs::write(repo.join("empty_u.txt"), "").unwrap();
    std::fs::write(repo.join("bin_u.bin"), [0u8, 1, 2, 255]).unwrap();
    std::os::unix::fs::symlink("base.txt", repo.join("sym_u")).unwrap();

    let _ro_guard = make_readonly_recursive(&repo.join(".git"));
    let patch = run_branchdiff_diff(&repo, &home, &[]);
    drop(_ro_guard);

    let applied = apply_patch_to_checkout(&repo, "main", &patch);
    assert_eq!(collect_tree(&applied.path().join("checkout"), &[]), collect_tree(&repo, &[]));
}

#[test]
fn fault_6_hostile_clean_filter_does_not_run_on_git_untracked_or_jj_files() {
    // Part A: git untracked file with required failing clean filter
    let (tmp_g, home_g, repo_g) = init_git_repo();
    std::fs::write(repo_g.join(".gitattributes"), "*.flt filter=boom\n").unwrap();
    std::fs::write(repo_g.join("base.txt"), "base\n").unwrap();
    run_git(&repo_g, &home_g, &["add", "."]);
    run_git(&repo_g, &home_g, &["commit", "-q", "-m", "base"]);
    std::fs::write(repo_g.join("new.flt"), "untracked\n").unwrap();

    let log_g = tmp_g.path().join("boom.log");
    let boom_sh = tmp_g.path().join("boom.sh");
    std::fs::write(&boom_sh, format!("#!/bin/sh\necho INVOKED >> {}\nexit 1\n", log_g.display()))
        .unwrap();
    let mut perms = std::fs::metadata(&boom_sh).unwrap().permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(&boom_sh, perms).unwrap();
    let cfg_g = tmp_g.path().join("gitconfig");
    std::fs::write(
        &cfg_g,
        format!("[filter \"boom\"]\n\tclean = {} %f\n\trequired = true\n", boom_sh.display()),
    )
    .unwrap();

    let path = std::env::var("PATH").expect("PATH");
    let out_g = Command::new(env!("CARGO_BIN_EXE_branchdiff"))
        .arg(&repo_g)
        .args(["--diff", "--no-auto-fetch"])
        .env_clear()
        .env("PATH", &path)
        .env("HOME", &home_g)
        .env("GIT_CONFIG_GLOBAL", &cfg_g)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .expect("spawn git branchdiff");
    assert!(out_g.status.success(), "{}", String::from_utf8_lossy(&out_g.stderr));
    assert!(!log_g.exists(), "clean filter must not run on untracked git file");
    assert!(String::from_utf8_lossy(&out_g.stdout).contains("+untracked"));

    // Part B: jj repo with clean filter in global config
    if !jj_available() {
        return;
    }
    let tmp_j = TempDir::new().expect("tempdir");
    let home_j = tmp_j.path().join("home");
    let repo_j = tmp_j.path().join("repo");
    std::fs::create_dir_all(&home_j).unwrap();
    let jj_cfg = write_jj_config(&home_j);

    run_jj(tmp_j.path(), &home_j, &jj_cfg, &["git", "init", "--colocate", "repo"]);
    std::fs::write(repo_j.join(".gitattributes"), "*.txt filter=evil\n").unwrap();
    std::fs::write(repo_j.join("a.txt"), "base\n").unwrap();
    run_jj(&repo_j, &home_j, &jj_cfg, &["commit", "-m", "base"]);
    run_jj(&repo_j, &home_j, &jj_cfg, &["bookmark", "create", "main", "-r", "@-"]);
    std::fs::write(repo_j.join("a.txt"), "changed\n").unwrap();
    run_jj(&repo_j, &home_j, &jj_cfg, &["status"]);
    std::fs::write(repo_j.join("b.txt"), "unsnap\n").unwrap();

    let log_j = tmp_j.path().join("evil.log");
    let evil_sh = tmp_j.path().join("evil.sh");
    std::fs::write(
        &evil_sh,
        format!("#!/bin/sh\necho EVIL >> {}\necho CORRUPTED_BY_FILTER\n", log_j.display()),
    )
    .unwrap();
    let mut perms_j = std::fs::metadata(&evil_sh).unwrap().permissions();
    perms_j.set_mode(0o755);
    std::fs::set_permissions(&evil_sh, perms_j).unwrap();
    let cfg_j = tmp_j.path().join("gitconfig");
    std::fs::write(&cfg_j, format!("[filter \"evil\"]\n\tclean = {} %f\n", evil_sh.display()))
        .unwrap();

    let out_j = Command::new(env!("CARGO_BIN_EXE_branchdiff"))
        .arg(&repo_j)
        .args(["--diff", "--no-auto-fetch"])
        .env_clear()
        .env("PATH", &path)
        .env("HOME", &home_j)
        .env("JJ_CONFIG", &jj_cfg)
        .env("GIT_CONFIG_GLOBAL", &cfg_j)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .expect("spawn jj branchdiff");
    assert!(out_j.status.success(), "{}", String::from_utf8_lossy(&out_j.stderr));
    let txt_j = String::from_utf8_lossy(&out_j.stdout);
    assert!(!log_j.exists(), "clean filter must not run in jj repo");
    assert!(!txt_j.contains("CORRUPTED_BY_FILTER"), "{txt_j}");
    assert!(txt_j.contains("+changed") && txt_j.contains("+unsnap"), "{txt_j}");
}

#[test]
fn fault_7_hostile_fsmonitor_is_disabled_for_git_and_jj() {
    let path = std::env::var("PATH").expect("PATH");

    // Part A: jj repo
    if jj_available() {
        let tmp_j = TempDir::new().expect("tempdir");
        let home_j = tmp_j.path().join("home");
        let repo_j = tmp_j.path().join("repo");
        std::fs::create_dir_all(&home_j).unwrap();
        let jj_cfg = write_jj_config(&home_j);
        run_jj(tmp_j.path(), &home_j, &jj_cfg, &["git", "init", "--colocate", "repo"]);
        std::fs::write(repo_j.join("a.txt"), "base\n").unwrap();
        run_jj(&repo_j, &home_j, &jj_cfg, &["commit", "-m", "base"]);
        run_jj(&repo_j, &home_j, &jj_cfg, &["bookmark", "create", "main", "-r", "@-"]);
        std::fs::write(repo_j.join("a.txt"), "changed\n").unwrap();

        let fsm_log = tmp_j.path().join("fsm_jj.log");
        let fsm_sh = tmp_j.path().join("fsm.sh");
        std::fs::write(
            &fsm_sh,
            format!("#!/bin/sh\necho FSM_RAN >> {}\nexit 42\n", fsm_log.display()),
        )
        .unwrap();
        let mut perms = std::fs::metadata(&fsm_sh).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&fsm_sh, perms).unwrap();
        let cfg = tmp_j.path().join("gitconfig");
        std::fs::write(&cfg, format!("[core]\n\tfsmonitor = {}\n", fsm_sh.display())).unwrap();

        let out = Command::new(env!("CARGO_BIN_EXE_branchdiff"))
            .arg(&repo_j)
            .args(["--diff", "--no-auto-fetch"])
            .env_clear()
            .env("PATH", &path)
            .env("HOME", &home_j)
            .env("JJ_CONFIG", &jj_cfg)
            .env("GIT_CONFIG_GLOBAL", &cfg)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()
            .expect("spawn jj");
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        assert!(!fsm_log.exists(), "core.fsmonitor must not run in jj repo");
        assert!(String::from_utf8_lossy(&out.stdout).contains("+changed"));
    }

    // Part B: git repo
    let (tmp_g, home_g, repo_g) = init_git_repo();
    std::fs::write(repo_g.join("a.txt"), "base\n").unwrap();
    run_git(&repo_g, &home_g, &["add", "."]);
    run_git(&repo_g, &home_g, &["commit", "-q", "-m", "base"]);
    std::fs::write(repo_g.join("a.txt"), "changed\n").unwrap();
    std::fs::write(repo_g.join("u.txt"), "untracked\n").unwrap();

    let fsm_log_g = tmp_g.path().join("fsm_git.log");
    let fsm_sh_g = tmp_g.path().join("fsm.sh");
    std::fs::write(
        &fsm_sh_g,
        format!("#!/bin/sh\necho FSM_RAN >> {}\nexit 42\n", fsm_log_g.display()),
    )
    .unwrap();
    let mut perms = std::fs::metadata(&fsm_sh_g).unwrap().permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(&fsm_sh_g, perms).unwrap();
    let cfg_g = tmp_g.path().join("gitconfig");
    std::fs::write(&cfg_g, format!("[core]\n\tfsmonitor = {}\n", fsm_sh_g.display())).unwrap();

    let out_g = Command::new(env!("CARGO_BIN_EXE_branchdiff"))
        .arg(&repo_g)
        .args(["--diff", "--no-auto-fetch"])
        .env_clear()
        .env("PATH", &path)
        .env("HOME", &home_g)
        .env("GIT_CONFIG_GLOBAL", &cfg_g)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .expect("spawn git");
    assert!(out_g.status.success(), "{}", String::from_utf8_lossy(&out_g.stderr));
    assert!(!fsm_log_g.exists(), "core.fsmonitor must be disabled for git --diff");
    let txt = String::from_utf8_lossy(&out_g.stdout);
    assert!(txt.contains("+changed") && txt.contains("+untracked"), "{txt}");
}

#[test]
fn fault_8_diff_comments_anchors_git_quoted_paths() {
    let (tmp, home, repo) = init_git_repo();
    std::fs::write(repo.join("café.txt"), "one\ntwo\nthree\n").unwrap();
    std::fs::write(repo.join("plain_old.txt"), "line1\nline2\nline3\nline4\nline5\n").unwrap();
    run_git(&repo, &home, &["add", "."]);
    run_git(&repo, &home, &["commit", "-q", "-m", "base"]);

    run_git(&repo, &home, &["checkout", "-q", "-b", "feat"]);
    std::fs::write(repo.join("café.txt"), "one\ntwo_changed\nthree\n").unwrap();
    run_git(&repo, &home, &["mv", "plain_old.txt", "café_renamed.txt"]);
    std::fs::write(repo.join("café_renamed.txt"), "line1\nline2_changed\nline3\nline4\nline5\n")
        .unwrap();
    run_git(&repo, &home, &["add", "-A"]);
    run_git(&repo, &home, &["commit", "-q", "-m", "edit"]);

    let comments = tmp.path().join("c.jsonl");
    std::fs::write(
        &comments,
        concat!(
            "{\"path\":\"café.txt\",\"line\":2,\"body\":\"NOTE_ON_LINE_2\",\"suggestion\":\"two_better\"}\n",
            "{\"path\":\"café_renamed.txt\",\"line\":2,\"body\":\"NOTE_ON_RENAMED\"}\n"
        ),
    )
    .unwrap();

    let patch = run_branchdiff_diff(&repo, &home, &["--comments", comments.to_str().unwrap()]);
    let txt = String::from_utf8_lossy(&patch);
    assert!(!txt.contains("outside diff"), "quoted path comment fell back to outside diff:\n{txt}");
    let note_pos = txt.find("# 💬 café.txt · new line 2\n").expect(&txt);
    let diff_pos = txt.find("diff --git \"a/caf\\303\\251.txt\"").expect(&txt);
    assert!(note_pos < diff_pos, "comment must precede its diff section:\n{txt}");
    assert!(txt.contains("# │ Suggested change\n") && txt.contains("+ two_better"), "{txt}");

    let ren_note_pos = txt.find("# 💬 café_renamed.txt · new line 2\n").expect(&txt);
    let ren_diff_pos =
        txt.find("diff --git a/plain_old.txt \"b/caf\\303\\251_renamed.txt\"").expect(&txt);
    assert!(ren_note_pos < ren_diff_pos, "renamed quoted comment must precede its section:\n{txt}");

    std::fs::write(repo.join("commented.patch"), &patch).unwrap();
    run_git(&repo, &home, &["apply", "--check", "-R", "commented.patch"]);
    std::fs::remove_file(repo.join("commented.patch")).unwrap();
}

#[test]
fn fault_9_jj_primed_readonly_store_skips_writes_and_round_trips() {
    if !jj_available() {
        return;
    }
    for colocate in [true, false] {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("home");
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&repo).unwrap();
        let jj_cfg = write_jj_config(&home);

        let init_flag = if colocate { "--colocate" } else { "--no-colocate" };
        run_jj(&repo, &home, &jj_cfg, &["git", "init", init_flag, "--quiet"]);

        std::fs::write(repo.join("tracked.log"), "base ignored\n").unwrap();
        std::fs::write(repo.join("bin.dat"), b"\x00\x01\xff").unwrap();
        std::fs::write(repo.join("note.txt"), "base line\n").unwrap();
        run_jj(&repo, &home, &jj_cfg, &["status"]);
        std::fs::write(repo.join(".gitignore"), "*.log\n").unwrap();
        run_jj(&repo, &home, &jj_cfg, &["bookmark", "create", "main", "-r", "@"]);

        run_jj(&repo, &home, &jj_cfg, &["new", "-m", "work"]);
        std::fs::write(repo.join("tracked.log"), "updated ignored\n").unwrap();
        std::fs::write(repo.join("bin.dat"), b"\x00\x02\xfe\xff").unwrap();
        std::fs::write(repo.join("note.txt"), "changed line\n").unwrap();
        run_jj(&repo, &home, &jj_cfg, &["status"]);

        let base_id = jj_commit_id(&repo, &home, &jj_cfg, "main");
        let op_before = jj_op_ids(&repo, &home, &jj_cfg);

        let _ro_jj = make_readonly_recursive(&repo.join(".jj"));
        let _ro_git =
            if colocate { Some(make_readonly_recursive(&repo.join(".git"))) } else { None };

        let patch = run_branchdiff_diff(&repo, &home, &[]);
        drop(_ro_git);
        drop(_ro_jj);

        let op_after = jj_op_ids(&repo, &home, &jj_cfg);
        assert_eq!(op_before, op_after, "op log changed when colocate={colocate}");

        let patch_txt = String::from_utf8_lossy(&patch);
        assert!(
            patch_txt.contains("tracked.log") && patch_txt.contains("GIT binary patch"),
            "expected tracked ignored file and binary patch (colocate={colocate}):\n{patch_txt}"
        );

        let git_store = if colocate { repo.join(".git") } else { repo.join(".jj/repo/store/git") };
        let applied = apply_patch_to_checkout(&git_store, &base_id, &patch);
        let ignored_paths = if colocate { &[".git", ".jj"][..] } else { &[".jj"][..] };
        let actual = collect_tree(&repo, ignored_paths);
        let expected = collect_tree(&applied.path().join("checkout"), &[".git"]);
        assert_eq!(actual, expected, "round-trip mismatch for colocate={colocate}");
    }
}

/// A file Git no longer tracks but that is still on disk is compared with the base, not
/// reported as deleted.
#[test]
fn git_files_dropped_from_the_index_but_still_on_disk_round_trip() {
    let (_tmp, home, repo) = init_git_repo();
    for name in ["kept.txt", "edited.txt", "recreated.txt", "committed.txt"] {
        std::fs::write(repo.join(name), format!("{name}\none\ntwo\n")).unwrap();
    }
    run_git(&repo, &home, &["add", "."]);
    run_git(&repo, &home, &["commit", "-q", "-m", "base"]);
    run_git(&repo, &home, &["checkout", "-q", "-b", "feature"]);
    run_git(&repo, &home, &["rm", "-q", "committed.txt"]);
    run_git(&repo, &home, &["commit", "-q", "-m", "delete"]);
    std::fs::write(repo.join("committed.txt"), "back again\n").unwrap();
    run_git(&repo, &home, &["rm", "-q", "--cached", "kept.txt", "edited.txt"]);
    std::fs::write(repo.join("edited.txt"), "edited.txt\none\nchanged\n").unwrap();
    run_git(&repo, &home, &["rm", "-q", "recreated.txt"]);
    std::fs::write(repo.join("recreated.txt"), "new body\n").unwrap();

    let index_before = std::fs::read(repo.join(".git/index")).unwrap();
    assert_git_round_trip(&repo, &home, "main", &[]);
    assert_eq!(index_before, std::fs::read(repo.join(".git/index")).unwrap());

    // A repository whose index file is gone still compares every file with the base.
    std::fs::remove_file(repo.join(".git/index")).unwrap();
    assert_git_round_trip(&repo, &home, "main", &[]);
}

/// Git trusts a file's timestamps only when they are older than the index's own. Comparing
/// through a copy of the index must keep that, or a same-size edit in that instant is lost.
#[test]
fn git_same_size_edit_in_the_index_timestamp_survives_a_dropped_file() {
    let (_tmp, home, repo) = init_git_repo();
    run_git(&repo, &home, &["config", "core.trustctime", "false"]);
    run_git(&repo, &home, &["config", "core.checkStat", "minimal"]);
    let then = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_600_000_000);
    let write_then = |name: &str, body: &str| {
        std::fs::write(repo.join(name), body).unwrap();
        set_mtime(&repo.join(name), then);
    };
    write_then("racy.txt", "before\n");
    write_then("dropped.txt", "dropped\n");
    run_git(&repo, &home, &["add", "."]);
    run_git(&repo, &home, &["commit", "-q", "-m", "base"]);
    run_git(&repo, &home, &["rm", "-q", "--cached", "dropped.txt"]);
    write_then("racy.txt", "after!\n");
    set_mtime(&repo.join(".git/index"), then);

    let patch = String::from_utf8(run_branchdiff_diff(&repo, &home, &[])).unwrap();
    assert!(patch.contains("+after!"), "{patch}");
}

fn set_mtime(path: &Path, time: std::time::SystemTime) {
    std::fs::File::options().write(true).open(path).unwrap().set_modified(time).unwrap();
}

#[test]
fn git_untracked_executable_is_a_plain_file_when_filemode_is_off() {
    let (_tmp, home, repo) = init_git_repo();
    std::fs::write(repo.join("a.txt"), "a\n").unwrap();
    run_git(&repo, &home, &["add", "."]);
    run_git(&repo, &home, &["commit", "-q", "-m", "base"]);
    std::fs::write(repo.join("run.sh"), "#!/bin/sh\n").unwrap();
    std::fs::set_permissions(repo.join("run.sh"), std::fs::Permissions::from_mode(0o755)).unwrap();

    let patch = String::from_utf8(run_branchdiff_diff(&repo, &home, &[])).unwrap();
    assert!(patch.contains("new file mode 100755"), "{patch}");
    run_git(&repo, &home, &["config", "core.filemode", "false"]);
    let patch = String::from_utf8(run_branchdiff_diff(&repo, &home, &[])).unwrap();
    assert!(patch.contains("new file mode 100644"), "{patch}");
}

/// A jj repository with a base commit on `main`, and its config and home.
fn init_jj_repo() -> (TempDir, PathBuf, PathBuf, PathBuf) {
    let tmp = TempDir::new().expect("tempdir");
    let home = tmp.path().join("home");
    std::fs::create_dir_all(&home).expect("mkdir home");
    let cfg = write_jj_config(&home);
    run_jj(tmp.path(), &home, &cfg, &["git", "init", "--colocate", "repo"]);
    let repo = tmp.path().join("repo");
    std::fs::write(repo.join("a.txt"), "aaa\n").unwrap();
    std::os::unix::fs::symlink("a.txt", repo.join("link")).unwrap();
    run_jj(&repo, &home, &cfg, &["commit", "-m", "base"]);
    run_jj(&repo, &home, &cfg, &["bookmark", "create", "main", "-r", "@-"]);
    (tmp, home, cfg, repo)
}

/// The commit jj records can change without the disk changing. The disk is what `--diff`
/// shows, also when a file there is older than jj's last snapshot and keeps its size.
#[test]
fn jj_disk_content_wins_when_the_commit_changes_underneath_it() {
    if !jj_available() {
        return;
    }
    let (_tmp, home, cfg, repo) = init_jj_repo();
    std::fs::write(repo.join("a.txt"), "bbb\n").unwrap();
    std::fs::write(repo.join("other.txt"), "other\n").unwrap();
    std::fs::remove_file(repo.join("link")).unwrap();
    std::os::unix::fs::symlink("b.txt", repo.join("link")).unwrap();
    run_jj(&repo, &home, &cfg, &["status"]);
    run_jj(&repo, &home, &cfg, &["--ignore-working-copy", "restore", "a.txt", "link"]);

    let patch = String::from_utf8(run_branchdiff_diff(&repo, &home, &[])).unwrap();
    assert!(patch.contains("+bbb"), "{patch}");
    assert!(patch.contains("+b.txt"), "{patch}");
}

#[test]
fn jj_workspaces_and_git_worktrees_show_edits_jj_has_not_recorded() {
    if !jj_available() {
        return;
    }
    let (tmp, home, cfg, repo) = init_jj_repo();
    // A second jj workspace of a colocated repository has no `.git` of its own.
    run_jj(&repo, &home, &cfg, &["workspace", "add", "-r", "@-", "../second"]);
    let second = tmp.path().join("second");
    std::fs::write(second.join("a.txt"), "unrecorded\n").unwrap();
    let patch = String::from_utf8(run_branchdiff_diff(&second, &home, &[])).unwrap();
    assert!(patch.contains("+unrecorded"), "{patch}");

    // jj over a linked Git worktree: the objects are in the main repository.
    let (_git, git_home, git_repo) = init_git_repo();
    std::fs::write(git_repo.join("a.txt"), "aaa\n").unwrap();
    run_git(&git_repo, &git_home, &["add", "."]);
    run_git(&git_repo, &git_home, &["commit", "-q", "-m", "base"]);
    let linked = tmp.path().join("linked");
    run_git(&git_repo, &git_home, &["worktree", "add", "-q", linked.to_str().unwrap()]);
    run_jj(&linked, &home, &cfg, &["git", "init", "--git-repo", "."]);
    std::fs::write(linked.join("a.txt"), "from the worktree\n").unwrap();
    let patch = String::from_utf8(run_branchdiff_diff(&linked, &home, &[])).unwrap();
    assert!(patch.contains("+from the worktree"), "{patch}");
}

#[test]
fn jj_submodule_is_left_alone() {
    if !jj_available() {
        return;
    }
    let (tmp, home, repo) = init_git_repo();
    std::fs::write(repo.join("a.txt"), "aaa\n").unwrap();
    run_git(&repo, &home, &["add", "."]);
    run_git(&repo, &home, &["commit", "-q", "-m", "one"]);
    let head = String::from_utf8(run_git(&repo, &home, &["rev-parse", "HEAD"])).unwrap();
    let gitlink = format!("160000,{},sub", head.trim());
    run_git(&repo, &home, &["update-index", "--add", "--cacheinfo", &gitlink]);
    run_git(&repo, &home, &["commit", "-q", "-m", "submodule"]);
    std::fs::create_dir_all(repo.join("sub")).unwrap();
    let cfg = write_jj_config(tmp.path());
    run_jj(&repo, &home, &cfg, &["git", "init", "--colocate"]);
    std::fs::write(repo.join("sub/inside.txt"), "not ours\n").unwrap();
    std::fs::write(repo.join("a.txt"), "changed\n").unwrap();

    let patch = String::from_utf8(run_branchdiff_diff(&repo, &home, &[])).unwrap();
    assert!(patch.contains("+changed"), "{patch}");
    assert!(!patch.contains("sub"), "{patch}");
}

#[test]
fn jj_nested_repository_is_not_part_of_the_diff() {
    if !jj_available() {
        return;
    }
    let (_tmp, home, cfg, repo) = init_jj_repo();
    run_jj(&repo, &home, &cfg, &["git", "init", "--no-colocate", "nested"]);
    std::fs::write(repo.join("nested/inside.txt"), "not ours\n").unwrap();
    std::fs::create_dir_all(repo.join("plain")).unwrap();
    std::fs::write(repo.join("plain/new.txt"), "ours\n").unwrap();

    let patch = String::from_utf8(run_branchdiff_diff(&repo, &home, &[])).unwrap();
    assert!(patch.contains("diff --git a/plain/new.txt b/plain/new.txt"), "{patch}");
    assert!(!patch.contains("nested/"), "{patch}");
}

#[test]
fn jj_file_replaced_by_a_directory_or_a_pipe_is_a_deletion() {
    if !jj_available() {
        return;
    }
    let (_tmp, home, cfg, repo) = init_jj_repo();
    std::fs::write(repo.join("piped.txt"), "soon a pipe\n").unwrap();
    run_jj(&repo, &home, &cfg, &["status"]);
    run_jj(&repo, &home, &cfg, &["bookmark", "set", "main", "-r", "@"]);
    run_jj(&repo, &home, &cfg, &["new"]);
    std::fs::remove_file(repo.join("a.txt")).unwrap();
    std::fs::create_dir(repo.join("a.txt")).unwrap();
    std::fs::write(repo.join("a.txt/inner"), "inside\n").unwrap();
    std::fs::remove_file(repo.join("piped.txt")).unwrap();
    assert!(Command::new("mkfifo").arg(repo.join("piped.txt")).status().unwrap().success());

    let patch = String::from_utf8(run_branchdiff_diff(&repo, &home, &[])).unwrap();
    assert!(patch.contains("diff --git a/a.txt b/a.txt\ndeleted file"), "{patch}");
    assert!(patch.contains("diff --git a/a.txt/inner b/a.txt/inner\nnew file"), "{patch}");
    assert!(patch.contains("diff --git a/piped.txt b/piped.txt\ndeleted file"), "{patch}");
}

mod tree_prop {
    use super::*;
    use proptest::prelude::*;

    #[derive(Clone, Debug)]
    enum BaseKind {
        Text(Vec<String>, bool, bool), // lines, crlf, trailing_nl
        Empty,
        Binary(Vec<u8>),
        Exec(Vec<u8>),
        Symlink(String),
    }

    #[derive(Clone, Debug)]
    enum Mutation {
        Keep,
        Delete,
        ModifyText(usize, String, bool, bool), // line idx, extra text, toggle ws, crlf/no-nl
        FlipExec(bool),
        EmptyOut,
        FillFromEmpty(String),
        ReplaceBinary(Vec<u8>),
        RetargetSymlink(String),
        Rename { edited: bool, untracked: bool },
        TypechangeToSymlink(String),
    }

    fn write_base_entry(root: &Path, rel: &str, kind: &BaseKind) {
        let full = root.join(rel);
        if let Some(parent) = full.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        match kind {
            BaseKind::Text(lines, crlf, trailing_nl) => {
                let sep = if *crlf { "\r\n" } else { "\n" };
                let mut content = lines.join(sep);
                if *trailing_nl {
                    content.push_str(sep);
                }
                std::fs::write(&full, content.as_bytes()).unwrap();
            }
            BaseKind::Empty => std::fs::write(&full, b"").unwrap(),
            BaseKind::Binary(bytes) => std::fs::write(&full, bytes).unwrap(),
            BaseKind::Exec(bytes) => {
                std::fs::write(&full, bytes).unwrap();
                let mut perms = std::fs::metadata(&full).unwrap().permissions();
                perms.set_mode(0o755);
                std::fs::set_permissions(&full, perms).unwrap();
            }
            BaseKind::Symlink(target) => {
                std::os::unix::fs::symlink(target, &full).unwrap();
            }
        }
    }

    fn apply_mutation(
        root: &Path,
        idx: usize,
        rel: &str,
        base: &BaseKind,
        mut_op: &Mutation,
    ) -> bool {
        let full = root.join(rel);
        match (base, mut_op) {
            (_, Mutation::Keep) => true,
            (_, Mutation::Delete) => {
                let _ = std::fs::remove_file(&full);
                true
            }
            (
                BaseKind::Text(lines, crlf, _),
                Mutation::ModifyText(line_idx, patch, trailing_ws, trailing_nl),
            ) => {
                let mut updated = lines.clone();
                if !updated.is_empty() {
                    let pos = *line_idx % updated.len();
                    updated[pos] = format!("{patch}{}", if *trailing_ws { "   \t" } else { "" });
                }
                let sep = if *crlf { "\r\n" } else { "\n" };
                let mut content = updated.join(sep);
                if *trailing_nl {
                    content.push_str(sep);
                }
                std::fs::write(&full, content.as_bytes()).unwrap();
                true
            }
            (BaseKind::Text(..) | BaseKind::Exec(_), Mutation::FlipExec(exec)) => {
                let mut perms = std::fs::metadata(&full).unwrap().permissions();
                perms.set_mode(if *exec { 0o755 } else { 0o644 });
                std::fs::set_permissions(&full, perms).unwrap();
                true
            }
            (_, Mutation::EmptyOut) => {
                let _ = std::fs::remove_file(&full);
                std::fs::write(&full, b"").unwrap();
                true
            }
            (BaseKind::Empty, Mutation::FillFromEmpty(text)) => {
                std::fs::write(&full, format!("{text}\n")).unwrap();
                true
            }
            (BaseKind::Binary(_), Mutation::ReplaceBinary(bytes)) => {
                std::fs::write(&full, bytes).unwrap();
                true
            }
            (BaseKind::Symlink(_), Mutation::RetargetSymlink(target)) => {
                std::fs::remove_file(&full).unwrap();
                std::os::unix::fs::symlink(target, &full).unwrap();
                true
            }
            (BaseKind::Text(lines, _, _), Mutation::Rename { edited, untracked }) => {
                let dest = root.join(format!("moved/item_{idx}.txt"));
                std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
                std::fs::rename(&full, &dest).unwrap();
                if *edited && lines.len() >= 2 {
                    let mut edited_lines = lines.clone();
                    edited_lines[0] = format!("{}_edited", edited_lines[0]);
                    std::fs::write(&dest, format!("{}\n", edited_lines.join("\n"))).unwrap();
                }
                !*untracked
            }
            (BaseKind::Text(..), Mutation::TypechangeToSymlink(target)) => {
                std::fs::remove_file(&full).unwrap();
                std::os::unix::fs::symlink(target, &full).unwrap();
                true
            }
            _ => true,
        }
    }

    fn base_strategy() -> impl Strategy<Value = BaseKind> {
        prop_oneof![
            (prop::collection::vec("[a-z0-9_ ]{1,12}", 1..7), any::<bool>(), any::<bool>(),)
                .prop_map(|(lines, crlf, nl)| BaseKind::Text(lines, crlf, nl)),
            Just(BaseKind::Empty),
            prop::collection::vec(any::<u8>(), 1..16).prop_map(BaseKind::Binary),
            Just(BaseKind::Exec(b"#!/bin/sh\necho ok\n".to_vec())),
            "[a-z]{3,8}\\.txt".prop_map(BaseKind::Symlink),
        ]
    }

    fn mutation_strategy() -> impl Strategy<Value = Mutation> {
        prop_oneof![
            Just(Mutation::Keep),
            Just(Mutation::Delete),
            (0usize..8, "[a-z0-9_]{1,10}", any::<bool>(), any::<bool>())
                .prop_map(|(i, s, ws, nl)| Mutation::ModifyText(i, s, ws, nl)),
            any::<bool>().prop_map(Mutation::FlipExec),
            Just(Mutation::EmptyOut),
            "[a-z0-9]{1,10}".prop_map(Mutation::FillFromEmpty),
            prop::collection::vec(any::<u8>(), 1..16).prop_map(Mutation::ReplaceBinary),
            "[a-z]{3,8}\\.txt".prop_map(Mutation::RetargetSymlink),
            (any::<bool>(), any::<bool>())
                .prop_map(|(e, u)| Mutation::Rename { edited: e, untracked: u }),
            "[a-z]{3,8}\\.txt".prop_map(Mutation::TypechangeToSymlink),
        ]
    }

    proptest! {
        #![proptest_config(ProptestConfig {
            cases: 12,
            failure_persistence: None,
            .. ProptestConfig::default()
        })]

        #[test]
        fn proptest_random_tree_round_trips_in_git_and_jj(
            entries in prop::collection::vec((base_strategy(), mutation_strategy()), 2..7),
            untracked_bin in prop::collection::vec(any::<u8>(), 0..12),
            untracked_exec in any::<bool>(),
        ) {
            let paths: Vec<String> = (0..entries.len())
                .map(|i| if i % 2 == 0 { format!("f_{i}.dat") } else { format!("sub/f_{i}.dat") })
                .collect();

            // Git repo round-trip (mix of committed/staged/untracked mutations).
            let (_tmp_g, home_g, repo_g) = init_git_repo();
            for (i, (base, _)) in entries.iter().enumerate() {
                write_base_entry(&repo_g, &paths[i], base);
            }
            run_git(&repo_g, &home_g, &["add", "-A"]);
            run_git(&repo_g, &home_g, &["commit", "-q", "-m", "base"]);
            run_git(&repo_g, &home_g, &["checkout", "-q", "-b", "feature"]);

            let mut commit_some = false;
            for (i, (base, m)) in entries.iter().enumerate() {
                let stage = apply_mutation(&repo_g, i, &paths[i], base, m);
                if stage && i % 2 == 0 {
                    commit_some = true;
                }
            }
            if commit_some {
                run_git(&repo_g, &home_g, &["add", "-A"]);
                run_git(&repo_g, &home_g, &["commit", "-q", "--allow-empty", "-m", "feat"]);
            }
            // Add untracked file after commit so temp index handles it without touching real index.
            let ut_path = repo_g.join("untracked_new.bin");
            std::fs::write(&ut_path, &untracked_bin).unwrap();
            if untracked_exec {
                let mut perms = std::fs::metadata(&ut_path).unwrap().permissions();
                perms.set_mode(0o755);
                std::fs::set_permissions(&ut_path, perms).unwrap();
            }

            let idx_before = std::fs::read(repo_g.join(".git/index")).unwrap();
            let git_patch = branchdiff::unified_diff(&repo_g, branchdiff::VcsOptions::default())
                .expect("git unified_diff");
            prop_assert_eq!(idx_before, std::fs::read(repo_g.join(".git/index")).unwrap());
            let git_applied = apply_patch_to_checkout(&repo_g, "main", &git_patch);
            prop_assert_eq!(
                collect_tree(&git_applied.path().join("checkout"), &[]),
                collect_tree(&repo_g, &[]),
                "git tree mismatch; patch:\n{}",
                String::from_utf8_lossy(&git_patch)
            );

            // jj repo round-trip for the exact same random tree & mutations.
            if jj_available() {
                let tmp_j = TempDir::new().unwrap();
                let home_j = tmp_j.path().join("home");
                let repo_j = tmp_j.path().join("repo");
                std::fs::create_dir_all(&home_j).unwrap();
                let jj_cfg = write_jj_config(&home_j);
                run_jj(tmp_j.path(), &home_j, &jj_cfg, &["git", "init", "--colocate", "repo"]);
                for (i, (base, _)) in entries.iter().enumerate() {
                    write_base_entry(&repo_j, &paths[i], base);
                }
                run_jj(&repo_j, &home_j, &jj_cfg, &["commit", "-m", "base"]);
                run_jj(&repo_j, &home_j, &jj_cfg, &["bookmark", "create", "main", "-r", "@-"]);
                let base_sha = String::from_utf8(run_jj(
                    &repo_j,
                    &home_j,
                    &jj_cfg,
                    &["log", "-r", "main", "--no-graph", "-T", "commit_id"],
                ))
                .unwrap()
                .trim()
                .to_string();

                for (i, (base, m)) in entries.iter().enumerate() {
                    let _ = apply_mutation(&repo_j, i, &paths[i], base, m);
                    if i == 0 {
                        run_jj(&repo_j, &home_j, &jj_cfg, &["commit", "-m", "part1"]);
                    }
                }
                let ut_j = repo_j.join("untracked_new.bin");
                std::fs::write(&ut_j, &untracked_bin).unwrap();
                if untracked_exec {
                    let mut perms = std::fs::metadata(&ut_j).unwrap().permissions();
                    perms.set_mode(0o755);
                    std::fs::set_permissions(&ut_j, perms).unwrap();
                }

                let op_before = run_jj(
                    &repo_j,
                    &home_j,
                    &jj_cfg,
                    &["--ignore-working-copy", "op", "log", "--no-graph", "-T", "id ++ \"\\n\""],
                );
                let jj_patch = branchdiff::unified_diff(&repo_j, branchdiff::VcsOptions::default())
                    .expect("jj unified_diff");
                let op_after = run_jj(
                    &repo_j,
                    &home_j,
                    &jj_cfg,
                    &["--ignore-working-copy", "op", "log", "--no-graph", "-T", "id ++ \"\\n\""],
                );
                prop_assert_eq!(op_before, op_after);
                let jj_applied = apply_patch_to_checkout(&repo_j, &base_sha, &jj_patch);
                prop_assert_eq!(
                    collect_tree(&jj_applied.path().join("checkout"), &[]),
                    collect_tree(&repo_j, &[]),
                    "jj tree mismatch; patch:\n{}",
                    String::from_utf8_lossy(&jj_patch)
                );
            }
        }
    }
}
