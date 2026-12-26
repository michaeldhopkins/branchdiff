//! Pure parsers for git's stdout, kept apart from the code that runs git so they
//! can be unit-tested and fuzzed without a repository. git's output is input
//! branchdiff does not control: a git upgrade, a config setting or a filename can
//! change its shape.

use std::collections::{HashMap, HashSet};
use std::io::{BufRead, Read};

/// One line of `git status --porcelain=v1`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct StatusEntry {
    /// The path as shown, after a staged rename's `old -> new` is split.
    pub path: String,
    /// The source of a staged rename.
    pub old_path: Option<String>,
    /// The path column exactly as git printed it, before rename splitting.
    pub raw_path: String,
    /// Second status column is `D`: deleted in the working tree.
    pub worktree_deleted: bool,
    /// Status `??`.
    pub untracked: bool,
}

pub(crate) fn parse_status_porcelain(output: &str) -> Vec<StatusEntry> {
    let mut entries = Vec::new();
    for line in output.lines() {
        // `get`, not slicing: a line that is not two ASCII status columns and a
        // space (a multi-byte character, from anything that is not git status)
        // would put the slice inside a character and panic. Found by the
        // `vcs_output` fuzz target.
        let (Some(status_codes), Some(raw_path)) = (line.get(..2), line.get(3..)) else {
            continue;
        };
        let raw_path = raw_path.to_string();

        let worktree_deleted = status_codes.as_bytes()[1] == b'D';
        let untracked = !worktree_deleted && status_codes == "??";

        let (path, old_path) = if raw_path.contains(" -> ") {
            let parts: Vec<&str> = raw_path.split(" -> ").collect();
            (parts[1].to_string(), Some(parts[0].to_string()))
        } else {
            (raw_path.clone(), None)
        };

        entries.push(StatusEntry { path, old_path, raw_path, worktree_deleted, untracked });
    }
    entries
}

/// Binary files in `git diff --numstat` output, which shows them as
/// `-\t-\t<path>` (or `-\t-\told => new` for a rename, keeping the new name).
pub(crate) fn parse_numstat_binaries(output: &str) -> HashSet<String> {
    let mut binaries = HashSet::new();
    for line in output.lines() {
        if let Some(path) = line.strip_prefix("-\t-\t") {
            let actual_path = if path.contains(" => ") {
                path.split(" => ").last().unwrap_or(path)
            } else {
                path
            };
            binaries.insert(actual_path.to_string());
        }
    }
    binaries
}

/// Git tree entry modes relevant to historical file content.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TreeEntryMode {
    /// Regular file (`100644` or `100755`).
    RegularFile,
    /// Symbolic link (`120000`).
    Symlink,
    /// Directory / subtree (`040000` / `40000`).
    Directory,
    /// Submodule / gitlink (`160000`).
    Submodule,
    /// Any other unrecognized tree mode.
    Other,
}

impl TreeEntryMode {
    /// Parse an octal git tree entry mode (`"100644"`, `"100755"`, `"120000"`,
    /// `"40000"` / `"040000"`, `"160000"`).
    pub(crate) fn from_git_mode(mode: &str) -> Self {
        match mode {
            "100644" | "100755" => Self::RegularFile,
            "120000" => Self::Symlink,
            "40000" | "040000" => Self::Directory,
            "160000" => Self::Submodule,
            _ => Self::Other,
        }
    }
}

/// Decide the historical ("old") text version of a path from its git tree entry
/// mode and raw blob payload.
///
/// Regular files (`100644`, `100755`) keep their blob text. Symlinks (`120000`)
/// store their link target path in a git blob rather than file content, so they
/// return `Some("")` — matching `jj file show`, which exits 0 with empty stdout
/// on symlinks. Directories, submodules, unrecognized modes, and missing entries
/// return `None`.
pub(crate) fn historical_content_for_mode(
    mode: Option<TreeEntryMode>,
    blob_content: Option<String>,
) -> Option<String> {
    match mode {
        Some(TreeEntryMode::RegularFile) => blob_content,
        Some(TreeEntryMode::Symlink) => Some(String::new()),
        Some(TreeEntryMode::Directory | TreeEntryMode::Submodule | TreeEntryMode::Other) | None => {
            None
        }
    }
}

/// Split a normalized repo-relative path into `(parent_dir, entry_name)`.
/// Root-level paths return `("", path)`. Rejects empty, leading/trailing slash,
/// or `.`/`..`/empty segments so tree lookups never misaddress a parent tree.
pub(crate) fn split_parent_and_name(path: &str) -> Option<(&str, &str)> {
    if path.is_empty() || path.split('/').any(|seg| seg.is_empty() || seg == "." || seg == "..") {
        return None;
    }
    match path.rsplit_once('/') {
        Some((parent, name)) => Some((parent, name)),
        None => Some(("", path)),
    }
}

enum CatFileEntry {
    Missing,
    Object { oid: String, obj_type: String, body: Vec<u8> },
}

/// Read one `git cat-file --batch` response. Returns `None` on EOF or a
/// truncated object body/newline; returns `Ok(Missing)` for `<spec> missing` /
/// `ambiguous` error lines.
fn read_cat_file_entry<R: BufRead>(reader: &mut R) -> Option<CatFileEntry> {
    let mut header_line = String::new();
    if reader.read_line(&mut header_line).unwrap_or(0) == 0 {
        return None;
    }
    let header = header_line.trim_end();

    // Success format: "<oid> <type> <size>", exactly 3 fields with a hex oid.
    // Error formats are "<spec> missing", "<spec> ambiguous", etc., and echo
    // the requested `<ref>:<path>` back, so a path with spaces in it can have
    // any number of fields. Counting only "at least 3" read the error for a
    // path like `a blob 5` as a 5-byte blob and desynchronized every
    // response after it. Found by the `cat_file_batch` fuzz target. The spec
    // always contains `:`, so it can never pass for an oid.
    let parts: Vec<&str> = header.split(' ').collect();
    let [oid, obj_type, size] = parts.as_slice() else {
        return Some(CatFileEntry::Missing);
    };
    if oid.is_empty() || !oid.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Some(CatFileEntry::Missing);
    }
    let Ok(size) = size.parse::<u64>() else {
        return Some(CatFileEntry::Missing);
    };

    // Read the content bytes + trailing LF regardless of object type,
    // to keep the stream in sync for subsequent responses. The buffer grows
    // as bytes arrive rather than being allocated at the header's claimed
    // size up front: `vec![0; size]` for a header claiming 56 GB aborted the
    // process. Found by the `cat_file_batch` fuzz target.
    let mut body = Vec::new();
    if reader.by_ref().take(size).read_to_end(&mut body).ok()? as u64 != size {
        return None;
    }
    let mut trailing = [0u8; 1];
    if reader.read_exact(&mut trailing).is_err() {
        return None;
    }

    Some(CatFileEntry::Object { oid: (*oid).to_string(), obj_type: (*obj_type).to_string(), body })
}

/// Verify and consume a leading `<oid> commit <size>\n<body>\n` entry from a
/// `git cat-file --batch` stream. Returns the raw hash byte length (`oid.len() / 2`,
/// 20 for SHA-1 or 32 for SHA-256) when the queried object resolved to a commit
/// and its full body and trailing newline were read.
pub(crate) fn verify_cat_file_commit_header<R: BufRead>(reader: &mut R) -> Option<usize> {
    let CatFileEntry::Object { oid, obj_type, .. } = read_cat_file_entry(reader)? else {
        return None;
    };
    if obj_type != "commit" || oid.len() < 2 || !oid.len().is_multiple_of(2) {
        return None;
    }
    Some(oid.len() / 2)
}

/// Parse a raw git tree object (`<octal-mode> <name>\0<raw-oid>` repeated) and
/// insert the [`TreeEntryMode`] for every entry name present in `wanted`.
/// Returns `false` if the tree payload is malformed or truncated.
fn collect_git_tree_modes<'a>(
    tree_bytes: &[u8],
    oid_byte_len: usize,
    wanted: &HashMap<&[u8], &'a str>,
    out: &mut HashMap<&'a str, TreeEntryMode>,
) -> bool {
    let mut rest = tree_bytes;
    while !rest.is_empty() {
        let Some(space) = rest.iter().position(|&b| b == b' ') else {
            return false;
        };
        let mode_bytes = &rest[..space];
        let after_space = &rest[space + 1..];
        let Some(nul) = after_space.iter().position(|&b| b == 0) else {
            return false;
        };
        let name_bytes = &after_space[..nul];
        let after_nul = &after_space[nul + 1..];
        if after_nul.len() < oid_byte_len {
            return false;
        }
        if let Some(&full_path) = wanted.get(name_bytes) {
            let Ok(mode_str) = std::str::from_utf8(mode_bytes) else {
                return false;
            };
            out.insert(full_path, TreeEntryMode::from_git_mode(mode_str));
        }
        rest = &after_nul[oid_byte_len..];
    }
    true
}

/// Consume one `git cat-file --batch` tree response per parent directory in
/// `parent_groups` and return the resolved [`TreeEntryMode`] for each requested
/// path that exists in its parent tree. Returns `None` on stream truncation or
/// a malformed tree object.
pub(crate) fn read_cat_file_tree_modes<'a, R: BufRead>(
    reader: &mut R,
    parent_groups: &[(&str, HashMap<&[u8], &'a str>)],
    oid_byte_len: usize,
) -> Option<HashMap<&'a str, TreeEntryMode>> {
    let mut modes = HashMap::new();
    for (_, wanted) in parent_groups {
        let entry = read_cat_file_entry(reader)?;
        if let CatFileEntry::Object { obj_type, body, .. } = entry
            && obj_type == "tree"
            && !collect_git_tree_modes(&body, oid_byte_len, wanted, &mut modes)
        {
            return None;
        }
    }
    Some(modes)
}

/// Read `git cat-file --batch` responses, one per requested path, in order.
///
/// - Blob: `<sha> blob <size>\n<content>\n`
/// - Non-blob (tree/commit/tag): `<sha> <type> <size>\n<content>\n` — skipped
/// - Missing/ambiguous/submodule: `<spec> missing\n` (2-field) — skipped
///
/// Returns path to content for each blob. Stops at the first short read.
pub(crate) fn read_cat_file_batch<R: BufRead>(
    reader: &mut R,
    file_paths: &[&str],
) -> HashMap<String, String> {
    let mut results = HashMap::with_capacity(file_paths.len());
    for &path in file_paths {
        let Some(entry) = read_cat_file_entry(reader) else {
            return results;
        };
        if let CatFileEntry::Object { obj_type, body, .. } = entry
            && obj_type == "blob"
        {
            results.insert(path.to_string(), String::from_utf8_lossy(&body).into_owned());
        }
    }
    results
}

/// Read `git cat-file --batch` responses for `file_paths`, deciding each path's
/// historical text via [`historical_content_for_mode`] using the tree modes
/// parsed by [`read_cat_file_tree_modes`]. Returns `None` if the stream ends
/// early or truncates a response body.
pub(crate) fn read_cat_file_batch_with_modes<R: BufRead>(
    reader: &mut R,
    file_paths: &[&str],
    modes: &HashMap<&str, TreeEntryMode>,
) -> Option<HashMap<String, String>> {
    let mut results = HashMap::with_capacity(file_paths.len());
    for &path in file_paths {
        let entry = read_cat_file_entry(reader)?;
        let blob_content = match entry {
            CatFileEntry::Object { obj_type, body, .. } if obj_type == "blob" => {
                Some(String::from_utf8_lossy(&body).into_owned())
            }
            _ => None,
        };
        if let Some(content) = historical_content_for_mode(modes.get(path).copied(), blob_content) {
            results.insert(path.to_string(), content);
        }
    }
    Some(results)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_splits_a_staged_rename() {
        let entries = parse_status_porcelain("R  old.rs -> new.rs\n");
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].path, "new.rs");
        assert_eq!(entries[0].old_path.as_deref(), Some("old.rs"));
        assert!(!entries[0].worktree_deleted && !entries[0].untracked);
    }

    #[test]
    fn status_flags_worktree_deletions_and_untracked_files() {
        let entries = parse_status_porcelain(" D gone.rs\n?? new.rs\nM  kept.rs\nx\n");
        assert_eq!(entries.len(), 3, "a line shorter than the status columns is skipped");
        assert!(entries[0].worktree_deleted && !entries[0].untracked);
        assert!(entries[1].untracked && !entries[1].worktree_deleted);
        assert!(!entries[2].worktree_deleted && !entries[2].untracked);
        assert_eq!(entries[2].path, "kept.rs");
    }

    #[test]
    fn status_skips_a_line_whose_columns_split_a_character() {
        // "Rí00…": the two status bytes end inside the two-byte 'í'.
        let entries = parse_status_porcelain("R\u{ed}00\ta.rs\n€ab\nM  ok.rs\n");
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].path, "ok.rs");
    }

    #[test]
    fn numstat_keeps_only_binaries_and_a_renames_new_name() {
        let found = parse_numstat_binaries("-\t-\timg.png\n3\t1\ttext.rs\n-\t-\ta.bin => b.bin\n");
        assert_eq!(found, HashSet::from(["img.png".to_string(), "b.bin".to_string()]));
    }

    #[test]
    fn cat_file_batch_keeps_blobs_and_skips_missing_and_trees() {
        let stream = b"abc blob 5\nhello\nabc missing\ndef tree 3\nxyz\nfed blob 0\n\n";
        let got = read_cat_file_batch(&mut &stream[..], &["a", "b", "c", "d"]);
        assert_eq!(got.len(), 2);
        assert_eq!(got["a"], "hello");
        assert_eq!(got["d"], "");
    }

    #[test]
    fn cat_file_batch_error_for_a_path_with_spaces_does_not_desync_the_stream() {
        let stream = b"HEAD:a blob 5 missing\nabc blob 5\nhello\nHEAD:x 2 missing\n";
        let got = read_cat_file_batch(&mut &stream[..], &["a blob 5", "b", "x 2"]);
        assert_eq!(got.len(), 1);
        assert_eq!(got["b"], "hello");
    }

    #[test]
    fn cat_file_batch_rejects_three_field_headers_with_empty_or_non_hex_oid() {
        let non_hex = b"HEAD:foo blob 5\nabc blob 2\nhi\n";
        let got = read_cat_file_batch(&mut &non_hex[..], &["a", "b"]);
        assert_eq!(got.len(), 1);
        assert_eq!(got.get("b").map(String::as_str), Some("hi"));

        let empty_oid = b" blob 5\nabc blob 2\nhi\n";
        let got = read_cat_file_batch(&mut &empty_oid[..], &["a", "b"]);
        assert_eq!(got.len(), 1);
        assert_eq!(got.get("b").map(String::as_str), Some("hi"));
    }

    #[test]
    fn cat_file_batch_returns_none_on_body_io_error() {
        struct FailAfterHeader {
            header: &'static [u8],
            header_sent: bool,
        }
        impl Read for FailAfterHeader {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                if !self.header_sent {
                    let n = self.header.len().min(buf.len());
                    buf[..n].copy_from_slice(&self.header[..n]);
                    self.header = &self.header[n..];
                    if self.header.is_empty() {
                        self.header_sent = true;
                    }
                    Ok(n)
                } else {
                    Err(std::io::Error::new(std::io::ErrorKind::BrokenPipe, "pipe broke"))
                }
            }
        }
        impl BufRead for FailAfterHeader {
            fn fill_buf(&mut self) -> std::io::Result<&[u8]> {
                if !self.header_sent {
                    Ok(self.header)
                } else {
                    Err(std::io::Error::new(std::io::ErrorKind::BrokenPipe, "pipe broke"))
                }
            }
            fn consume(&mut self, amt: usize) {
                self.header = &self.header[amt..];
                if self.header.is_empty() {
                    self.header_sent = true;
                }
            }
        }

        let mut reader = FailAfterHeader { header: b"abcdef blob 5\n", header_sent: false };
        let modes = HashMap::from([("a.txt", TreeEntryMode::RegularFile)]);
        assert!(read_cat_file_batch_with_modes(&mut reader, &["a.txt"], &modes).is_none());
    }

    #[test]
    fn cat_file_batch_does_not_allocate_a_claimed_size_up_front() {
        let got = read_cat_file_batch(&mut &b"abc blob 18446744073709551615\nshort"[..], &["a"]);
        assert!(got.is_empty());
    }

    #[test]
    fn cat_file_batch_stops_at_a_truncated_body() {
        let got = read_cat_file_batch(&mut &b"abc blob 10\nshort"[..], &["a", "b"]);
        assert!(got.is_empty());
        let modes = HashMap::from([("a", TreeEntryMode::RegularFile)]);
        assert!(
            read_cat_file_batch_with_modes(&mut &b"abc blob 10\nshort"[..], &["a"], &modes)
                .is_none()
        );
    }

    #[test]
    fn verify_commit_header_returns_hash_length_and_rejects_missing_or_wrong_types() {
        let valid = b"abcdef1234 commit 4\nbody\n123456 blob 2\nhi\n";
        let mut cursor = std::io::Cursor::new(&valid[..]);
        assert_eq!(verify_cat_file_commit_header(&mut cursor), Some(5));
        let modes = HashMap::from([("f.txt", TreeEntryMode::RegularFile)]);
        let blobs = read_cat_file_batch_with_modes(&mut cursor, &["f.txt"], &modes).unwrap();
        assert_eq!(blobs.get("f.txt").map(String::as_str), Some("hi"));

        let sha1 = format!("{} commit 0\n\n", "a".repeat(40));
        assert_eq!(verify_cat_file_commit_header(&mut sha1.as_bytes()), Some(20));
        let sha256 = format!("{} commit 0\n\n", "b".repeat(64));
        assert_eq!(verify_cat_file_commit_header(&mut sha256.as_bytes()), Some(32));
        assert_eq!(verify_cat_file_commit_header(&mut &b"ab commit 0\n\n"[..]), Some(1));

        assert_eq!(verify_cat_file_commit_header(&mut &b"abcdef missing\n"[..]), None);
        assert_eq!(verify_cat_file_commit_header(&mut &b"abcdef tree 2\nhi\n"[..]), None);
        assert_eq!(verify_cat_file_commit_header(&mut &b"abcdef commit 10\nshort"[..]), None);
        assert_eq!(verify_cat_file_commit_header(&mut &b"abc commit 0\n\n"[..]), None);
        assert_eq!(verify_cat_file_commit_header(&mut &b"a commit 0\n\n"[..]), None);
        assert_eq!(verify_cat_file_commit_header(&mut &b" commit 0\n\n"[..]), None);
    }

    #[test]
    fn historical_content_for_mode_decides_each_entry_kind() {
        assert_eq!(
            historical_content_for_mode(Some(TreeEntryMode::RegularFile), Some("body".to_string())),
            Some("body".to_string())
        );
        assert_eq!(historical_content_for_mode(Some(TreeEntryMode::RegularFile), None), None);
        assert_eq!(
            historical_content_for_mode(
                Some(TreeEntryMode::Symlink),
                Some("target.txt".to_string())
            ),
            Some(String::new())
        );
        assert_eq!(
            historical_content_for_mode(Some(TreeEntryMode::Symlink), None),
            Some(String::new())
        );
        assert_eq!(
            historical_content_for_mode(Some(TreeEntryMode::Directory), Some("x".to_string())),
            None
        );
        assert_eq!(
            historical_content_for_mode(Some(TreeEntryMode::Submodule), Some("x".to_string())),
            None
        );
        assert_eq!(
            historical_content_for_mode(Some(TreeEntryMode::Other), Some("x".to_string())),
            None
        );
        assert_eq!(historical_content_for_mode(None, Some("x".to_string())), None);
    }

    #[test]
    fn split_parent_and_name_handles_root_nested_and_invalid_paths() {
        assert_eq!(split_parent_and_name("a.txt"), Some(("", "a.txt")));
        assert_eq!(split_parent_and_name("-dash.txt"), Some(("", "-dash.txt")));
        assert_eq!(split_parent_and_name("a:b/c~1.txt"), Some(("a:b", "c~1.txt")));
        assert_eq!(split_parent_and_name(""), None);
        assert_eq!(split_parent_and_name("/abs.txt"), None);
        assert_eq!(split_parent_and_name("dir/"), None);
        assert_eq!(split_parent_and_name("a//b.txt"), None);
        assert_eq!(split_parent_and_name("./a.txt"), None);
        assert_eq!(split_parent_and_name("../a.txt"), None);
    }

    #[test]
    fn read_cat_file_tree_modes_parses_sha1_and_sha256_and_filters_symlinks() {
        let mut tree = Vec::new();
        for (mode, name) in [
            ("100644", "reg.txt"),
            ("100755", "exec.sh"),
            ("120000", "link"),
            ("40000", "sub"),
            ("160000", "mod"),
        ] {
            tree.extend_from_slice(mode.as_bytes());
            tree.push(b' ');
            tree.extend_from_slice(name.as_bytes());
            tree.push(0);
            tree.extend_from_slice(&[0xab; 20]);
        }

        let mut stream = Vec::new();
        stream.extend_from_slice(format!("{} tree {}\n", "1".repeat(40), tree.len()).as_bytes());
        stream.extend_from_slice(&tree);
        stream.push(b'\n');
        // Second parent dir was replaced by a blob (not a tree), third is missing.
        stream.extend_from_slice(format!("{} blob 3\nfoo\n", "2".repeat(40)).as_bytes());
        stream.extend_from_slice(b"deadbeef:missing_dir missing\n");

        let root_wanted = HashMap::from([
            (b"reg.txt".as_slice(), "reg.txt"),
            (b"exec.sh".as_slice(), "exec.sh"),
            (b"link".as_slice(), "link"),
            (b"sub".as_slice(), "sub"),
            (b"mod".as_slice(), "mod"),
        ]);
        let blob_parent = HashMap::from([(b"x.txt".as_slice(), "was_blob/x.txt")]);
        let missing_parent = HashMap::from([(b"y.txt".as_slice(), "missing_dir/y.txt")]);
        let groups =
            [("", root_wanted), ("was_blob", blob_parent), ("missing_dir", missing_parent)];

        let modes = read_cat_file_tree_modes(&mut stream.as_slice(), &groups, 20).unwrap();
        assert_eq!(modes.get("reg.txt"), Some(&TreeEntryMode::RegularFile));
        assert_eq!(modes.get("exec.sh"), Some(&TreeEntryMode::RegularFile));
        assert_eq!(modes.get("link"), Some(&TreeEntryMode::Symlink));
        assert_eq!(modes.get("sub"), Some(&TreeEntryMode::Directory));
        assert_eq!(modes.get("mod"), Some(&TreeEntryMode::Submodule));
        assert!(!modes.contains_key("was_blob/x.txt"));
        assert!(!modes.contains_key("missing_dir/y.txt"));

        // Verify SHA-256 (32-byte raw OID) tree parsing too.
        let mut tree256 = Vec::new();
        tree256.extend_from_slice(b"120000 sym\0");
        tree256.extend_from_slice(&[0xcd; 32]);
        let mut s256 = Vec::new();
        s256.extend_from_slice(format!("{} tree {}\n", "3".repeat(64), tree256.len()).as_bytes());
        s256.extend_from_slice(&tree256);
        s256.push(b'\n');
        let g256 = [("", HashMap::from([(b"sym".as_slice(), "sym")]))];
        let m256 = read_cat_file_tree_modes(&mut s256.as_slice(), &g256, 32).unwrap();
        assert_eq!(m256.get("sym"), Some(&TreeEntryMode::Symlink));

        // Verify read_cat_file_batch_with_modes strips symlink target text.
        let batch_stream = b"aaaa blob 5\nhello\nbbbb blob 10\ntarget.txt\ncccc tree 0\n\n";
        let got = read_cat_file_batch_with_modes(
            &mut &batch_stream[..],
            &["reg.txt", "link", "sub"],
            &modes,
        )
        .unwrap();
        assert_eq!(got.get("reg.txt").map(String::as_str), Some("hello"));
        assert_eq!(got.get("link").map(String::as_str), Some(""));
        assert!(!got.contains_key("sub"));
    }

    #[test]
    fn read_cat_file_batch_with_modes_ignores_non_blob_for_regular_file_mode() {
        let modes = HashMap::from([
            ("tree_reply.txt", TreeEntryMode::RegularFile),
            ("commit_reply.txt", TreeEntryMode::RegularFile),
            ("real_blob.txt", TreeEntryMode::RegularFile),
        ]);
        let stream = b"aaaa tree 4\ntree\nbbbb commit 6\ncommit\ncccc blob 2\nhi\n";
        let got = read_cat_file_batch_with_modes(
            &mut &stream[..],
            &["tree_reply.txt", "commit_reply.txt", "real_blob.txt"],
            &modes,
        )
        .unwrap();
        assert!(!got.contains_key("tree_reply.txt"));
        assert!(!got.contains_key("commit_reply.txt"));
        assert_eq!(got.get("real_blob.txt").map(String::as_str), Some("hi"));
    }
}
