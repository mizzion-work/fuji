//! Diff model, unified-diff parser and the diff sources the UI needs
//! (unstaged, staged, commit, range, stash), plus intra-line word highlights,
//! side-by-side alignment and blob reading for image diffs.

use std::collections::HashMap;
use std::ops::Range;
use std::path::{Path, PathBuf};

use crate::cli::Git;
use crate::error::{Error, Result};
use crate::repo::Repo;
use crate::types::Oid;

/// Lines longer than this (in chars) get no intra-line highlights.
const INTRA_MAX_CHARS: usize = 1000;

/// Options shared by every diff source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffOptions {
    /// Lines of context around changes; `u32::MAX` shows the whole file.
    pub context: u32,
    /// Ignore all whitespace (`-w`). Such diffs can't be used for partial staging.
    pub ignore_whitespace: bool,
    /// Detect renames and copies (`-M`).
    pub detect_renames: bool,
    /// Files bigger than this (bytes, either side) get `too_large` and no hunks.
    pub max_bytes: Option<u64>,
}

impl Default for DiffOptions {
    fn default() -> Self {
        Self {
            context: 3,
            ignore_whitespace: false,
            detect_renames: true,
            max_bytes: None,
        }
    }
}

/// How a file changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ChangeKind {
    /// New file.
    Added,
    /// Removed file.
    Deleted,
    /// Content and/or mode changed.
    Modified,
    /// Renamed, possibly with content changes.
    Renamed {
        /// Similarity index (0-100).
        similarity: u8,
    },
    /// Copied, possibly with content changes.
    Copied {
        /// Similarity index (0-100).
        similarity: u8,
    },
    /// File type changed (e.g. file to symlink).
    TypeChanged,
}

/// One file of a diff.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileDiff {
    /// Path before the change (equal to `new_path` unless renamed/copied).
    pub old_path: String,
    /// Path after the change (equal to `old_path` for deletions).
    pub new_path: String,
    /// Kind of change.
    pub change: ChangeKind,
    /// Old file mode (e.g. `0o100644`), when known.
    pub old_mode: Option<u32>,
    /// New file mode, when known.
    pub new_mode: Option<u32>,
    /// Old blob id from the `index` line, when present (None for /dev/null).
    pub old_oid: Option<String>,
    /// New blob id from the `index` line, when present (None for /dev/null or unknown).
    pub new_oid: Option<String>,
    /// Git considers the content binary.
    pub binary: bool,
    /// The path has an image extension.
    pub is_image: bool,
    /// The entry is a submodule (gitlink).
    pub is_submodule: bool,
    /// Skipped because it exceeds `DiffOptions::max_bytes`.
    pub too_large: bool,
    /// Hunks (empty for binary, too large, pure renames and mode-only changes).
    pub hunks: Vec<Hunk>,
}

impl FileDiff {
    fn empty() -> Self {
        Self {
            old_path: String::new(),
            new_path: String::new(),
            change: ChangeKind::Modified,
            old_mode: None,
            new_mode: None,
            old_oid: None,
            new_oid: None,
            binary: false,
            is_image: false,
            is_submodule: false,
            too_large: false,
            hunks: Vec::new(),
        }
    }

    /// An unchanged entry (no hunks) with these paths.
    pub fn new_named(old_path: &str, new_path: &str) -> Self {
        Self {
            old_path: old_path.to_string(),
            new_path: new_path.to_string(),
            ..Self::empty()
        }
    }

    /// The path to show for this file (the new path, or the old one for deletions).
    pub fn path(&self) -> &str {
        if self.change == ChangeKind::Deleted {
            &self.old_path
        } else {
            &self.new_path
        }
    }

    /// Number of added and removed lines.
    pub fn stats(&self) -> (usize, usize) {
        let mut a = 0;
        let mut r = 0;
        for l in self.hunks.iter().flat_map(|h| &h.lines) {
            match l.kind {
                LineKind::Added => a += 1,
                LineKind::Removed => r += 1,
                LineKind::Context => {}
            }
        }
        (a, r)
    }
}

/// One `@@` hunk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hunk {
    /// First old line (or the line before, when `old_lines` is 0).
    pub old_start: u32,
    /// Number of old lines.
    pub old_lines: u32,
    /// First new line (or the line before, when `new_lines` is 0).
    pub new_start: u32,
    /// Number of new lines.
    pub new_lines: u32,
    /// Text after the second `@@` (function context), trimmed.
    pub section_header: String,
    /// Lines of the hunk.
    pub lines: Vec<DiffLine>,
    /// Explicit side-by-side rows as indices into `lines` (old, new), set by
    /// diffs that align lines themselves (difftastic). `None`: removed runs
    /// pair with the following added runs, see [`side_by_side`].
    pub align: Option<Vec<(Option<usize>, Option<usize>)>>,
}

/// Kind of a diff line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LineKind {
    /// Unchanged line (` `).
    Context,
    /// Added line (`+`).
    Added,
    /// Removed line (`-`).
    Removed,
}

/// One line of a hunk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffLine {
    /// Kind of line.
    pub kind: LineKind,
    /// Line number in the old file (context and removed lines).
    pub old_no: Option<u32>,
    /// Line number in the new file (context and added lines).
    pub new_no: Option<u32>,
    /// Content without the prefix and without the trailing `\n` (a `\r` is kept).
    pub text: String,
    /// Original bytes when the content is not valid UTF-8 (`text` is lossy then).
    pub raw: Option<Vec<u8>>,
    /// The line is followed by `\ No newline at end of file`.
    pub no_newline_at_eof: bool,
    /// Byte ranges of `text` that changed relative to the paired line.
    pub intra: Vec<Range<usize>>,
}

impl DiffLine {
    /// The original line bytes (without prefix or newline).
    pub fn bytes(&self) -> &[u8] {
        self.raw.as_deref().unwrap_or(self.text.as_bytes())
    }
}

/// One row of a side-by-side view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SideBySideRow {
    /// Old side (context or removed line).
    pub left: Option<DiffLine>,
    /// New side (context or added line).
    pub right: Option<DiffLine>,
}

/// Which version of a file to read with [`read_blob`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BlobSpec {
    /// The file in HEAD.
    Head(String),
    /// The file in the index (stage 0).
    Index(String),
    /// The file on disk.
    Worktree(String),
    /// The file in a given commit.
    Commit(Oid, String),
}

// ---------------------------------------------------------------------------
// Parsing
// ---------------------------------------------------------------------------

/// Parses `git diff` style unified output (with or without git headers).
///
/// Combined diffs (`diff --cc`, produced for unmerged paths) are skipped.
pub fn parse_unified(input: &[u8]) -> Result<Vec<FileDiff>> {
    let mut lines: Vec<&[u8]> = input.split(|&b| b == b'\n').collect();
    if lines.last().is_some_and(|l| l.is_empty()) {
        lines.pop();
    }
    let mut files = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i];
        if line.starts_with(b"diff --git ") {
            let (fd, next) = parse_file(&lines, i, true)?;
            files.push(fd);
            i = next;
        } else if line.starts_with(b"--- ")
            && lines.get(i + 1).is_some_and(|l| l.starts_with(b"+++ "))
        {
            let (fd, next) = parse_file(&lines, i, false)?;
            files.push(fd);
            i = next;
        } else {
            // `diff --cc`, `* Unmerged path`, stray text: skip.
            i += 1;
            if line.starts_with(b"diff --cc ") || line.starts_with(b"diff --combined ") {
                while i < lines.len() && !lines[i].starts_with(b"diff ") {
                    i += 1;
                }
            }
        }
    }
    Ok(files)
}

fn lossy(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

fn parse_mode(b: &[u8]) -> Option<u32> {
    u32::from_str_radix(std::str::from_utf8(b).ok()?.trim(), 8).ok()
}

fn strip_prefix_ab(p: String, prefix: &str) -> String {
    match p.strip_prefix(prefix) {
        Some(s) => s.to_string(),
        None => p,
    }
}

/// Decodes a C-style quoted string starting at `s[0] == '"'`.
/// Returns the bytes and the number of input bytes consumed.
fn unquote(s: &[u8]) -> Option<(Vec<u8>, usize)> {
    if s.first() != Some(&b'"') {
        return None;
    }
    let mut out = Vec::new();
    let mut i = 1;
    while i < s.len() {
        match s[i] {
            b'"' => return Some((out, i + 1)),
            b'\\' => {
                let c = *s.get(i + 1)?;
                i += 2;
                match c {
                    b'a' => out.push(7),
                    b'b' => out.push(8),
                    b'f' => out.push(12),
                    b'n' => out.push(b'\n'),
                    b'r' => out.push(b'\r'),
                    b't' => out.push(b'\t'),
                    b'v' => out.push(11),
                    b'0'..=b'7' => {
                        let mut v: u32 = (c - b'0') as u32;
                        let mut k = 0;
                        while k < 2 && i < s.len() && (b'0'..=b'7').contains(&s[i]) {
                            v = v * 8 + (s[i] - b'0') as u32;
                            i += 1;
                            k += 1;
                        }
                        out.push(v as u8);
                    }
                    other => out.push(other),
                }
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    None
}

/// Parses a path field of a `---`/`+++`/`rename from` line. None for /dev/null.
fn parse_path_field(s: &[u8]) -> Option<String> {
    if s.first() == Some(&b'"')
        && let Some((v, _)) = unquote(s)
    {
        return Some(lossy(&v));
    }
    // Git appends a tab when the name contains a space; traditional diffs put
    // a timestamp after a tab.
    let s = match s.iter().position(|&b| b == b'\t') {
        Some(p) => &s[..p],
        None => s,
    };
    if s == b"/dev/null" {
        return None;
    }
    Some(lossy(s))
}

/// Best-effort paths from `diff --git a/X b/Y` (X, Y still prefixed).
fn parse_git_header(rest: &[u8]) -> (Option<String>, Option<String>) {
    if rest.first() == Some(&b'"') {
        let Some((a, used)) = unquote(rest) else {
            return (None, None);
        };
        let tail = rest.get(used + 1..).unwrap_or(&[]);
        let b = if tail.first() == Some(&b'"') {
            unquote(tail).map(|(v, _)| v)
        } else {
            Some(tail.to_vec())
        };
        return (Some(lossy(&a)), b.map(|v| lossy(&v)));
    }
    if let Some(p) = find(rest, b" \"") {
        let b = unquote(&rest[p + 1..]).map(|(v, _)| lossy(&v));
        return (Some(lossy(&rest[..p])), b);
    }
    // Same name on both sides: "a/X b/X".
    let n = rest.len();
    if n >= 5 && (n - 1).is_multiple_of(2) {
        let half = (n - 1) / 2;
        if rest[half] == b' ' && rest[2..half] == rest[half + 3..] {
            return (Some(lossy(&rest[..half])), Some(lossy(&rest[half + 1..])));
        }
    }
    if let Some(p) = find(rest, b" b/") {
        return (Some(lossy(&rest[..p])), Some(lossy(&rest[p + 1..])));
    }
    (None, None)
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

/// Parses one file section starting at `lines[start]`. Returns the diff and the next index.
fn parse_file(lines: &[&[u8]], start: usize, git_header: bool) -> Result<(FileDiff, usize)> {
    let mut fd = FileDiff::empty();
    let mut i = start;
    let (mut hdr_a, mut hdr_b) = (None, None);
    if git_header {
        let (a, b) = parse_git_header(&lines[i][b"diff --git ".len()..]);
        hdr_a = a.map(|p| strip_prefix_ab(p, "a/"));
        hdr_b = b.map(|p| strip_prefix_ab(p, "b/"));
        i += 1;
    }
    let (mut from_old, mut from_new): (Option<Option<String>>, Option<Option<String>>) =
        (None, None);
    let (mut rename_from, mut rename_to) = (None, None);
    let (mut is_rename, mut is_copy, mut is_new, mut is_deleted) = (false, false, false, false);
    let mut similarity = 0u8;

    // Extended headers and ---/+++.
    while i < lines.len() {
        let l = lines[i];
        if l.starts_with(b"@@ ") || l.starts_with(b"diff ") {
            break;
        }
        if let Some(v) = l.strip_prefix(b"--- ") {
            if from_old.is_some() {
                break; // a new headerless section
            }
            from_old = Some(parse_path_field(v).map(|p| strip_prefix_ab(p, "a/")));
        } else if let Some(v) = l.strip_prefix(b"+++ ") {
            from_new = Some(parse_path_field(v).map(|p| strip_prefix_ab(p, "b/")));
        } else if let Some(v) = l.strip_prefix(b"old mode ") {
            fd.old_mode = parse_mode(v);
        } else if let Some(v) = l.strip_prefix(b"new mode ") {
            fd.new_mode = parse_mode(v);
        } else if let Some(v) = l.strip_prefix(b"deleted file mode ") {
            is_deleted = true;
            fd.old_mode = parse_mode(v);
        } else if let Some(v) = l.strip_prefix(b"new file mode ") {
            is_new = true;
            fd.new_mode = parse_mode(v);
        } else if let Some(v) = l.strip_prefix(b"similarity index ") {
            similarity = lossy(v).trim_end_matches('%').parse().unwrap_or(0);
        } else if let Some(v) = l.strip_prefix(b"rename from ") {
            is_rename = true;
            rename_from = parse_path_field(v);
        } else if let Some(v) = l.strip_prefix(b"rename to ") {
            is_rename = true;
            rename_to = parse_path_field(v);
        } else if let Some(v) = l.strip_prefix(b"copy from ") {
            is_copy = true;
            rename_from = parse_path_field(v);
        } else if let Some(v) = l.strip_prefix(b"copy to ") {
            is_copy = true;
            rename_to = parse_path_field(v);
        } else if let Some(v) = l.strip_prefix(b"index ") {
            let s = lossy(v);
            let mut parts = s.split(' ');
            if let Some((a, b)) = parts.next().and_then(|r| r.split_once("..")) {
                let zero = |x: &str| x.bytes().all(|c| c == b'0');
                fd.old_oid = (!zero(a)).then(|| a.to_string());
                fd.new_oid = (!zero(b)).then(|| b.to_string());
            }
            if let Some(m) = parts.next().and_then(|m| parse_mode(m.as_bytes())) {
                fd.old_mode.get_or_insert(m);
                fd.new_mode.get_or_insert(m);
            }
        } else if l.starts_with(b"Binary files ") || l == b"GIT binary patch" {
            fd.binary = true;
            if l == b"GIT binary patch" {
                i += 1;
                while i < lines.len() && !lines[i].starts_with(b"diff ") {
                    i += 1;
                }
                break;
            }
        }
        i += 1;
    }

    // Hunks.
    while i < lines.len() && lines[i].starts_with(b"@@ ") {
        let (hunk, next) = parse_hunk(lines, i)?;
        fd.hunks.push(hunk);
        i = next;
    }

    // Resolve paths.
    let old = rename_from.or(from_old.clone().flatten()).or(hdr_a.clone());
    let new = rename_to.or(from_new.clone().flatten()).or(hdr_b.clone());
    if from_old == Some(None) {
        is_new = true;
    }
    if from_new == Some(None) {
        is_deleted = true;
    }
    let old = old.or(new.clone()).unwrap_or_default();
    let new = new.unwrap_or_else(|| old.clone());
    fd.old_path = old;
    fd.new_path = new;
    if is_new {
        fd.old_path = fd.new_path.clone();
    }
    if is_deleted {
        fd.new_path = fd.old_path.clone();
    }

    fd.change = if is_rename {
        ChangeKind::Renamed { similarity }
    } else if is_copy {
        ChangeKind::Copied { similarity }
    } else if is_new {
        ChangeKind::Added
    } else if is_deleted {
        ChangeKind::Deleted
    } else if let (Some(a), Some(b)) = (fd.old_mode, fd.new_mode) {
        if a & 0o170000 != b & 0o170000 {
            ChangeKind::TypeChanged
        } else {
            ChangeKind::Modified
        }
    } else {
        ChangeKind::Modified
    };
    fd.is_submodule = fd.old_mode == Some(0o160000)
        || fd.new_mode == Some(0o160000)
        || (!fd.hunks.is_empty()
            && fd
                .hunks
                .iter()
                .flat_map(|h| &h.lines)
                .all(|l| l.text.starts_with("Subproject commit ")));
    fd.is_image = is_image_path(fd.path());
    Ok((fd, i))
}

fn parse_range(s: &str) -> Option<(u32, u32)> {
    match s.split_once(',') {
        Some((a, b)) => Some((a.parse().ok()?, b.parse().ok()?)),
        None => Some((s.parse().ok()?, 1)),
    }
}

fn parse_hunk(lines: &[&[u8]], start: usize) -> Result<(Hunk, usize)> {
    let header = lossy(lines[start]);
    let bad = || Error::Parse(format!("bad hunk header: {header}"));
    let rest = header.strip_prefix("@@ ").ok_or_else(bad)?;
    let end = rest.find(" @@").ok_or_else(bad)?;
    let mut ranges = rest[..end].split(' ');
    let old = ranges
        .next()
        .and_then(|r| r.strip_prefix('-'))
        .and_then(parse_range)
        .ok_or_else(bad)?;
    let new = ranges
        .next()
        .and_then(|r| r.strip_prefix('+'))
        .and_then(parse_range)
        .ok_or_else(bad)?;
    let section_header = rest[end + 3..].trim().to_string();
    let mut hunk = Hunk {
        old_start: old.0,
        old_lines: old.1,
        new_start: new.0,
        new_lines: new.1,
        section_header,
        lines: Vec::new(),
        align: None,
    };
    let (mut old_rem, mut new_rem) = (old.1, new.1);
    let (mut old_no, mut new_no) = (old.0, new.0);
    let mut i = start + 1;
    while i < lines.len() && (old_rem > 0 || new_rem > 0) {
        let l = lines[i];
        let (kind, body) = match l.first() {
            Some(b' ') => (LineKind::Context, &l[1..]),
            None => (LineKind::Context, l),
            Some(b'-') => (LineKind::Removed, &l[1..]),
            Some(b'+') => (LineKind::Added, &l[1..]),
            Some(b'\\') => {
                if let Some(last) = hunk.lines.last_mut() {
                    last.no_newline_at_eof = true;
                }
                i += 1;
                continue;
            }
            _ => break,
        };
        let (o, n) = match kind {
            LineKind::Context => {
                if old_rem == 0 || new_rem == 0 {
                    break;
                }
                old_rem -= 1;
                new_rem -= 1;
                (Some(old_no), Some(new_no))
            }
            LineKind::Removed => {
                if old_rem == 0 {
                    break;
                }
                old_rem -= 1;
                (Some(old_no), None)
            }
            LineKind::Added => {
                if new_rem == 0 {
                    break;
                }
                new_rem -= 1;
                (None, Some(new_no))
            }
        };
        if o.is_some() {
            old_no += 1;
        }
        if n.is_some() {
            new_no += 1;
        }
        let (text, raw) = match std::str::from_utf8(body) {
            Ok(s) => (s.to_string(), None),
            Err(_) => (lossy(body), Some(body.to_vec())),
        };
        hunk.lines.push(DiffLine {
            kind,
            old_no: o,
            new_no: n,
            text,
            raw,
            no_newline_at_eof: false,
            intra: Vec::new(),
        });
        i += 1;
    }
    if i < lines.len() && lines[i].first() == Some(&b'\\') {
        if let Some(last) = hunk.lines.last_mut() {
            last.no_newline_at_eof = true;
        }
        i += 1;
    }
    compute_intra(&mut hunk);
    Ok((hunk, i))
}

/// True for common image file extensions.
pub fn is_image_path(path: &str) -> bool {
    let ext = Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    matches!(
        ext.as_str(),
        "png"
            | "jpg"
            | "jpeg"
            | "gif"
            | "bmp"
            | "webp"
            | "ico"
            | "icns"
            | "tif"
            | "tiff"
            | "svg"
            | "heic"
            | "avif"
    )
}

// ---------------------------------------------------------------------------
// Intra-line highlights and side-by-side
// ---------------------------------------------------------------------------

fn push_range(v: &mut Vec<Range<usize>>, r: Range<usize>) {
    if r.is_empty() {
        return;
    }
    if let Some(last) = v.last_mut()
        && last.end == r.start
    {
        last.end = r.end;
        return;
    }
    v.push(r);
}

/// Word-level changed byte ranges of `old` and `new`.
pub fn word_changes(old: &str, new: &str) -> (Vec<Range<usize>>, Vec<Range<usize>>) {
    let diff = similar::TextDiff::configure().diff_unicode_words(old, new);
    let (mut oi, mut ni) = (0usize, 0usize);
    let (mut ro, mut rn) = (Vec::new(), Vec::new());
    for change in diff.iter_all_changes() {
        let len = change.value().len();
        match change.tag() {
            similar::ChangeTag::Equal => {
                oi += len;
                ni += len;
            }
            similar::ChangeTag::Delete => {
                push_range(&mut ro, oi..oi + len);
                oi += len;
            }
            similar::ChangeTag::Insert => {
                push_range(&mut rn, ni..ni + len);
                ni += len;
            }
        }
    }
    if oi != old.len() || ni != new.len() {
        // Tokenisation didn't cover the input; don't report wrong ranges.
        return (Vec::new(), Vec::new());
    }
    (ro, rn)
}

fn too_long(s: &str) -> bool {
    s.len() > INTRA_MAX_CHARS && s.chars().count() > INTRA_MAX_CHARS
}

/// Fills `intra` for runs of removed lines followed by runs of added lines.
fn compute_intra(hunk: &mut Hunk) {
    let lines = &mut hunk.lines;
    let mut i = 0;
    while i < lines.len() {
        if lines[i].kind != LineKind::Removed {
            i += 1;
            continue;
        }
        let rs = i;
        while i < lines.len() && lines[i].kind == LineKind::Removed {
            i += 1;
        }
        let as_ = i;
        while i < lines.len() && lines[i].kind == LineKind::Added {
            i += 1;
        }
        let pairs = (as_ - rs).min(i - as_);
        for k in 0..pairs {
            let (o, n) = (rs + k, as_ + k);
            if too_long(&lines[o].text) || too_long(&lines[n].text) {
                continue;
            }
            let (ro, rn) = word_changes(&lines[o].text, &lines[n].text);
            lines[o].intra = ro;
            lines[n].intra = rn;
        }
    }
}

/// Aligns a hunk into side-by-side rows: context on both sides, removed runs
/// next to the following added runs.
pub fn side_by_side(hunk: &Hunk) -> Vec<SideBySideRow> {
    let lines = &hunk.lines;
    if let Some(align) = &hunk.align {
        return align
            .iter()
            .map(|&(l, r)| SideBySideRow {
                left: l.and_then(|i| lines.get(i).cloned()),
                right: r.and_then(|i| lines.get(i).cloned()),
            })
            .collect();
    }
    let mut rows = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        match lines[i].kind {
            LineKind::Context => {
                rows.push(SideBySideRow {
                    left: Some(lines[i].clone()),
                    right: Some(lines[i].clone()),
                });
                i += 1;
            }
            LineKind::Added => {
                rows.push(SideBySideRow {
                    left: None,
                    right: Some(lines[i].clone()),
                });
                i += 1;
            }
            LineKind::Removed => {
                let rs = i;
                while i < lines.len() && lines[i].kind == LineKind::Removed {
                    i += 1;
                }
                let as_ = i;
                while i < lines.len() && lines[i].kind == LineKind::Added {
                    i += 1;
                }
                let (nr, na) = (as_ - rs, i - as_);
                for k in 0..nr.max(na) {
                    rows.push(SideBySideRow {
                        left: (k < nr).then(|| lines[rs + k].clone()),
                        right: (k < na).then(|| lines[as_ + k].clone()),
                    });
                }
            }
        }
    }
    rows
}

// ---------------------------------------------------------------------------
// Sources
// ---------------------------------------------------------------------------

/// Where the "new" side of a diff lives (decides how unknown sizes are read).
#[derive(Clone, Copy, PartialEq, Eq)]
enum NewSide {
    Worktree,
    Objects,
}

struct DiffRun<'a> {
    repo: &'a Repo,
    /// Revisions / flags after `diff` (e.g. `--cached`, `A`, `B`).
    revs: Vec<String>,
    index_file: Option<PathBuf>,
    new_side: NewSide,
}

impl<'a> DiffRun<'a> {
    fn git(&self) -> Git<'a> {
        let mut g = self.repo.read().env("GIT_LITERAL_PATHSPECS", "1");
        if let Some(ix) = &self.index_file {
            g = g.env("GIT_INDEX_FILE", ix);
        }
        g
    }

    fn common_args(opts: &DiffOptions) -> Vec<String> {
        let ctx = opts.context.min(999_999_999);
        let mut v: Vec<String> = [
            "diff",
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            "--submodule=short",
            "--src-prefix=a/",
            "--dst-prefix=b/",
            "--full-index",
            "--no-relative",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        v.push(format!("-U{ctx}"));
        if opts.ignore_whitespace {
            v.push("--ignore-all-space".into());
        }
        v.push(if opts.detect_renames {
            "-M".into()
        } else {
            "--no-renames".into()
        });
        v
    }

    fn run(&self, paths: &[String], opts: &DiffOptions) -> Result<Vec<FileDiff>> {
        let Some(max) = opts.max_bytes else {
            return self.run_patch(paths, opts);
        };
        let raw = self.raw(paths, opts)?;
        let sizes = self.sizes(&raw)?;
        let mut large = Vec::new();
        let mut keep_paths: Vec<String> = Vec::new();
        for (rec, (so, sn)) in raw.iter().zip(sizes) {
            if so.max(sn) > max {
                large.push(rec.to_file_diff());
            } else {
                keep_paths.push(rec.old_path.clone());
                if rec.new_path != rec.old_path {
                    keep_paths.push(rec.new_path.clone());
                }
            }
        }
        if large.is_empty() {
            return self.run_patch(paths, opts);
        }
        let mut out = if keep_paths.is_empty() {
            Vec::new()
        } else {
            self.run_patch(&keep_paths, opts)?
        };
        out.extend(large);
        let order: HashMap<&str, usize> = raw
            .iter()
            .enumerate()
            .map(|(i, r)| (r.new_path.as_str(), i))
            .collect();
        out.sort_by_key(|f| {
            order
                .get(f.new_path.as_str())
                .copied()
                .unwrap_or(usize::MAX)
        });
        Ok(out)
    }

    /// `git diff` with a patch. Long path lists are split over several
    /// invocations (`git diff` has no `--pathspec-from-file`); the results
    /// are then put back in git's path order. Renames whose two sides land in
    /// different chunks show as a delete plus an add.
    fn run_patch(&self, paths: &[String], opts: &DiffOptions) -> Result<Vec<FileDiff>> {
        let chunks = crate::cli::path_chunks(paths);
        let mut files = Vec::new();
        for chunk in &chunks {
            let out = self
                .git()
                .args(Self::common_args(opts))
                .args(&self.revs)
                .arg("--")
                .args(*chunk)
                .run_bytes()?;
            files.extend(parse_unified(&out)?);
        }
        if chunks.len() > 1 {
            files.sort_by(|a, b| a.path().as_bytes().cmp(b.path().as_bytes()));
        }
        Ok(files)
    }

    fn raw(&self, paths: &[String], opts: &DiffOptions) -> Result<Vec<RawRecord>> {
        let mut args = vec![
            "diff".to_string(),
            "--raw".into(),
            "-z".into(),
            "--no-abbrev".into(),
            "--no-relative".into(),
        ];
        args.push(if opts.detect_renames {
            "-M".into()
        } else {
            "--no-renames".into()
        });
        let mut recs = Vec::new();
        for chunk in crate::cli::path_chunks(paths) {
            let out = self
                .git()
                .args(&args)
                .args(&self.revs)
                .arg("--")
                .args(chunk)
                .run_bytes()?;
            recs.extend(parse_raw(&out)?);
        }
        Ok(recs)
    }

    /// (old size, new size) for each record.
    fn sizes(&self, raw: &[RawRecord]) -> Result<Vec<(u64, u64)>> {
        let mut oids: Vec<&str> = Vec::new();
        for r in raw {
            for (oid, mode) in [(&r.old_oid, r.old_mode), (&r.new_oid, r.new_mode)] {
                if let Some(o) = oid
                    && mode != 0o160000
                {
                    oids.push(o);
                }
            }
        }
        let mut known: HashMap<String, u64> = HashMap::new();
        if !oids.is_empty() {
            let input = oids.join("\n") + "\n";
            let out = self
                .repo
                .read()
                .args(["cat-file", "--batch-check=%(objectname) %(objectsize)"])
                .stdin(input)
                .run()?;
            for line in out.lines() {
                if let Some((o, s)) = line.split_once(' ')
                    && let Ok(n) = s.parse()
                {
                    known.insert(o.to_string(), n);
                }
            }
        }
        let size_of = |oid: &Option<String>, path: &str, mode: u32, is_new: bool| -> u64 {
            match oid {
                Some(o) => known.get(o).copied().unwrap_or(0),
                None if is_new && mode != 0 && self.new_side == NewSide::Worktree => {
                    std::fs::symlink_metadata(self.repo.workdir.join(path))
                        .map(|m| m.len())
                        .unwrap_or(0)
                }
                None => 0,
            }
        };
        Ok(raw
            .iter()
            .map(|r| {
                (
                    size_of(&r.old_oid, &r.old_path, r.old_mode, false),
                    size_of(&r.new_oid, &r.new_path, r.new_mode, true),
                )
            })
            .collect())
    }
}

/// One record of `git diff --raw -z`.
struct RawRecord {
    old_mode: u32,
    new_mode: u32,
    old_oid: Option<String>,
    new_oid: Option<String>,
    status: u8,
    score: u8,
    old_path: String,
    new_path: String,
}

impl RawRecord {
    fn to_file_diff(&self) -> FileDiff {
        let change = match self.status {
            b'A' => ChangeKind::Added,
            b'D' => ChangeKind::Deleted,
            b'R' => ChangeKind::Renamed {
                similarity: self.score,
            },
            b'C' => ChangeKind::Copied {
                similarity: self.score,
            },
            b'T' => ChangeKind::TypeChanged,
            _ => ChangeKind::Modified,
        };
        let mode = |m: u32| (m != 0).then_some(m);
        let path = if change == ChangeKind::Deleted {
            &self.old_path
        } else {
            &self.new_path
        };
        FileDiff {
            old_path: self.old_path.clone(),
            new_path: self.new_path.clone(),
            change,
            old_mode: mode(self.old_mode),
            new_mode: mode(self.new_mode),
            old_oid: self.old_oid.clone(),
            new_oid: self.new_oid.clone(),
            binary: false,
            is_image: is_image_path(path),
            is_submodule: self.old_mode == 0o160000 || self.new_mode == 0o160000,
            too_large: true,
            hunks: Vec::new(),
        }
    }
}

fn parse_raw(out: &[u8]) -> Result<Vec<RawRecord>> {
    let mut fields = out.split(|&b| b == 0).filter(|f| !f.is_empty());
    let mut recs = Vec::new();
    while let Some(meta) = fields.next() {
        let meta = lossy(meta);
        let meta = meta
            .strip_prefix(':')
            .ok_or_else(|| Error::Parse(format!("bad raw record: {meta}")))?;
        let parts: Vec<&str> = meta.split(' ').collect();
        if parts.len() < 5 {
            return Err(Error::Parse(format!("bad raw record: {meta}")));
        }
        let oid = |s: &str| (!s.bytes().all(|c| c == b'0')).then(|| s.to_string());
        let status = parts[4].as_bytes().first().copied().unwrap_or(b'M');
        let score = parts[4][1..].parse().unwrap_or(0);
        let p1 = lossy(
            fields
                .next()
                .ok_or_else(|| Error::Parse("raw record without path".into()))?,
        );
        let p2 = if matches!(status, b'R' | b'C') {
            lossy(
                fields
                    .next()
                    .ok_or_else(|| Error::Parse("rename without target".into()))?,
            )
        } else {
            p1.clone()
        };
        recs.push(RawRecord {
            old_mode: u32::from_str_radix(parts[0], 8).unwrap_or(0),
            new_mode: u32::from_str_radix(parts[1], 8).unwrap_or(0),
            old_oid: oid(parts[2]),
            new_oid: oid(parts[3]),
            status,
            score,
            old_path: p1,
            new_path: p2,
        });
    }
    Ok(recs)
}

/// Id of the empty tree in this repository's hash format.
pub(crate) fn empty_tree(repo: &Repo) -> Result<String> {
    Ok(repo
        .read()
        .args(["hash-object", "-t", "tree", "--stdin"])
        .stdin(Vec::new())
        .run()?
        .trim()
        .to_string())
}

/// A throwaway copy of the index, removed on drop.
struct TempIndex(PathBuf);

impl TempIndex {
    fn new(repo: &Repo) -> Result<Self> {
        use std::sync::atomic::{AtomicU64, Ordering};
        static N: AtomicU64 = AtomicU64::new(0);
        let p = std::env::temp_dir().join(format!(
            "fuji-index-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        let src = repo.git_path("index");
        if src.exists() {
            let tmp = Self(p);
            std::fs::copy(&src, &tmp.0)?;
            // Git decides which entries are "racily clean" (stat data can't be
            // trusted) by comparing them with the index file's mtime, so the
            // copy must keep the original mtime or recent edits get missed.
            let mtime = std::fs::metadata(&src)?.modified()?;
            std::fs::OpenOptions::new()
                .write(true)
                .open(&tmp.0)?
                .set_modified(mtime)?;
            return Ok(tmp);
        }
        Ok(Self(p))
    }
}

impl Drop for TempIndex {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
        let mut lock = self.0.clone().into_os_string();
        lock.push(".lock");
        let _ = std::fs::remove_file(lock);
    }
}

/// Untracked (not ignored) files under `paths`, as reported by `ls-files`.
pub(crate) fn untracked_files(repo: &Repo, paths: &[String]) -> Result<Vec<String>> {
    let mut files = Vec::new();
    for chunk in crate::cli::path_chunks(paths) {
        let out = repo
            .read()
            .env("GIT_LITERAL_PATHSPECS", "1")
            .args(["ls-files", "-z", "--others", "--exclude-standard", "--"])
            .args(chunk)
            .run_bytes()?;
        files.extend(
            out.split(|&b| b == 0)
                .filter(|f| !f.is_empty() && !f.ends_with(b"/"))
                .map(lossy),
        );
    }
    files.sort();
    files.dedup();
    Ok(files)
}

/// Index → worktree diff, untracked files included as all-added files.
pub fn diff_unstaged(repo: &Repo, paths: &[String], opts: &DiffOptions) -> Result<Vec<FileDiff>> {
    diff_worktree_against(repo, Vec::new(), paths, opts)
}

/// HEAD → worktree diff (staged and unstaged together, empty tree when HEAD
/// is unborn), untracked files included as all-added files: everything the
/// worktree changed since its last commit, as an agent's live diff shows it.
pub fn diff_worktree_head(
    repo: &Repo,
    paths: &[String],
    opts: &DiffOptions,
) -> Result<Vec<FileDiff>> {
    let base = match repo.rev_parse("HEAD")? {
        Some(o) => o.0,
        None => empty_tree(repo)?,
    };
    diff_worktree_against(repo, vec![base], paths, opts)
}

/// `git diff [revs]` with the worktree as the new side, untracked files
/// marked intent-to-add in a private copy of the index.
fn diff_worktree_against(
    repo: &Repo,
    revs: Vec<String>,
    paths: &[String],
    opts: &DiffOptions,
) -> Result<Vec<FileDiff>> {
    let untracked = untracked_files(repo, paths)?;
    let mut run = DiffRun {
        repo,
        revs,
        index_file: None,
        new_side: NewSide::Worktree,
    };
    if untracked.is_empty() {
        return run.run(paths, opts);
    }
    // Mark untracked files intent-to-add in a private copy of the index so a
    // single `git diff` shows them as new files without touching the real index.
    let tmp = TempIndex::new(repo)?;
    let mut list = Vec::new();
    for p in &untracked {
        list.extend_from_slice(p.as_bytes());
        list.push(0);
    }
    repo.git()
        .env("GIT_INDEX_FILE", &tmp.0)
        .env("GIT_LITERAL_PATHSPECS", "1")
        .args([
            "-c",
            "core.splitIndex=false",
            "add",
            "--intent-to-add",
            "--pathspec-from-file=-",
            "--pathspec-file-nul",
        ])
        .stdin(list)
        .run()?;
    run.index_file = Some(tmp.0.clone());
    run.run(paths, opts)
}

/// HEAD → index diff (empty tree when HEAD is unborn).
pub fn diff_staged(repo: &Repo, paths: &[String], opts: &DiffOptions) -> Result<Vec<FileDiff>> {
    let base = match repo.rev_parse("HEAD")? {
        Some(o) => o.0,
        None => empty_tree(repo)?,
    };
    DiffRun {
        repo,
        revs: vec!["--cached".into(), base],
        index_file: None,
        new_side: NewSide::Objects,
    }
    .run(paths, opts)
}

/// A commit against its first parent (root commits against the empty tree).
pub fn diff_commit(
    repo: &Repo,
    rev: &str,
    paths: &[String],
    opts: &DiffOptions,
) -> Result<Vec<FileDiff>> {
    let commit = repo
        .rev_parse(rev)?
        .ok_or_else(|| Error::Other(format!("unknown commit {rev}")))?;
    let parent = match repo.rev_parse(&format!("{}^1", commit.0))? {
        Some(p) => p.0,
        None => empty_tree(repo)?,
    };
    DiffRun {
        repo,
        revs: vec![parent, commit.0],
        index_file: None,
        new_side: NewSide::Objects,
    }
    .run(paths, opts)
}

/// Resolves a revision for [`diff_range`]: a commit (peeled from tags), or
/// a tree such as the empty tree. Returns the object id to diff against.
fn resolve_tree_ish(repo: &Repo, rev: &str) -> Result<String> {
    if let Some(c) = repo.rev_parse(rev)? {
        return Ok(c.0);
    }
    // Not a commit: accept anything that peels to a tree. Git knows the
    // empty tree even when it is not stored in the object database.
    let out = repo
        .read()
        .args(["rev-parse", "--verify", "--quiet"])
        .arg(format!("{rev}^{{tree}}"))
        .output()?;
    if out.success() {
        return Ok(out.stdout_str().trim().to_string());
    }
    Err(Error::Other(format!("unknown revision {rev}")))
}

/// Id of the empty tree in this repository's hash format. Pass it as
/// `from` to [`diff_range`] to diff a commit against the root of history.
pub fn empty_tree_id(repo: &Repo) -> Result<Oid> {
    Ok(Oid(empty_tree(repo)?))
}

/// Diff between two revisions (`git diff from to`). Either side may also be
/// a tree, e.g. [`empty_tree_id`] as `from` to show a commit's whole content
/// as added.
pub fn diff_range(
    repo: &Repo,
    from: &str,
    to: &str,
    paths: &[String],
    opts: &DiffOptions,
) -> Result<Vec<FileDiff>> {
    let f = resolve_tree_ish(repo, from)?;
    let t = resolve_tree_ish(repo, to)?;
    DiffRun {
        repo,
        revs: vec![f, t],
        index_file: None,
        new_side: NewSide::Objects,
    }
    .run(paths, opts)
}

/// Changes recorded in `stash@{index}` (tracked changes, then untracked files if stashed with `-u`).
pub fn diff_stash(repo: &Repo, index: usize, opts: &DiffOptions) -> Result<Vec<FileDiff>> {
    diff_stash_paths(repo, index, &[], opts)
}

/// Like [`diff_stash`], limited to `paths` (files or directories; empty
/// means everything). Applies to both the tracked and the untracked part.
pub fn diff_stash_paths(
    repo: &Repo,
    index: usize,
    paths: &[String],
    opts: &DiffOptions,
) -> Result<Vec<FileDiff>> {
    let rev = format!("refs/stash@{{{index}}}");
    let stash = repo
        .rev_parse(&rev)?
        .ok_or_else(|| Error::Other(format!("no stash entry {index}")))?;
    let base = repo
        .rev_parse(&format!("{}^1", stash.0))?
        .ok_or_else(|| Error::Other(format!("stash entry {index} has no base")))?;
    let mut out = DiffRun {
        repo,
        revs: vec![base.0, stash.0.clone()],
        index_file: None,
        new_side: NewSide::Objects,
    }
    .run(paths, opts)?;
    if let Some(untracked) = repo.rev_parse(&format!("{}^3", stash.0))? {
        let empty = empty_tree(repo)?;
        out.extend(
            DiffRun {
                repo,
                revs: vec![empty, untracked.0],
                index_file: None,
                new_side: NewSide::Objects,
            }
            .run(paths, opts)?,
        );
    }
    Ok(out)
}

/// Size in bytes of one version of a file, without reading its content;
/// None when it doesn't exist there (or is not a blob / regular file).
/// Objects are sized with one `cat-file --batch-check`; the worktree with
/// file metadata (following symlinks, like [`read_blob`]).
pub fn blob_size(repo: &Repo, spec: &BlobSpec) -> Result<Option<u64>> {
    let object = match spec {
        BlobSpec::Worktree(p) => {
            return match std::fs::metadata(repo.workdir.join(p)) {
                Ok(m) if m.is_dir() => Ok(None),
                Ok(m) => Ok(Some(m.len())),
                Err(e) if matches!(e.kind(), std::io::ErrorKind::NotFound) => Ok(None),
                Err(e) => Err(e.into()),
            };
        }
        BlobSpec::Head(p) => format!("HEAD:{p}"),
        BlobSpec::Index(p) => format!(":0:{p}"),
        BlobSpec::Commit(o, p) => format!("{o}:{p}"),
    };
    if object.contains('\n') {
        return Ok(None);
    }
    let out = repo
        .read()
        .args(["cat-file", "--batch-check=%(objecttype) %(objectsize)"])
        .stdin(format!("{object}\n"))
        .run()?;
    // "<type> <size>", or "<name> missing" / "<name> ambiguous".
    let line = out.lines().next().unwrap_or("");
    match line.split_once(' ') {
        Some(("blob", size)) => size
            .trim()
            .parse()
            .map(Some)
            .map_err(|_| Error::Parse(format!("cat-file size: {line}"))),
        _ => Ok(None),
    }
}

/// Reads one version of a file's bytes; None when it doesn't exist there.
pub fn read_blob(repo: &Repo, spec: &BlobSpec) -> Result<Option<Vec<u8>>> {
    let object = match spec {
        BlobSpec::Worktree(p) => {
            let full = repo.workdir.join(p);
            return match std::fs::read(&full) {
                Ok(b) => Ok(Some(b)),
                Err(e) if matches!(e.kind(), std::io::ErrorKind::NotFound) || full.is_dir() => {
                    Ok(None)
                }
                Err(e) => Err(e.into()),
            };
        }
        BlobSpec::Head(p) => format!("HEAD:{p}"),
        BlobSpec::Index(p) => format!(":0:{p}"),
        BlobSpec::Commit(o, p) => format!("{o}:{p}"),
    };
    let check = repo.read().args(["cat-file", "-t", &object]).output()?;
    if !check.success() || check.stdout_str().trim() != "blob" {
        return Ok(None);
    }
    Ok(Some(
        repo.read()
            .args(["cat-file", "blob", &object])
            .run_bytes()?,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TestRepo;

    fn opts() -> DiffOptions {
        DiffOptions::default()
    }

    fn texts(h: &Hunk) -> Vec<(LineKind, &str)> {
        h.lines.iter().map(|l| (l.kind, l.text.as_str())).collect()
    }

    #[test]
    fn parse_basic_with_line_numbers() {
        let p = b"diff --git a/f.txt b/f.txt\nindex 111..222 100644\n--- a/f.txt\n+++ b/f.txt\n@@ -1,3 +1,3 @@ fn main\n a\n-b\n+B\n c\n";
        let f = &parse_unified(p).unwrap()[0];
        assert_eq!(f.change, ChangeKind::Modified);
        assert_eq!(f.old_mode, Some(0o100644));
        assert_eq!(f.old_oid.as_deref(), Some("111"));
        let h = &f.hunks[0];
        assert_eq!(h.section_header, "fn main");
        assert_eq!(
            (h.old_start, h.old_lines, h.new_start, h.new_lines),
            (1, 3, 1, 3)
        );
        assert_eq!(h.lines[1].old_no, Some(2));
        assert_eq!(h.lines[1].new_no, None);
        assert_eq!(h.lines[2].new_no, Some(2));
        assert_eq!(h.lines[3].old_no, Some(3));
        assert_eq!(h.lines[3].new_no, Some(3));
        assert_eq!(f.stats(), (1, 1));
    }

    #[test]
    fn parse_quoted_paths_and_tabs() {
        let p = b"diff --git \"a/t\\303\\251st \\\"q\\\".txt\" \"b/t\\303\\251st \\\"q\\\".txt\"\nnew file mode 100644\nindex 0000000..e69de29\n";
        let f = &parse_unified(p).unwrap()[0];
        assert_eq!(f.new_path, "t\u{e9}st \"q\".txt");
        assert_eq!(f.change, ChangeKind::Added);
        assert!(f.hunks.is_empty());

        let p = b"diff --git a/with space.txt b/with space.txt\n--- a/with space.txt\t\n+++ b/with space.txt\t\n@@ -1 +1 @@\n-x\n+y\n";
        let f = &parse_unified(p).unwrap()[0];
        assert_eq!(f.old_path, "with space.txt");
        assert_eq!(f.new_path, "with space.txt");
        assert_eq!(f.hunks[0].lines.len(), 2);

        // Mode-only change with spaces and no ---/+++.
        let p = b"diff --git a/a b c b/a b c\nold mode 100644\nnew mode 100755\n";
        let f = &parse_unified(p).unwrap()[0];
        assert_eq!(f.new_path, "a b c");
        assert_eq!((f.old_mode, f.new_mode), (Some(0o100644), Some(0o100755)));
        assert_eq!(f.change, ChangeKind::Modified);
    }

    #[test]
    fn parse_no_newline_and_non_utf8() {
        let mut p = b"--- a/x\n+++ b/x\n@@ -1 +1 @@\n-old\n\\ No newline at end of file\n+n\xffw\n\\ No newline at end of file\n".to_vec();
        p.extend_from_slice(b"diff --git a/y b/y\ndeleted file mode 100644\nindex abc..000\n--- a/y\n+++ /dev/null\n@@ -1 +0,0 @@\n-gone\n");
        let fs = parse_unified(&p).unwrap();
        assert_eq!(fs.len(), 2);
        let l = &fs[0].hunks[0].lines;
        assert!(l[0].no_newline_at_eof && l[1].no_newline_at_eof);
        assert_eq!(l[1].raw.as_deref(), Some(&b"n\xffw"[..]));
        assert_eq!(l[1].bytes(), b"n\xffw");
        assert_eq!(fs[1].change, ChangeKind::Deleted);
        assert_eq!(fs[1].new_path, "y");
        assert_eq!(fs[1].new_oid, None);
    }

    #[test]
    fn parse_combined_is_skipped() {
        let p = b"diff --cc f\nindex 1,2..3\n--- a/f\n+++ b/f\n@@@ -1,1 -1,1 +1,5 @@@\n++<<<<<<< HEAD\n +a\n" as &[u8];
        assert!(parse_unified(p).unwrap().is_empty());
    }

    #[test]
    fn intra_and_side_by_side() {
        let p = b"--- a/x\n+++ b/x\n@@ -1,4 +1,4 @@\n ctx\n-let a = 1;\n-gone\n+let b = 1;\n ctx2\n+tail\n";
        let f = &parse_unified(p).unwrap()[0];
        let h = &f.hunks[0];
        assert_eq!(h.lines[1].intra, vec![4..5]);
        assert_eq!(h.lines[3].intra, vec![4..5]);
        assert!(h.lines[2].intra.is_empty());
        let rows = side_by_side(h);
        assert_eq!(rows.len(), 5);
        assert_eq!(rows[1].left.as_ref().unwrap().text, "let a = 1;");
        assert_eq!(rows[1].right.as_ref().unwrap().text, "let b = 1;");
        assert_eq!(rows[2].left.as_ref().unwrap().text, "gone");
        assert!(rows[2].right.is_none());
        assert!(rows[4].left.is_none());
        let (o, n) = word_changes(&"x".repeat(5), "y");
        assert_eq!(
            (o, n),
            (
                vec![Range { start: 0, end: 5 }],
                vec![Range { start: 0, end: 1 }]
            )
        );
        let long = "a ".repeat(800);
        let p = format!("--- a/x\n+++ b/x\n@@ -1 +1 @@\n-{long}\n+{long}b\n");
        let f = &parse_unified(p.as_bytes()).unwrap()[0];
        assert!(f.hunks[0].lines[1].intra.is_empty());
    }

    #[test]
    fn unstaged_includes_untracked_and_leaves_index_alone() {
        let t = TestRepo::new();
        t.commit("init", &[("a.txt", "one\ntwo\nthree\n")]);
        t.write("a.txt", "one\nTWO\nthree\n");
        t.write("dir/new file ü.txt", "x\ny\n");
        t.write("empty", "");
        let d = diff_unstaged(&t.repo, &[], &opts()).unwrap();
        let names: Vec<&str> = d.iter().map(|f| f.new_path.as_str()).collect();
        assert_eq!(names, vec!["a.txt", "dir/new file ü.txt", "empty"]);
        assert_eq!(texts(&d[0].hunks[0])[1], (LineKind::Removed, "two"));
        assert_eq!(d[1].change, ChangeKind::Added);
        assert_eq!(
            texts(&d[1].hunks[0]),
            vec![(LineKind::Added, "x"), (LineKind::Added, "y")]
        );
        assert_eq!(d[2].change, ChangeKind::Added);
        assert!(d[2].hunks.is_empty());
        // Real index untouched.
        assert_eq!(t.git(&["ls-files"]).trim(), "a.txt");
        // Path filter.
        let d = diff_unstaged(&t.repo, &["dir".into()], &opts()).unwrap();
        assert_eq!(d.len(), 1);
    }

    #[test]
    fn worktree_head_combines_staged_unstaged_and_untracked() {
        let t = TestRepo::new();
        t.commit("init", &[("a.txt", "one\ntwo\n"), ("b.txt", "keep\n")]);
        // Staged, then changed again in the worktree.
        t.write("a.txt", "ONE\ntwo\n");
        t.git(&["add", "a.txt"]);
        t.write("a.txt", "ONE\nTWO\n");
        t.write("new.txt", "fresh\n");
        let d = diff_worktree_head(&t.repo, &[], &opts()).unwrap();
        let names: Vec<&str> = d.iter().map(|f| f.new_path.as_str()).collect();
        assert_eq!(names, vec!["a.txt", "new.txt"]);
        let a = texts(&d[0].hunks[0]);
        assert!(a.contains(&(LineKind::Removed, "one")));
        assert!(a.contains(&(LineKind::Added, "TWO")));
        assert_eq!(d[1].change, ChangeKind::Added);
        // Real index untouched: new.txt still untracked.
        assert_eq!(t.git(&["ls-files"]).trim(), "a.txt\nb.txt");
    }

    #[test]
    fn worktree_head_on_unborn() {
        let t = TestRepo::new();
        t.write("a.txt", "hello\n");
        let d = diff_worktree_head(&t.repo, &[], &opts()).unwrap();
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].change, ChangeKind::Added);
    }

    #[test]
    fn staged_on_unborn_and_renames() {
        let t = TestRepo::new();
        t.write("a.txt", "hello\n");
        t.git(&["add", "a.txt"]);
        let d = diff_staged(&t.repo, &[], &opts()).unwrap();
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].change, ChangeKind::Added);
        t.git(&["commit", "-q", "-m", "c"]);
        t.git(&["mv", "a.txt", "b c.txt"]);
        let d = diff_staged(&t.repo, &[], &opts()).unwrap();
        assert_eq!(d[0].change, ChangeKind::Renamed { similarity: 100 });
        assert_eq!(
            (d[0].old_path.as_str(), d[0].new_path.as_str()),
            ("a.txt", "b c.txt")
        );
        assert!(d[0].hunks.is_empty());
        let d = diff_staged(
            &t.repo,
            &[],
            &DiffOptions {
                detect_renames: false,
                ..opts()
            },
        )
        .unwrap();
        assert_eq!(d.len(), 2);
    }

    #[test]
    fn rename_with_change_binary_mode_and_image() {
        let t = TestRepo::new();
        let body: String = (0..20).map(|i| format!("line {i}\n")).collect();
        t.commit("init", &[("old.txt", &body), ("run.sh", "echo\n")]);
        t.git(&["mv", "old.txt", "new.txt"]);
        t.write("new.txt", &body.replace("line 5", "LINE 5"));
        std::fs::write(t.path().join("pic.png"), b"\x89PNG\r\n\x1a\n\0\0\0binary").unwrap();
        t.git(&["add", "-A"]);
        // Same on every OS (Windows has no executable bit).
        t.git(&["update-index", "--chmod=+x", "run.sh"]);
        let d = diff_staged(&t.repo, &[], &opts()).unwrap();
        let f = d.iter().find(|f| f.new_path == "new.txt").unwrap();
        assert!(
            matches!(f.change, ChangeKind::Renamed { similarity } if similarity > 50 && similarity < 100)
        );
        assert_eq!(f.old_path, "old.txt");
        assert_eq!(f.stats(), (1, 1));
        let png = d.iter().find(|f| f.new_path == "pic.png").unwrap();
        assert!(png.binary && png.is_image);
        assert!(png.hunks.is_empty());
        let sh = d.iter().find(|f| f.new_path == "run.sh").unwrap();
        assert_eq!((sh.old_mode, sh.new_mode), (Some(0o100644), Some(0o100755)));
        assert!(sh.hunks.is_empty());
    }

    #[test]
    fn commit_range_and_whole_file_context() {
        let t = TestRepo::new();
        let body: String = (0..30).map(|i| format!("l{i}\n")).collect();
        let c1 = t.commit("one", &[("f", &body)]);
        let c2 = t.commit("two", &[("f", &body.replace("l15\n", "X\n"))]);
        let d = diff_commit(&t.repo, &c1, &[], &opts()).unwrap();
        assert_eq!(d[0].change, ChangeKind::Added);
        let d = diff_commit(&t.repo, &c2, &[], &opts()).unwrap();
        assert_eq!(d[0].hunks[0].lines.len(), 8);
        let d = diff_commit(
            &t.repo,
            &c2,
            &[],
            &DiffOptions {
                context: u32::MAX,
                ..opts()
            },
        )
        .unwrap();
        assert_eq!(d[0].hunks.len(), 1);
        assert_eq!(d[0].hunks[0].lines.len(), 31);
        let d = diff_range(&t.repo, &c1, &c2, &["f".into()], &opts()).unwrap();
        assert_eq!(d[0].stats(), (1, 1));
        let d = diff_range(&t.repo, &c1, &c2, &["nope".into()], &opts()).unwrap();
        assert!(d.is_empty());
    }

    #[test]
    fn whitespace_option() {
        let t = TestRepo::new();
        t.commit("one", &[("f", "a b\n")]);
        t.write("f", "a   b\n");
        assert_eq!(
            diff_unstaged(&t.repo, &[], &opts()).unwrap()[0].hunks.len(),
            1
        );
        let d = diff_unstaged(
            &t.repo,
            &[],
            &DiffOptions {
                ignore_whitespace: true,
                ..opts()
            },
        )
        .unwrap();
        assert!(d.iter().all(|f| f.hunks.is_empty()));
    }

    #[test]
    fn stash_with_untracked() {
        let t = TestRepo::new();
        t.commit("one", &[("f", "1\n")]);
        t.write("f", "2\n");
        t.write("u.txt", "u\n");
        t.git(&["stash", "push", "-q", "-u"]);
        let d = diff_stash(&t.repo, 0, &opts()).unwrap();
        let names: Vec<&str> = d.iter().map(|f| f.new_path.as_str()).collect();
        assert_eq!(names, vec!["f", "u.txt"]);
        assert_eq!(d[1].change, ChangeKind::Added);
        assert!(diff_stash(&t.repo, 3, &opts()).is_err());
    }

    #[test]
    fn too_large_guard() {
        let t = TestRepo::new();
        t.commit("one", &[("big", "x\n"), ("small", "s\n")]);
        t.write("big", &"y\n".repeat(1000));
        t.write("small", "t\n");
        t.write("newbig", &"z\n".repeat(1000));
        let o = DiffOptions {
            max_bytes: Some(100),
            ..opts()
        };
        let d = diff_unstaged(&t.repo, &[], &o).unwrap();
        let names: Vec<&str> = d.iter().map(|f| f.new_path.as_str()).collect();
        assert_eq!(names, vec!["big", "newbig", "small"]);
        assert!(d[0].too_large && d[0].hunks.is_empty());
        assert!(d[1].too_large && d[1].change == ChangeKind::Added);
        assert!(!d[2].too_large && d[2].hunks.len() == 1);
        t.git(&["add", "-A"]);
        let d = diff_staged(&t.repo, &[], &o).unwrap();
        assert!(d[0].too_large && !d[2].too_large, "{d:#?}");
    }

    #[test]
    fn submodule_change() {
        let t = TestRepo::new();
        t.commit("one", &[("f", "1\n")]);
        let sub = t.dir.path().join("subsrc");
        std::fs::create_dir_all(&sub).unwrap();
        let sg = |args: &[&str]| {
            crate::testutil::test_env(Git::new(&sub))
                .args(args)
                .run()
                .unwrap()
        };
        sg(&["init", "-q", "-b", "main"]);
        std::fs::write(sub.join("s"), "s\n").unwrap();
        sg(&["add", "s"]);
        sg(&["commit", "-q", "-m", "s"]);
        t.git(&[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            "-q",
            sub.to_str().unwrap(),
            "sm",
        ]);
        let d = diff_staged(&t.repo, &[], &opts()).unwrap();
        let sm = d.iter().find(|f| f.new_path == "sm").unwrap();
        assert!(sm.is_submodule);
        assert_eq!(sm.change, ChangeKind::Added);
    }

    #[test]
    fn read_blob_specs() {
        let t = TestRepo::new();
        // `1:odd` looks like an index stage spec; Windows has no `:` in
        // file names.
        let mut files = vec![("img.png", "v1")];
        if cfg!(unix) {
            files.push(("1:odd", "o"));
        }
        let c = t.commit("one", &files);
        t.write("img.png", "v2");
        t.git(&["add", "img.png"]);
        t.write("img.png", "v3");
        assert_eq!(
            read_blob(&t.repo, &BlobSpec::Head("img.png".into()))
                .unwrap()
                .unwrap(),
            b"v1"
        );
        assert_eq!(
            read_blob(&t.repo, &BlobSpec::Index("img.png".into()))
                .unwrap()
                .unwrap(),
            b"v2"
        );
        assert_eq!(
            read_blob(&t.repo, &BlobSpec::Worktree("img.png".into()))
                .unwrap()
                .unwrap(),
            b"v3"
        );
        assert_eq!(
            read_blob(&t.repo, &BlobSpec::Commit(Oid(c), "img.png".into()))
                .unwrap()
                .unwrap(),
            b"v1"
        );
        if cfg!(unix) {
            assert_eq!(
                read_blob(&t.repo, &BlobSpec::Index("1:odd".into()))
                    .unwrap()
                    .unwrap(),
                b"o"
            );
        }
        assert_eq!(
            read_blob(&t.repo, &BlobSpec::Head("missing".into())).unwrap(),
            None
        );
        assert_eq!(
            read_blob(&t.repo, &BlobSpec::Worktree("missing".into())).unwrap(),
            None
        );
        let e = TestRepo::new();
        assert_eq!(
            read_blob(&e.repo, &BlobSpec::Head("x".into())).unwrap(),
            None
        );
    }

    /// Unix only: uses file names Windows doesn't allow (`*`, `"`, `:`, tabs).
    #[cfg(unix)]
    #[test]
    fn real_git_edge_cases_round_trip() {
        let t = TestRepo::new();
        t.commit(
            "one",
            &[("nonl", "a\nb"), ("quote\"d", "q\n"), ("tab\there", "t\n")],
        );
        t.write("nonl", "a\nc");
        t.write("quote\"d", "Q\n");
        t.write("tab\there", "T\n");
        std::fs::write(t.path().join("latin1"), b"caf\xe9\n").unwrap();
        let d = diff_unstaged(&t.repo, &[], &opts()).unwrap();
        let names: Vec<&str> = d.iter().map(|f| f.new_path.as_str()).collect();
        assert!(
            names.contains(&"quote\"d") && names.contains(&"tab\there"),
            "{names:?}"
        );
        let n = d.iter().find(|f| f.new_path == "nonl").unwrap();
        let l = &n.hunks[0].lines;
        assert_eq!(l.last().unwrap().text, "c");
        assert!(l.last().unwrap().no_newline_at_eof);
        assert!(l.iter().find(|x| x.text == "b").unwrap().no_newline_at_eof);
        let lat = d.iter().find(|f| f.new_path == "latin1").unwrap();
        assert_eq!(lat.hunks[0].lines[0].raw.as_deref(), Some(&b"caf\xe9"[..]));
    }

    #[test]
    fn blob_size_without_reading() {
        let t = TestRepo::new();
        let empty = TestRepo::new();
        assert_eq!(
            blob_size(&empty.repo, &BlobSpec::Head("x".into())).unwrap(),
            None
        );
        let c = t.commit("one", &[("a b.bin", "12345"), ("dir/f", "x")]);
        t.write("a b.bin", "1234567");
        t.git(&["add", "a b.bin"]);
        t.write("a b.bin", "123456789");
        let size = |spec: BlobSpec| blob_size(&t.repo, &spec).unwrap();
        assert_eq!(size(BlobSpec::Head("a b.bin".into())), Some(5));
        assert_eq!(size(BlobSpec::Index("a b.bin".into())), Some(7));
        assert_eq!(size(BlobSpec::Worktree("a b.bin".into())), Some(9));
        assert_eq!(
            size(BlobSpec::Commit(Oid(c.clone()), "a b.bin".into())),
            Some(5)
        );
        assert_eq!(size(BlobSpec::Head("missing".into())), None);
        assert_eq!(size(BlobSpec::Index("missing".into())), None);
        assert_eq!(size(BlobSpec::Worktree("missing".into())), None);
        // Directories are not blobs.
        assert_eq!(size(BlobSpec::Head("dir".into())), None);
        assert_eq!(size(BlobSpec::Worktree("dir".into())), None);
        assert_eq!(size(BlobSpec::Commit(Oid(c), "dir/f".into())), Some(1));
        // Agrees with read_blob.
        let blob = read_blob(&t.repo, &BlobSpec::Index("a b.bin".into()))
            .unwrap()
            .unwrap();
        assert_eq!(
            blob.len() as u64,
            size(BlobSpec::Index("a b.bin".into())).unwrap()
        );
    }

    #[test]
    fn range_from_empty_tree() {
        let t = TestRepo::new();
        let c1 = t.commit("one", &[("a", "1\n"), ("b", "2\n")]);
        let c2 = t.commit("two", &[("a", "1\n1\n")]);
        let empty = empty_tree_id(&t.repo).unwrap();
        let d = diff_range(&t.repo, empty.as_str(), &c2, &[], &opts()).unwrap();
        let names: Vec<&str> = d.iter().map(|f| f.path()).collect();
        assert_eq!(names, vec!["a", "b"]);
        assert!(d.iter().all(|f| f.change == ChangeKind::Added));
        assert_eq!(d[0].stats(), (2, 0));
        // The empty tree also works on the right (everything deleted), and
        // the well-known id works even though it is not stored.
        let d = diff_range(&t.repo, &c1, empty.as_str(), &["b".into()], &opts()).unwrap();
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].change, ChangeKind::Deleted);
        let d = diff_range(&t.repo, "HEAD^{tree}", "HEAD", &[], &opts()).unwrap();
        assert!(d.is_empty());
        assert!(diff_range(&t.repo, "nope", "HEAD", &[], &opts()).is_err());
    }

    #[test]
    fn stash_paths_filter() {
        let t = TestRepo::new();
        t.commit("one", &[("f", "1\n"), ("d/g", "1\n"), ("h", "1\n")]);
        t.write("f", "2\n");
        t.write("d/g", "2\n");
        t.write("h", "2\n");
        t.write("u.txt", "u\n");
        t.write("d/new", "n\n");
        t.git(&["stash", "push", "-q", "-u"]);
        let names = |paths: &[&str]| -> Vec<String> {
            let paths: Vec<String> = paths.iter().map(|s| s.to_string()).collect();
            diff_stash_paths(&t.repo, 0, &paths, &opts())
                .unwrap()
                .into_iter()
                .map(|f| f.new_path)
                .collect()
        };
        assert_eq!(names(&[]), vec!["d/g", "f", "h", "d/new", "u.txt"]);
        assert_eq!(names(&["d"]), vec!["d/g", "d/new"]);
        assert_eq!(names(&["u.txt", "h"]), vec!["h", "u.txt"]);
        assert!(names(&["nothing"]).is_empty());
        assert!(diff_stash_paths(&t.repo, 1, &[], &opts()).is_err());
    }

    #[test]
    fn huge_path_lists_are_chunked() {
        let t = TestRepo::new();
        let mut files = Vec::new();
        for i in 0..40 {
            files.push((format!("dir {i:02}/f.txt"), format!("{i}\n")));
        }
        let refs: Vec<(&str, &str)> = files
            .iter()
            .map(|(a, b)| (a.as_str(), b.as_str()))
            .collect();
        t.commit("one", &refs);
        for (p, _) in &files {
            t.write(p, "changed\n");
        }
        t.write("zz-untracked", "u\n");
        // Far more path bytes than fit on one command line: real paths mixed
        // with long paths that match nothing.
        let mut paths: Vec<String> = Vec::new();
        for i in 0..6000 {
            paths.push(format!("no/such/path/with/a/rather/long/name/{i:05}"));
            if i % 150 == 0 && i / 150 < 40 {
                paths.push(format!("dir {:02}/f.txt", i / 150));
            }
        }
        paths.push("zz-untracked".into());
        assert!(crate::cli::path_chunks(&paths).len() > 1);
        let d = diff_unstaged(&t.repo, &paths, &opts()).unwrap();
        let got: Vec<&str> = d.iter().map(|f| f.path()).collect();
        let mut want: Vec<String> = files.iter().map(|(p, _)| p.clone()).collect();
        want.push("zz-untracked".into());
        assert_eq!(got, want);
        // And with the size guard (raw pass + patch pass).
        let o = DiffOptions {
            max_bytes: Some(1_000),
            ..opts()
        };
        assert_eq!(diff_unstaged(&t.repo, &paths, &o).unwrap().len(), 41);
    }
}
