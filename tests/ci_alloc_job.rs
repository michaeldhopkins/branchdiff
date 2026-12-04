//! The allocation bench is a required CI step. The job that runs it has to be
//! bounded, and the compiler has to be the channel `rust-toolchain.toml` pins.
//! `@stable` floats, so a later stable can move std's allocations under the pins.

use std::fs;
use std::path::Path;

fn read(path: &Path) -> String {
    fs::read_to_string(path).unwrap_or_else(|err| panic!("read {}: {err}", path.display()))
}

fn channel(toolchain_toml: &str) -> String {
    for raw in toolchain_toml.lines() {
        let line = raw.split('#').next().unwrap_or("").trim();
        let Some(rest) = line.strip_prefix("channel") else {
            continue;
        };
        let value = rest.trim().trim_start_matches('=').trim().trim_matches('"');
        assert!(!value.is_empty(), "rust-toolchain.toml has an empty channel");
        return value.to_string();
    }
    panic!("rust-toolchain.toml has no channel");
}

#[test]
fn alloc_ci_job_is_bounded_and_pins_the_toolchain() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let ci = read(&root.join(".github/workflows/ci.yml"));
    let pinned = channel(&read(&root.join("rust-toolchain.toml")));

    assert!(ci.lines().any(|line| line.trim() == "permissions:"), "ci.yml must set permissions");
    assert!(
        ci.lines().any(|line| line.trim() == "contents: read"),
        "ci.yml must set permissions contents: read"
    );
    assert!(ci.lines().any(|line| line.trim() == "concurrency:"), "ci.yml must set concurrency");
    assert!(
        ci.contains("cancel-in-progress: ${{ github.ref != 'refs/heads/main' }}"),
        "ci.yml must cancel in-progress runs only off main"
    );
    assert!(ci.contains("cargo bench --locked --bench alloc"), "ci.yml has no alloc bench step");
    assert!(
        ci.lines().any(|line| line.trim_start().starts_with("timeout-minutes:")),
        "the job that runs the alloc bench must set timeout-minutes"
    );
    assert!(
        !ci.contains("dtolnay/rust-toolchain@stable"),
        "ci.yml selects the floating stable toolchain"
    );
    let pin_line = format!("toolchain: {pinned}");
    assert!(
        ci.contains(&pin_line),
        "ci.yml must install {pin_line}, the channel in rust-toolchain.toml"
    );
}

#[test]
fn ci_installs_pinned_jj_and_runs_perf_rules() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let ci = read(&root.join(".github/workflows/ci.yml"));

    for env_line in
        ["JJ_VERSION: v0.45.1", "JJ_USER: branchdiff-ci", "JJ_EMAIL: ci@example.invalid"]
    {
        assert!(ci.contains(env_line), "ci.yml must set {env_line}");
    }
    assert!(ci.contains("fetch-depth: 0"), "ci.yml must checkout full history for origin/main");
    assert!(
        ci.contains("jj-${JJ_VERSION}-x86_64-unknown-linux-musl.tar.gz"),
        "ci.yml must install pinned jj binary from release archive"
    );
    assert!(
        ci.contains("cargo test --locked --test perf_rules"),
        "ci.yml must run cargo test --locked --test perf_rules"
    );
    assert!(ci.contains("--test ci_alloc_job"), "ci.yml must run --test ci_alloc_job");
    assert!(
        ci.contains("GITHUB_REF: ${{ github.ref }}")
            && ci.contains("PERF_BASELINE_REV:")
            && ci.contains("github.event.pull_request.base.sha")
            && ci.contains("github.event.before"),
        "ci.yml must pass GITHUB_REF and PERF_BASELINE_REV from PR base sha or push before sha to perf_rules"
    );
    assert!(
        !ci.contains("git merge-base"),
        "ci.yml must not duplicate baseline merge-base resolution in shell; surface.rs computes it in Rust"
    );
}

#[test]
fn no_workflow_runs_mutation_testing() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let workflows = root.join(".github/workflows");
    let entries = std::fs::read_dir(&workflows).expect("workflows dir");
    for entry in entries.flatten() {
        let path = entry.path();
        let body = read(&path);
        assert!(
            !body.contains("cargo mutants") && !body.contains("mutants-run.sh"),
            "{} runs mutation testing; it belongs in the pre-release check, never in CI",
            path.display()
        );
    }
    assert!(!workflows.join("mutants.yml").exists(), "mutants.yml is retired");
}
