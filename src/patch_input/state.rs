//! The per-file state the patch parser accumulates, and how a finished file
//! section becomes a `FileDiff`.

use crate::diff::{DiffLine, FileDiff, LineSource};

use super::PatchError;
use super::grammar::unquote_git_path;

/// How a file was introduced in the patch.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum FileIntro {
    /// A `diff --git a/x b/x` header.
    Git,
    /// A bare `---`/`+++` header pair with no `diff --git`.
    Bare,
}

/// What a file's `---` or `+++` header said.
pub(super) enum SideHeader {
    /// The header has not appeared yet.
    Unseen,
    /// `/dev/null`: the side does not exist (new or deleted file).
    Null,
    /// A path, with its `a/` or `b/` marker stripped.
    Path(String),
}

impl SideHeader {
    pub(super) fn path(&self) -> Option<&str> {
        match self {
            Self::Path(path) => Some(path),
            Self::Unseen | Self::Null => None,
        }
    }
}

/// The `new file mode` / `deleted file mode` markers of a git header.
#[derive(Default)]
pub(super) struct FileModes {
    new_file: bool,
    deleted_file: bool,
}

/// Whether a file's section produced anything beyond its headers.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ContentState {
    /// Only headers so far.
    HeadersOnly,
    /// At least one hunk body line was seen.
    Hunks,
    /// A binary-file stub.
    Binary,
}

/// A file being accumulated by the parser.
pub(super) struct FileState {
    lines: Vec<DiffLine>,
    deleted_count: usize,
    intro: FileIntro,
    state: ContentState,
    old_side: SideHeader,
    new_side: SideHeader,
    /// The `a/x` and `b/x` paths of a `diff --git` header.
    git_paths: Option<(Option<String>, Option<String>)>,
    rename_from: Option<String>,
    rename_to: Option<String>,
    modes: FileModes,
}

impl FileState {
    pub(super) fn git(paths: (Option<String>, Option<String>)) -> Self {
        Self { intro: FileIntro::Git, git_paths: Some(paths), ..Self::bare() }
    }

    pub(super) fn bare() -> Self {
        Self {
            lines: Vec::new(),
            deleted_count: 0,
            intro: FileIntro::Bare,
            state: ContentState::HeadersOnly,
            old_side: SideHeader::Unseen,
            new_side: SideHeader::Unseen,
            git_paths: None,
            rename_from: None,
            rename_to: None,
            modes: FileModes::default(),
        }
    }

    /// The first hunk body line arrived.
    pub(super) fn note_hunk_started(&mut self) {
        self.state = ContentState::Hunks;
    }

    /// A `Binary files … differ` or `GIT binary patch` stub ended this file.
    pub(super) fn note_binary(&mut self) {
        self.state = ContentState::Binary;
    }

    /// The path of the pre-image: `rename from` overrides the `---` header,
    /// which overrides the `a/` side of `diff --git`.
    fn old_path(&self) -> Option<String> {
        self.rename_from
            .clone()
            .or_else(|| self.old_side.path().map(str::to_string))
            .or_else(|| self.git_paths.as_ref().and_then(|(old, _)| old.clone()))
    }

    /// The path of the post-image, with the same precedence as `old_path`.
    fn new_path(&self) -> Option<String> {
        self.rename_to
            .clone()
            .or_else(|| self.new_side.path().map(str::to_string))
            .or_else(|| self.git_paths.as_ref().and_then(|(_, new)| new.clone()))
    }

    /// Build the final `FileDiff`, or `None` for a section that never became a
    /// file (a bare `---` with no `+++` and no hunks).
    fn build(self) -> Option<FileDiff> {
        if self.intro == FileIntro::Bare
            && self.state == ContentState::HeadersOnly
            && matches!(self.new_side, SideHeader::Unseen)
        {
            return None;
        }

        let old_path = self.old_path();
        let new_path = self.new_path().unwrap_or_default();
        let is_new = self.modes.new_file || matches!(self.old_side, SideHeader::Null);
        let is_deleted = self.modes.deleted_file || matches!(self.new_side, SideHeader::Null);

        let header = if is_deleted {
            let path = old_path.as_deref().unwrap_or(new_path.as_str());
            DiffLine::deleted_file_header(path, self.deleted_count)
        } else if is_new {
            DiffLine::file_header(&new_path)
        } else if let Some(old) = old_path.as_deref().filter(|old| *old != new_path) {
            DiffLine::renamed_file_header(old, &new_path)
        } else {
            DiffLine::file_header(&new_path)
        };

        let mut lines = vec![header];
        if self.state == ContentState::Binary {
            lines.push(DiffLine::new(LineSource::Base, "[binary file]".to_string(), ' ', None));
        } else {
            lines.extend(self.lines);
        }

        let mut diff = FileDiff::new(lines);
        if !is_deleted
            && !is_new
            && let Some(old) = old_path.filter(|old| *old != new_path)
        {
            diff.old_path = Some(old);
        }
        Some(diff)
    }
}

/// Append a finished file section, dropping ones that never became a file.
pub(super) fn push_file(current: &mut Option<FileState>, files: &mut Vec<FileDiff>) {
    if let Some(state) = current.take()
        && let Some(diff) = state.build()
    {
        files.push(diff);
    }
}

/// Record one hunk body line on the file being accumulated.
pub(super) fn record_body_line(
    current: &mut Option<FileState>,
    line: DiffLine,
) -> Result<(), PatchError> {
    let Some(c) = current.as_mut() else {
        return Err(PatchError::plain("internal error: hunk body without a file"));
    };
    c.deleted_count += usize::from(line.source == LineSource::DeletedBase);
    c.state = ContentState::Hunks;
    c.lines.push(line);
    Ok(())
}

/// Route a `---` header: it attaches to the current file while that file is
/// still collecting its headers; otherwise it starts the next (bare) file.
pub(super) fn handle_old_marker(
    side: SideHeader,
    current: &mut Option<FileState>,
    files: &mut Vec<FileDiff>,
) {
    let attach = current.as_ref().is_some_and(|c| {
        matches!(c.old_side, SideHeader::Unseen) && c.state == ContentState::HeadersOnly
    });
    if !attach {
        push_file(current, files);
        *current = Some(FileState::bare());
    }
    if let Some(c) = current.as_mut() {
        c.old_side = side;
    }
}

/// Route a `+++` header: it must belong to the current file and appear once.
pub(super) fn handle_new_marker(
    side: SideHeader,
    line_no: usize,
    current: &mut Option<FileState>,
) -> Result<(), PatchError> {
    match current.as_mut() {
        Some(c) if matches!(c.new_side, SideHeader::Unseen) => {
            c.new_side = side;
            Ok(())
        }
        Some(_) => Err(PatchError::at(line_no, "duplicate +++ header")),
        None => Err(PatchError::at(line_no, "+++ header before any file header")),
    }
}

/// The result of recognizing an extended header line.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ExtResult {
    /// Recognized and absorbed (or deliberately ignored).
    Recognized,
    /// A binary-file stub: the current file ends here as a notice.
    BinaryStub,
}

/// Recognize a git extended header (`index`, modes, rename from/to, binary
/// stubs) inside a file's header section.
pub(super) fn handle_extended_header(
    raw: &str,
    line_no: usize,
    c: &mut FileState,
) -> Result<ExtResult, PatchError> {
    if raw.starts_with("index ")
        || raw.starts_with("old mode ")
        || raw.starts_with("new mode ")
        || raw.starts_with("similarity index")
        || raw.starts_with("dissimilarity index")
        || raw.starts_with('\\')
    {
        return Ok(ExtResult::Recognized);
    }
    if raw.starts_with("new file mode") {
        c.modes.new_file = true;
        return Ok(ExtResult::Recognized);
    }
    if raw.starts_with("deleted file mode") {
        c.modes.deleted_file = true;
        return Ok(ExtResult::Recognized);
    }
    if let Some(rest) = raw.strip_prefix("rename from ").or(raw.strip_prefix("copy from ")) {
        c.rename_from = Some(unquote_git_path(rest));
        return Ok(ExtResult::Recognized);
    }
    if let Some(rest) = raw.strip_prefix("rename to ").or(raw.strip_prefix("copy to ")) {
        c.rename_to = Some(unquote_git_path(rest));
        return Ok(ExtResult::Recognized);
    }
    if raw.starts_with("Binary files ") || raw == "GIT binary patch" {
        return Ok(ExtResult::BinaryStub);
    }
    Err(PatchError::at(line_no, format!("unrecognized patch line: {raw}")))
}
