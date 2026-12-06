//! Instruction-file size ratchet.
//!
//! Every `AGENTS.md` and `CLAUDE.md` is injected whole into each agent session, so
//! each stays under `INSTRUCTION_LIMIT`. Detail with a trigger moves to
//! `docs/agents/<topic>.md`, each under `TOPIC_LIMIT`, and the root `AGENTS.md`
//! names every topic file it has (and no file that is missing).
//!
//! A file over its limit would be pinned in `PINNED` at its size, and may only
//! shrink; drop its pin once it is under the limit. None is pinned today.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

const INSTRUCTION_LIMIT: usize = 24 * 1024;
const TOPIC_LIMIT: usize = 8 * 1024;
const TOPIC_DIR: &str = "docs/agents";
const INSTRUCTION_NAMES: [&str; 2] = ["AGENTS.md", "CLAUDE.md"];
const SKIPPED_DIRS: [&str; 3] = ["target", "node_modules", "mutants.out"];

/// Files allowed over the limit, at most this many bytes. Only shrinks.
const PINNED: &[(&str, usize)] = &[];

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn instruction_files(dir: &Path, root: &Path, found: &mut Vec<String>) {
    let entries = fs::read_dir(dir).unwrap_or_else(|e| panic!("reading {}: {e}", dir.display()));
    for entry in entries {
        let entry = entry.expect("directory entry");
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        let file_type = entry.file_type().expect("file type");
        if file_type.is_dir() {
            if !name.starts_with('.') && !SKIPPED_DIRS.contains(&name.as_str()) {
                instruction_files(&path, root, found);
            }
        } else if INSTRUCTION_NAMES.contains(&name.as_str()) {
            let relative = path.strip_prefix(root).expect("path under the root");
            found.push(relative.to_string_lossy().replace('\\', "/"));
        }
    }
}

fn limit_for(path: &str) -> usize {
    PINNED.iter().find(|(pinned, _)| *pinned == path).map_or(INSTRUCTION_LIMIT, |(_, size)| *size)
}

fn oversized(sizes: &[(String, usize)]) -> Vec<String> {
    sizes
        .iter()
        .filter(|(path, size)| *size > limit_for(path))
        .map(|(path, size)| format!("{path} is {size} bytes, over its {} limit", limit_for(path)))
        .collect()
}

fn stale_pins(sizes: &[(String, usize)]) -> Vec<String> {
    PINNED
        .iter()
        .filter_map(|(pinned, pin)| match sizes.iter().find(|(path, _)| path == pinned) {
            None => Some(format!("{pinned} is pinned but does not exist; drop the pin")),
            Some((_, size)) if *size <= INSTRUCTION_LIMIT => {
                Some(format!("{pinned} is under the limit; drop its pin"))
            }
            Some((_, size)) if size < pin => {
                Some(format!("{pinned} shrank to {size} bytes; lower its pin from {pin}"))
            }
            Some(_) => None,
        })
        .collect()
}

/// Every `docs/agents/<name>.md` the text mentions.
fn named_topics(agents_md: &str) -> BTreeSet<String> {
    let prefix = format!("{TOPIC_DIR}/");
    let mut named = BTreeSet::new();
    let mut rest = agents_md;
    while let Some(start) = rest.find(&prefix) {
        let after = &rest[start + prefix.len()..];
        let len = after
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.'))
            .unwrap_or(after.len());
        let name = after[..len].trim_end_matches('.');
        if let Some(stem) = name.strip_suffix(".md") {
            named.insert(format!("{stem}.md"));
        }
        rest = &after[len..];
    }
    named
}

fn topic_mismatches(named: &BTreeSet<String>, present: &BTreeSet<String>) -> Vec<String> {
    let unnamed = present
        .difference(named)
        .map(|f| format!("{TOPIC_DIR}/{f} exists but AGENTS.md does not name it"));
    let missing = named
        .difference(present)
        .map(|f| format!("AGENTS.md names {TOPIC_DIR}/{f}, which does not exist"));
    unnamed.chain(missing).collect()
}

fn topic_files(root: &Path) -> Vec<(String, usize)> {
    let dir = root.join(TOPIC_DIR);
    let Ok(entries) = fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut files: Vec<(String, usize)> = entries
        .map(|e| e.expect("directory entry"))
        .filter(|e| e.path().extension().is_some_and(|x| x == "md"))
        .map(|e| {
            let size = fs::metadata(e.path()).expect("topic file metadata").len();
            (e.file_name().to_string_lossy().into_owned(), size as usize)
        })
        .collect();
    files.sort();
    files
}

#[test]
fn no_instruction_file_outgrows_the_limit() {
    let root = repo_root();
    let mut files = Vec::new();
    instruction_files(&root, &root, &mut files);
    assert!(files.iter().any(|f| f == "AGENTS.md"), "no root AGENTS.md found: {files:?}");
    let sizes: Vec<(String, usize)> = files
        .into_iter()
        .map(|f| {
            let size = fs::metadata(root.join(&f)).expect("instruction file metadata").len();
            (f, size as usize)
        })
        .collect();
    let mut problems = oversized(&sizes);
    problems.extend(stale_pins(&sizes));
    assert!(
        problems.is_empty(),
        "move detail with a trigger to {TOPIC_DIR}/<topic>.md:\n{}",
        problems.join("\n")
    );
}

#[test]
fn every_topic_file_is_small_and_named_in_agents_md() {
    let root = repo_root();
    let agents_md = fs::read_to_string(root.join("AGENTS.md")).expect("reading AGENTS.md");
    let topics = topic_files(&root);
    let mut problems: Vec<String> = topics
        .iter()
        .filter(|(_, size)| *size > TOPIC_LIMIT)
        .map(|(f, size)| format!("{TOPIC_DIR}/{f} is {size} bytes, over {TOPIC_LIMIT}; split it"))
        .collect();
    let present: BTreeSet<String> = topics.into_iter().map(|(f, _)| f).collect();
    problems.extend(topic_mismatches(&named_topics(&agents_md), &present));
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

#[test]
fn a_file_over_the_limit_is_reported_and_one_at_it_is_not() {
    let sizes = vec![
        ("AGENTS.md".to_string(), INSTRUCTION_LIMIT),
        ("sub/CLAUDE.md".to_string(), INSTRUCTION_LIMIT + 1),
    ];
    let problems = oversized(&sizes);
    assert_eq!(problems.len(), 1, "{problems:?}");
    assert!(problems[0].starts_with("sub/CLAUDE.md is 24577 bytes"), "{problems:?}");
}

#[test]
fn topic_names_are_read_from_prose_code_spans_and_sentence_ends() {
    let text = "See `docs/agents/perf-budgets.md`. Also docs/agents/fuzzing.md.\n\
                and docs/agents/ alone, docs/agents/notes.txt";
    let named = named_topics(text);
    let expected: BTreeSet<String> =
        ["fuzzing.md", "perf-budgets.md"].iter().map(|s| (*s).to_string()).collect();
    assert_eq!(named, expected);
}

#[test]
fn unnamed_and_missing_topic_files_are_both_reported() {
    let named: BTreeSet<String> = ["a.md", "b.md"].iter().map(|s| (*s).to_string()).collect();
    let present: BTreeSet<String> = ["b.md", "c.md"].iter().map(|s| (*s).to_string()).collect();
    let problems = topic_mismatches(&named, &present);
    assert_eq!(
        problems,
        vec![
            "docs/agents/c.md exists but AGENTS.md does not name it".to_string(),
            "AGENTS.md names docs/agents/a.md, which does not exist".to_string(),
        ]
    );
}
