//! Syntax-aware diffs from difftastic (<https://difftastic.wilfred.me.uk>,
//! MIT licence).
//!
//! difftastic ships only a binary, `difft`, so this module runs it like the
//! git CLI: both versions of a file are written to a temporary directory
//! under the file's own name (difft picks the language from the name), then
//! `difft --display json` reports which lines line up and which tokens
//! changed. [`syntax_hunks`] turns that into ordinary [`Hunk`]s, with
//! `intra` holding the changed tokens and `align` holding difftastic's own
//! side-by-side alignment, so the diff view renders it like any other diff.
//!
//! The JSON output is marked unstable by difftastic (`DFT_UNSTABLE=yes`);
//! [`parse`] only reads the fields it needs and fails on anything else, and
//! callers fall back to the line diff then.

use std::ops::Range;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::Deserialize;

use crate::diff::{DiffLine, FileDiff, Hunk, LineKind};
use crate::{Error, Result};

/// Files larger than this (either side) keep the line diff.
pub const MAX_BYTES: usize = 2 * 1024 * 1024;

/// Locates `difft`: `FUJI_DIFFT` if set, then `PATH`, then the usual
/// install locations. Apps started from the macOS Finder get a short
/// `PATH` without Homebrew or Cargo, so those are searched explicitly.
pub fn find_difft() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("FUJI_DIFFT") {
        let p = PathBuf::from(p);
        return is_executable(&p).then_some(p);
    }
    let mut dirs: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).collect())
        .unwrap_or_default();
    for d in [
        "/opt/homebrew/bin",
        "/usr/local/bin",
        "/opt/local/bin",
        "/usr/bin",
    ] {
        dirs.push(PathBuf::from(d));
    }
    if let Some(home) = std::env::var_os("HOME") {
        let home = PathBuf::from(home);
        dirs.push(home.join(".cargo/bin"));
        dirs.push(home.join(".nix-profile/bin"));
        dirs.push(home.join(".local/bin"));
    }
    dirs.push(PathBuf::from("/run/current-system/sw/bin"));
    dirs.into_iter()
        .map(|d| d.join("difft"))
        .find(|p| is_executable(p))
}

fn is_executable(p: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    }
    #[cfg(not(unix))]
    {
        p.is_file()
    }
}

/// What difft reported for one file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyntaxDiff {
    /// Language difft detected ("Rust", "Text", ...).
    pub language: String,
    /// difft found no syntactic change (the files may still differ in
    /// whitespace or formatting).
    pub unchanged: bool,
    /// Side-by-side rows, in order.
    pub rows: Vec<AlignedRow>,
}

/// One side-by-side row: 0-based line numbers and changed byte ranges.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AlignedRow {
    pub old: Option<u32>,
    pub new: Option<u32>,
    pub old_changes: Vec<Range<usize>>,
    pub new_changes: Vec<Range<usize>>,
}

impl AlignedRow {
    /// difft marked something on this row, or it exists on one side only.
    fn is_novel(&self) -> bool {
        self.old.is_none()
            || self.new.is_none()
            || !self.old_changes.is_empty()
            || !self.new_changes.is_empty()
    }
}

#[derive(Deserialize)]
struct JsonFile {
    #[serde(default)]
    language: String,
    status: String,
    #[serde(default)]
    aligned_lines: Vec<(Option<u32>, Option<u32>)>,
    #[serde(default)]
    chunks: Vec<Vec<JsonEntry>>,
}

#[derive(Deserialize)]
struct JsonEntry {
    lhs: Option<JsonSide>,
    rhs: Option<JsonSide>,
}

#[derive(Deserialize)]
struct JsonSide {
    line_number: u32,
    #[serde(default)]
    changes: Vec<JsonChange>,
}

#[derive(Deserialize)]
struct JsonChange {
    start: usize,
    end: usize,
}

/// Parses `difft --display json` output for one file pair.
pub fn parse(json: &str) -> Result<SyntaxDiff> {
    let f: JsonFile = serde_json::from_str(json.trim())
        .map_err(|e| Error::Parse(format!("difftastic output: {e}")))?;
    let unchanged = match f.status.as_str() {
        "changed" => false,
        "unchanged" => true,
        other => {
            return Err(Error::Parse(format!(
                "difftastic reported \"{other}\" for a file with two versions"
            )));
        }
    };
    let mut old_changes: std::collections::HashMap<u32, Vec<Range<usize>>> = Default::default();
    let mut new_changes: std::collections::HashMap<u32, Vec<Range<usize>>> = Default::default();
    for entry in f.chunks.iter().flatten() {
        for (side, map) in [
            (&entry.lhs, &mut old_changes),
            (&entry.rhs, &mut new_changes),
        ] {
            if let Some(s) = side {
                map.entry(s.line_number).or_default().extend(
                    s.changes
                        .iter()
                        .filter(|c| c.end > c.start)
                        .map(|c| c.start..c.end),
                );
            }
        }
    }
    let rows = f
        .aligned_lines
        .into_iter()
        .map(|(old, new)| AlignedRow {
            old_changes: old.and_then(|o| old_changes.remove(&o)).unwrap_or_default(),
            new_changes: new.and_then(|n| new_changes.remove(&n)).unwrap_or_default(),
            old,
            new,
        })
        .collect();
    Ok(SyntaxDiff {
        language: f.language,
        unchanged,
        rows,
    })
}

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// A temporary directory removed on drop.
struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Result<Self> {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "fuji-difft-{}-{}-{nanos}",
            std::process::id(),
            TEMP_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir)?;
        Ok(Self(dir))
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The last path component, made safe as a file name.
fn file_name(path: &str) -> String {
    let name = path.rsplit('/').next().unwrap_or(path);
    let name: String = name
        .chars()
        .map(|c| {
            if c == '\\' || c == ':' || c.is_control() {
                '_'
            } else {
                c
            }
        })
        .collect();
    if name.is_empty() || name == "." || name == ".." {
        "file".into()
    } else {
        name
    }
}

/// Runs `difft` on two versions of `path`.
pub fn run(difft: &Path, path: &str, old: &[u8], new: &[u8]) -> Result<SyntaxDiff> {
    let tmp = TempDir::new()?;
    let name = file_name(path);
    let (a, b) = (tmp.0.join("old"), tmp.0.join("new"));
    std::fs::create_dir_all(&a)?;
    std::fs::create_dir_all(&b)?;
    let (a, b) = (a.join(&name), b.join(&name));
    std::fs::write(&a, old)?;
    std::fs::write(&b, new)?;
    let mut cmd = Command::new(difft);
    // The user's own display settings would change the output; their
    // language overrides (DFT_OVERRIDE*) are kept.
    for (k, _) in std::env::vars_os() {
        if let Some(k) = k.to_str()
            && k.starts_with("DFT_")
            && !k.starts_with("DFT_OVERRIDE")
        {
            cmd.env_remove(k);
        }
    }
    let out = cmd
        .env("DFT_UNSTABLE", "yes")
        .args(["--display", "json", "--color", "never"])
        .arg(&a)
        .arg(&b)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| Error::Other(format!("could not run difft: {e}")))?;
    if !out.status.success() {
        return Err(Error::Other(format!(
            "difft failed (exit {:?}): {}",
            out.status.code(),
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }
    let text = String::from_utf8_lossy(&out.stdout);
    // Anything before the JSON object (a warning) is skipped.
    let start = text
        .find('{')
        .ok_or_else(|| Error::Parse("difftastic printed no JSON".into()))?;
    parse(&text[start..])
}

/// Splits file contents into lines without their `\n` (a `\r` is kept, as
/// in [`DiffLine::text`]). Returns the lines and whether the last one
/// lacks a newline.
fn split_lines(bytes: &[u8]) -> (Vec<&[u8]>, bool) {
    if bytes.is_empty() {
        return (Vec::new(), false);
    }
    let mut lines: Vec<&[u8]> = bytes.split(|&b| b == b'\n').collect();
    let no_eol = !bytes.ends_with(b"\n");
    if !no_eol {
        lines.pop();
    }
    (lines, no_eol)
}

/// Changed ranges for display: clamped to the line, on char boundaries,
/// sorted, and runs separated only by spaces merged into one.
fn clean_ranges(text: &str, ranges: &[Range<usize>]) -> Vec<Range<usize>> {
    let mut rs: Vec<Range<usize>> = ranges
        .iter()
        .filter_map(|r| {
            let (s, e) = (r.start.min(text.len()), r.end.min(text.len()));
            (s < e && text.is_char_boundary(s) && text.is_char_boundary(e)).then_some(s..e)
        })
        .collect();
    rs.sort_by_key(|r| (r.start, r.end));
    let mut out: Vec<Range<usize>> = Vec::new();
    for r in rs {
        if let Some(last) = out.last_mut()
            && r.start >= last.start
            && text[last.end.min(r.start)..r.start]
                .chars()
                .all(|c| c == ' ' || c == '\t')
        {
            last.end = last.end.max(r.end);
            continue;
        }
        out.push(r);
    }
    out
}

fn diff_line(kind: LineKind, no: u32, bytes: &[u8], intra: &[Range<usize>], eof: bool) -> DiffLine {
    let (text, raw) = match std::str::from_utf8(bytes) {
        Ok(t) => (t.to_string(), None),
        Err(_) => (
            String::from_utf8_lossy(bytes).into_owned(),
            Some(bytes.to_vec()),
        ),
    };
    // Offsets are into the original bytes; lossy text has other offsets.
    let intra = if raw.is_some() {
        Vec::new()
    } else {
        clean_ranges(&text, intra)
    };
    DiffLine {
        kind,
        old_no: (kind != LineKind::Added).then_some(no),
        new_no: (kind != LineKind::Removed).then_some(no),
        text,
        raw,
        no_newline_at_eof: eof,
        intra,
    }
}

/// Builds hunks from difftastic's alignment, with `context` unchanged rows
/// around each change (`u32::MAX`: the whole file).
///
/// A row is a change when difft marked tokens on it or it exists on one
/// side only. Rows whose text differs only in layout (difft marked nothing)
/// are shown as a removed/added pair without token highlights, so both
/// sides still show their real text.
pub fn syntax_hunks(diff: &SyntaxDiff, old: &[u8], new: &[u8], context: u32) -> Vec<Hunk> {
    let (old_lines, old_no_eol) = split_lines(old);
    let (new_lines, new_no_eol) = split_lines(new);
    // difft lists a trailing empty line after the final newline: drop rows
    // past the end of either file.
    let rows: Vec<&AlignedRow> = diff
        .rows
        .iter()
        .filter(|r| r.old.is_none_or(|o| (o as usize) < old_lines.len()))
        .filter(|r| r.new.is_none_or(|n| (n as usize) < new_lines.len()))
        .filter(|r| r.old.is_some() || r.new.is_some())
        .collect();
    fn text_of<'a>(lines: &[&'a [u8]], n: Option<u32>) -> Option<&'a [u8]> {
        n.map(|n| lines[n as usize])
    }
    let changed: Vec<bool> = rows
        .iter()
        .map(|r| r.is_novel() || text_of(&old_lines, r.old) != text_of(&new_lines, r.new))
        .collect();
    if !changed.iter().any(|&c| c) {
        return Vec::new();
    }
    // Rows to show: within `context` of a change.
    let ctx = context.min(rows.len() as u32) as usize;
    let mut show = vec![false; rows.len()];
    for (i, _) in changed.iter().enumerate().filter(|(_, c)| **c) {
        let lo = i.saturating_sub(ctx);
        let hi = (i + ctx).min(rows.len() - 1);
        show[lo..=hi].iter_mut().for_each(|s| *s = true);
    }
    let mut hunks = Vec::new();
    let mut i = 0;
    while i < rows.len() {
        if !show[i] {
            i += 1;
            continue;
        }
        let mut lines: Vec<DiffLine> = Vec::new();
        let mut align: Vec<(Option<usize>, Option<usize>)> = Vec::new();
        while i < rows.len() && show[i] {
            if !changed[i] {
                let r = rows[i];
                let (o, n) = (r.old.unwrap(), r.new.unwrap());
                let mut l = diff_line(
                    LineKind::Context,
                    n + 1,
                    new_lines[n as usize],
                    &[],
                    new_no_eol && n as usize + 1 == new_lines.len(),
                );
                l.old_no = Some(o + 1);
                align.push((Some(lines.len()), Some(lines.len())));
                lines.push(l);
                i += 1;
                continue;
            }
            // A run of changed rows: removed lines, then added lines, each
            // row keeping its own pair for the side-by-side view.
            let run_start = i;
            while i < rows.len() && show[i] && changed[i] {
                i += 1;
            }
            let run = &rows[run_start..i];
            let mut old_ix = Vec::with_capacity(run.len());
            for r in run {
                old_ix.push(r.old.map(|o| {
                    lines.push(diff_line(
                        LineKind::Removed,
                        o + 1,
                        old_lines[o as usize],
                        &r.old_changes,
                        old_no_eol && o as usize + 1 == old_lines.len(),
                    ));
                    lines.len() - 1
                }));
            }
            for (r, o) in run.iter().zip(old_ix) {
                let n = r.new.map(|n| {
                    lines.push(diff_line(
                        LineKind::Added,
                        n + 1,
                        new_lines[n as usize],
                        &r.new_changes,
                        new_no_eol && n as usize + 1 == new_lines.len(),
                    ));
                    lines.len() - 1
                });
                align.push((o, n));
            }
        }
        let old_nos: Vec<u32> = lines
            .iter()
            .filter_map(|l| l.old_no.filter(|_| l.kind != LineKind::Added))
            .collect();
        let new_nos: Vec<u32> = lines
            .iter()
            .filter_map(|l| l.new_no.filter(|_| l.kind != LineKind::Removed))
            .collect();
        let start = |nos: &[u32], lines: &[DiffLine], pick: fn(&DiffLine) -> Option<u32>| {
            nos.first().copied().unwrap_or_else(|| {
                // No line on this side: the line before the hunk.
                lines
                    .iter()
                    .filter_map(pick)
                    .next()
                    .map_or(0, |n| n.saturating_sub(1))
            })
        };
        hunks.push(Hunk {
            old_start: start(&old_nos, &lines, |l| l.old_no),
            old_lines: old_nos.len() as u32,
            new_start: start(&new_nos, &lines, |l| l.new_no),
            new_lines: new_nos.len() as u32,
            section_header: String::new(),
            lines,
            align: Some(align),
        });
    }
    hunks
}

/// Replaces the hunks of `file` with a syntax-aware diff of `old` and
/// `new`. Returns the language difft used.
///
/// When difft finds only layout changes, the line diff's hunks stay (so
/// the change is still visible) without word highlights.
pub fn apply(
    difft: &Path,
    file: &mut FileDiff,
    old: &[u8],
    new: &[u8],
    context: u32,
) -> Result<String> {
    let diff = run(difft, &file.new_path, old, new)?;
    if diff.unchanged {
        for h in &mut file.hunks {
            for l in &mut h.lines {
                l.intra.clear();
            }
            h.section_header = "No syntax changes (layout only)".into();
        }
    } else {
        file.hunks = syntax_hunks(&diff, old, new, context);
    }
    Ok(diff.language)
}

#[cfg(test)]
#[allow(clippy::single_range_in_vec_init)]
mod tests {
    use super::*;

    // Recorded from difft 0.72.0 for:
    //   old: fn f() {\n    let x = 1;\n    g(x);\n}\n
    //   new: fn f() {\n    let x = 2;\n    h();\n    g(x);\n}\n
    const JSON: &str = r#"{"aligned_lines":[[0,0],[1,1],[null,2],[2,3],[3,4],[4,5]],
      "chunks":[[{"lhs":{"line_number":1,"changes":[{"start":12,"end":13,"content":"1","highlight":"normal"}]},
                  "rhs":{"line_number":1,"changes":[{"start":12,"end":13,"content":"2","highlight":"normal"}]}},
                 {"rhs":{"line_number":2,"changes":[{"start":4,"end":5,"content":"h","highlight":"normal"},
                                                   {"start":5,"end":6,"content":"(","highlight":"delimiter"},
                                                   {"start":6,"end":7,"content":")","highlight":"delimiter"},
                                                   {"start":7,"end":8,"content":";","highlight":"normal"}]}}]],
      "language":"Rust","path":"a.rs","status":"changed"}"#;
    const OLD: &str = "fn f() {\n    let x = 1;\n    g(x);\n}\n";
    const NEW: &str = "fn f() {\n    let x = 2;\n    h();\n    g(x);\n}\n";

    #[test]
    fn parses_alignment_and_changes() {
        let d = parse(JSON).unwrap();
        assert_eq!(d.language, "Rust");
        assert!(!d.unchanged);
        assert_eq!(d.rows.len(), 6);
        assert_eq!(d.rows[1].old_changes, vec![12..13]);
        assert_eq!(d.rows[2].old, None);
        assert_eq!(d.rows[2].new_changes, vec![4..5, 5..6, 6..7, 7..8]);
        assert!(d.rows[3].old_changes.is_empty());
    }

    #[test]
    fn unchanged_and_bad_output() {
        let d = parse(r#"{"language":"Python","path":"w.py","status":"unchanged"}"#).unwrap();
        assert!(d.unchanged && d.rows.is_empty());
        assert!(parse(r#"{"language":"Rust","status":"created"}"#).is_err());
        assert!(parse("not json").is_err());
    }

    #[test]
    fn builds_hunks_with_alignment_and_token_ranges() {
        let d = parse(JSON).unwrap();
        let hunks = syntax_hunks(&d, OLD.as_bytes(), NEW.as_bytes(), 1);
        assert_eq!(hunks.len(), 1);
        let h = &hunks[0];
        let kinds: Vec<(LineKind, &str)> =
            h.lines.iter().map(|l| (l.kind, l.text.as_str())).collect();
        assert_eq!(
            kinds,
            vec![
                (LineKind::Context, "fn f() {"),
                (LineKind::Removed, "    let x = 1;"),
                (LineKind::Added, "    let x = 2;"),
                (LineKind::Added, "    h();"),
                (LineKind::Context, "    g(x);"),
            ]
        );
        // Removed line 2 sits beside added line 2; "h();" has no partner.
        assert_eq!(
            h.align.as_deref().unwrap(),
            &[
                (Some(0), Some(0)),
                (Some(1), Some(2)),
                (None, Some(3)),
                (Some(4), Some(4))
            ]
        );
        assert_eq!(h.lines[1].intra, vec![12..13]);
        // Adjacent tokens merge into one highlight.
        assert_eq!(h.lines[3].intra, vec![4..8]);
        assert_eq!(
            (h.old_start, h.old_lines, h.new_start, h.new_lines),
            (1, 3, 1, 4)
        );
        assert_eq!((h.lines[4].old_no, h.lines[4].new_no), (Some(3), Some(4)));
    }

    #[test]
    fn whole_file_context_and_trailing_rows() {
        let d = parse(JSON).unwrap();
        let hunks = syntax_hunks(&d, OLD.as_bytes(), NEW.as_bytes(), u32::MAX);
        assert_eq!(hunks.len(), 1);
        // Row [4,5] (past the last line) is dropped.
        assert_eq!(hunks[0].lines.len(), 6);
    }

    #[test]
    fn layout_only_rows_show_both_texts() {
        let d = SyntaxDiff {
            language: "Rust".into(),
            unchanged: false,
            rows: vec![
                AlignedRow {
                    old: Some(0),
                    new: Some(0),
                    ..Default::default()
                },
                AlignedRow {
                    old: Some(1),
                    new: Some(1),
                    old_changes: vec![0..1],
                    new_changes: vec![0..1],
                },
            ],
        };
        let hunks = syntax_hunks(&d, b"a  =  1\nx\n", b"a = 1\ny\n", 3);
        let kinds: Vec<LineKind> = hunks[0].lines.iter().map(|l| l.kind).collect();
        assert_eq!(
            kinds,
            vec![
                LineKind::Removed,
                LineKind::Removed,
                LineKind::Added,
                LineKind::Added
            ]
        );
        assert!(hunks[0].lines[0].intra.is_empty());
        assert_eq!(hunks[0].lines[0].text, "a  =  1");
        assert_eq!(hunks[0].lines[2].text, "a = 1");
    }

    #[test]
    fn ranges_merge_across_spaces_and_respect_char_boundaries() {
        let t = "let s = \"สวัสดี\";";
        assert_eq!(clean_ranges(t, &[4..5, 6..7]), vec![4..7]);
        assert_eq!(clean_ranges(t, &[4..5, 8..9]), vec![4..5, 8..9]);
        // 9..10 splits the first Thai character: dropped.
        assert_eq!(
            clean_ranges(t, &[9..10, 100..120]),
            Vec::<Range<usize>>::new()
        );
    }

    #[test]
    fn no_newline_at_end_of_file() {
        let d = SyntaxDiff {
            language: "Text".into(),
            unchanged: false,
            rows: vec![AlignedRow {
                old: Some(0),
                new: Some(0),
                old_changes: vec![0..1],
                new_changes: vec![0..1],
            }],
        };
        let h = &syntax_hunks(&d, b"a", b"b\n", 3)[0];
        assert!(h.lines[0].no_newline_at_eof);
        assert!(!h.lines[1].no_newline_at_eof);
    }

    #[test]
    fn runs_difft_when_installed() {
        let Some(difft) = find_difft() else {
            eprintln!("difft not installed; skipped");
            return;
        };
        let d = run(&difft, "src/a.rs", OLD.as_bytes(), NEW.as_bytes()).unwrap();
        assert_eq!(d.language, "Rust");
        let hunks = syntax_hunks(&d, OLD.as_bytes(), NEW.as_bytes(), 3);
        let added: Vec<&str> = hunks[0]
            .lines
            .iter()
            .filter(|l| l.kind == LineKind::Added)
            .map(|l| l.text.as_str())
            .collect();
        assert_eq!(added, vec!["    let x = 2;", "    h();"]);
        // Formatting only.
        let d = run(&difft, "w.py", b"x = [1,2]\n", b"x = [\n  1,\n  2,\n]\n").unwrap();
        assert!(d.unchanged);
    }

    #[test]
    fn safe_file_names() {
        assert_eq!(file_name("src/main.rs"), "main.rs");
        assert_eq!(file_name("Makefile"), "Makefile");
        assert_eq!(file_name("a/.."), "file");
    }
}
