//! CONTRACT: `CommitDetails` is the right-hand detail pane when the selection
//! is a commit or stash (`Selection::Commit(oid)`, `Selection::Stash { .. }`
//! or `Selection::File { origin: FileOrigin::Commit(_) | FileOrigin::Stash { .. }, .. }`),
//! and the summary pane for several commits (`Selection::Commits`, len ≥ 2):
//! header (subject, message, author, dates, parents, refs), changed files and
//! the diff of the selected file.
//!
//! * Construction: `CommitDetails::new(repo: Entity<RepoView>, window, cx)`,
//!   called while `RepoView` is still being built: do not read `repo` in
//!   `new`. It owns a [`DiffView`] created in `new`.
//! * Data: loaded in the background from the selection
//!   ([`load_key`] → [`load_commit`] / [`load_stash`] / [`load_range`]),
//!   applied with `entity.update`; refs pills come from `model().commit(oid)`
//!   at render time, so `RepoEvent::ModelChanged` only re-renders.
//! * Selection: clicking a file selects `sel.with_file(path, false)`;
//!   clicking a parent oid calls `RepoView::reveal(parent)`. With several
//!   commits selected the file selection is local (no `Selection` holds it).
//! * Writes (checkout file version, stash apply/pop/drop/branch) go through
//!   `RepoView::run_git_op*`.
//! * Shared helpers other modules use: [`relative_time`], [`absolute_time`],
//!   [`initials`], [`FileTarget`] + [`file_menu`] (the per-file context menu),
//!   [`checkout_file_version`].
//!
//! Pure, unit-tested parts: [`HeaderModel`], [`MultiSummary`],
//! [`filter_files`], [`tree_rows`] / [`list_rows`], [`step_file`],
//! [`body_to_markdown`] / [`find_urls`], time formatting.

use std::collections::{BTreeMap, HashSet};
use std::ops::Range;
use std::path::PathBuf;

use git_core::diff::{BlobSpec, ChangeKind, DiffOptions, FileDiff};
use git_core::log::{
    ChangeStatus, ChangedFile, Commit, CommitDetails as CoreDetails, RefKind, RefLabel,
};
use git_core::{Oid, Repo};
use gpui_kit::component::button::{Button, ButtonGroup, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::resizable::{
    ResizablePanelEvent, ResizableState, resizable_panel, v_resizable,
};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::text::TextView;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Selectable as _, Sizable as _, WindowExt as _,
    h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, AppContext as _, ClickEvent, ClipboardItem, Context, Entity, FocusHandle,
    Hsla, InteractiveElement as _, IntoElement, KeyDownEvent, ParentElement as _, Render,
    ScrollStrategy, SharedString, StatefulInteractiveElement as _, Styled as _, Subscription, Task,
    UniformListScrollHandle, Window, div, px, uniform_list,
    TestSupportExt as _,
};

use crate::diff_view::{DiffSource, DiffView};
use crate::icons::IconName;
use crate::model::DetailKind;
use crate::repo_view::{FileOrigin, GitOp, RefreshScope, RepoEvent, RepoView, Selection};
use crate::{blame_view, dialogs, file_history, theme};

/// The object id of git's empty tree (diffs against "nothing").
const EMPTY_TREE: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";
const FILE_ROW_HEIGHT: f32 = 26.;
/// The commit header scrolls beyond this height.
const HEADER_MAX_H: f32 = 360.;
const TREE_INDENT: f32 = 14.;

// ===========================================================================
// Time and people (shared with file_history and blame_view)

/// Seconds since the Unix epoch, now.
pub fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// "just now", "5 min ago", "3 hours ago", "yesterday", "4 days ago",
/// "3 weeks ago", "5 months ago", "2 years ago".
///
/// The one relative-date format in the app: the graph, details, blame,
/// history and rebase views all call this, so one commit never reads
/// "6 days ago" in one place and "7 days ago" in another. Units are
/// whole and rounded down, as `git log --date=relative` does.
/// Settings ▸ General ▸ Dates: absolute dates in lists instead of "3 hours
/// ago". Process-wide because the list labels are built without an `App`.
static ABSOLUTE_DATES: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Sets the date style used by [`when`].
pub fn set_absolute_dates(on: bool) {
    ABSOLUTE_DATES.store(on, std::sync::atomic::Ordering::Relaxed);
}

/// A date for a list column, in the style chosen in Settings.
pub fn when(then: i64, now: i64) -> String {
    if ABSOLUTE_DATES.load(std::sync::atomic::Ordering::Relaxed) {
        short_date_in(then, now, &chrono::Local)
    } else {
        relative_time(then, now)
    }
}

/// "Oct 19, 11:24" this year, "Oct 19, 2025" for older dates.
pub fn short_date_in<Tz: chrono::TimeZone>(ts: i64, now: i64, tz: &Tz) -> String
where
    Tz::Offset: std::fmt::Display,
{
    use chrono::Datelike as _;
    let (Some(t), Some(n)) = (
        tz.timestamp_opt(ts, 0).single(),
        tz.timestamp_opt(now, 0).single(),
    ) else {
        return ts.to_string();
    };
    if t.year() == n.year() {
        t.format("%b %-d, %H:%M").to_string()
    } else {
        t.format("%b %-d, %Y").to_string()
    }
}

pub fn relative_time(then: i64, now: i64) -> String {
    let d = now - then;
    if d < -60 {
        return "in the future".into();
    }
    if d < 60 {
        return "just now".into();
    }
    let plural = |n: i64, unit: &str| {
        if n == 1 {
            format!("1 {unit} ago")
        } else {
            format!("{n} {unit}s ago")
        }
    };
    let min = d / 60;
    if min < 60 {
        return format!("{min} min ago");
    }
    let hours = min / 60;
    if hours < 24 {
        return plural(hours, "hour");
    }
    let days = hours / 24;
    if days == 1 {
        return "yesterday".into();
    }
    if days < 14 {
        return plural(days, "day");
    }
    if days < 60 {
        return plural(days / 7, "week");
    }
    if days < 365 {
        return plural(days / 30, "month");
    }
    plural(days / 365, "year")
}

/// `2026-01-01 09:30 +07:00` in the given time zone.
pub fn absolute_time_in<Tz: chrono::TimeZone>(ts: i64, tz: &Tz) -> String
where
    Tz::Offset: std::fmt::Display,
{
    match tz.timestamp_opt(ts, 0).single() {
        Some(t) => t.format("%Y-%m-%d %H:%M %:z").to_string(),
        None => ts.to_string(),
    }
}

/// [`absolute_time_in`] the local time zone.
pub fn absolute_time(ts: i64) -> String {
    absolute_time_in(ts, &chrono::Local)
}

/// Up to two initials for an avatar: first and last word of the name, else
/// the email's first letter, else `?`.
pub fn initials(name: &str, email: &str) -> String {
    let words: Vec<&str> = name
        .split(|c: char| c.is_whitespace() || c == '.' || c == '_' || c == '-')
        .filter(|w| w.chars().next().is_some_and(char::is_alphanumeric))
        .collect();
    let first = |w: &str| w.chars().next().map(|c| c.to_uppercase().to_string());
    match words.as_slice() {
        [] => email
            .chars()
            .find(|c| c.is_alphanumeric())
            .map(|c| c.to_uppercase().to_string())
            .unwrap_or_else(|| "?".into()),
        [one] => first(one).unwrap_or_default(),
        [a, .., b] => format!(
            "{}{}",
            first(a).unwrap_or_default(),
            first(b).unwrap_or_default()
        ),
    }
}

/// Stable avatar colour slot (graph lane palette) for an identity.
pub fn avatar_slot(email: &str, name: &str) -> usize {
    let key = if email.is_empty() { name } else { email };
    // FNV-1a: stable across runs and platforms.
    let mut h: u64 = 0xcbf29ce484222325;
    for b in key.to_lowercase().bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    (h % theme::LANE_COUNT as u64) as usize
}

// ===========================================================================
// Header model

/// A person line of the header.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Person {
    pub name: String,
    pub email: String,
    pub initials: String,
    pub slot: usize,
}

impl Person {
    fn new(name: &str, email: &str) -> Self {
        Self {
            name: name.to_string(),
            email: email.to_string(),
            initials: initials(name, email),
            slot: avatar_slot(email, name),
        }
    }
}

/// A date shown both ways.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimeLabel {
    pub relative: String,
    pub absolute: String,
}

/// A ref pointing at the commit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefPill {
    pub kind: RefKind,
    pub name: String,
    pub is_head: bool,
}

/// Pills for the refs of a commit: HEAD, local, remote, tags, stash; the
/// local branch HEAD is on is marked.
pub fn ref_pills(refs: &[RefLabel]) -> Vec<RefPill> {
    let mut out: Vec<RefPill> = refs
        .iter()
        .map(|r| RefPill {
            kind: r.kind,
            name: r.name.clone(),
            is_head: r.is_head,
        })
        .collect();
    out.sort_by(|a, b| (a.kind, &a.name).cmp(&(b.kind, &b.name)));
    out
}

/// Everything the header shows for one commit, ready to render.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeaderModel {
    pub oid: Oid,
    pub subject: String,
    /// Message after the subject paragraph (may be empty).
    pub body: String,
    /// `body` as escaped Markdown with clickable URLs and kept line breaks.
    pub body_markdown: String,
    pub author: Person,
    pub authored: TimeLabel,
    /// Set when the committer is someone else than the author.
    pub committer: Option<Person>,
    /// Set when the commit date differs from the author date.
    pub committed: Option<TimeLabel>,
    pub parents: Vec<Oid>,
}

impl HeaderModel {
    /// Builds the header from loaded details; `abs` formats absolute dates.
    pub fn build(d: &CoreDetails, now: i64, abs: &dyn Fn(i64) -> String) -> Self {
        let label = |t: i64| TimeLabel {
            relative: relative_time(t, now),
            absolute: abs(t),
        };
        let same_person = d.author.name == d.committer.name && d.author.email == d.committer.email;
        Self {
            oid: d.oid.clone(),
            subject: d.subject.clone(),
            body: d.body.clone(),
            body_markdown: body_to_markdown(&d.body),
            author: Person::new(&d.author.name, &d.author.email),
            authored: label(d.author.time),
            committer: (!same_person).then(|| Person::new(&d.committer.name, &d.committer.email)),
            committed: (d.committer.time != d.author.time || !same_person)
                .then(|| label(d.committer.time)),
            parents: d.parents.clone(),
        }
    }
}

/// Byte ranges of `http://` / `https://` URLs in `line`. Trailing sentence
/// punctuation and unbalanced closing brackets are not part of the URL.
pub fn find_urls(line: &str) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    let mut from = 0;
    while from < line.len() {
        let rest = &line[from..];
        let hit = ["https://", "http://"]
            .iter()
            .filter_map(|p| rest.find(p))
            .min();
        let Some(rel) = hit else { break };
        let start = from + rel;
        // Must start a word.
        let boundary = line[..start]
            .chars()
            .next_back()
            .is_none_or(|c| !c.is_alphanumeric());
        let mut end = start;
        for (i, c) in line[start..].char_indices() {
            if c.is_whitespace() || matches!(c, '<' | '>' | '"' | '`') {
                break;
            }
            end = start + i + c.len_utf8();
        }
        // Trim trailing punctuation and unbalanced closers.
        loop {
            let s = &line[start..end];
            let Some(last) = s.chars().next_back() else {
                break;
            };
            let trim = match last {
                '.' | ',' | ';' | ':' | '!' | '?' | '\'' | '*' | '_' => true,
                ')' => s.matches('(').count() < s.matches(')').count(),
                ']' => s.matches('[').count() < s.matches(']').count(),
                '}' => s.matches('{').count() < s.matches('}').count(),
                _ => false,
            };
            if !trim {
                break;
            }
            end -= last.len_utf8();
        }
        let scheme_len = if line[start..].starts_with("https://") {
            8
        } else {
            7
        };
        if boundary && end > start + scheme_len {
            out.push(start..end);
            from = end;
        } else {
            from = start + scheme_len;
        }
    }
    out
}

fn escape_markdown(text: &str, out: &mut String) {
    for c in text.chars() {
        if c.is_ascii_punctuation() {
            out.push('\\');
        }
        out.push(c);
    }
}

/// Turns a plain commit body into Markdown that renders as the same text:
/// punctuation escaped, blank lines kept as paragraph breaks, leading
/// indentation kept, URLs as clickable autolinks. Prose that was hard-wrapped
/// (at 72 columns, say) flows as one paragraph so it wraps cleanly in a
/// narrow pane; list items, indented lines, trailers (`Co-Authored-By:`) and
/// lines after one ending in `:` keep their own line.
pub fn body_to_markdown(body: &str) -> String {
    let mut out = String::new();
    let mut prev: Option<&str> = None;
    for raw in body.lines() {
        let line = raw.trim_end();
        if line.trim().is_empty() {
            if prev.is_some() {
                out.push_str("\n\n");
                prev = None;
            }
            continue;
        }
        if let Some(p) = prev {
            if keeps_line_break(p, line) {
                out.push_str("\\\n");
            } else {
                out.push(' ');
            }
        }
        prev = Some(line);
        let indent = line.len() - line.trim_start().len();
        for c in line[..indent].chars() {
            // Keep indentation without starting a code block.
            out.push_str(if c == '\t' {
                "\u{a0}\u{a0}\u{a0}\u{a0}"
            } else {
                "\u{a0}"
            });
        }
        let line = &line[indent..];
        let mut at = 0;
        for r in find_urls(line) {
            escape_markdown(&line[at..r.start], &mut out);
            out.push('<');
            out.push_str(&line[r.clone()]);
            out.push('>');
            at = r.end;
        }
        escape_markdown(&line[at..], &mut out);
    }
    out
}

fn is_indented(line: &str) -> bool {
    line.starts_with(' ') || line.starts_with('\t')
}

/// `- x`, `* x`, `+ x`, `• x`, `1. x`, `2) x`.
fn is_list_item(line: &str) -> bool {
    let t = line.trim_start();
    if ["- ", "* ", "+ ", "• "].iter().any(|m| t.starts_with(m)) {
        return true;
    }
    let digits = t.bytes().take_while(u8::is_ascii_digit).count();
    digits > 0 && matches!(&t.as_bytes()[digits..], [b'.' | b')', b' ', ..])
}

/// A git trailer such as `Signed-off-by: …`, `Co-Authored-By: …`, `Fixes: …`.
fn is_trailer(line: &str) -> bool {
    let Some((key, rest)) = line.split_once(": ") else {
        return false;
    };
    let first_upper = key.chars().next().is_some_and(|c| c.is_ascii_uppercase());
    let word = !key.is_empty() && key.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
    let known = ["Fixes", "Closes", "Resolves", "Refs", "See", "Bug", "Issue"].contains(&key);
    first_upper && word && (key.contains('-') || known) && !rest.trim().is_empty()
}

/// Whether the line break between `prev` and `next` (inside one paragraph)
/// is part of the text's structure rather than hard wrapping.
pub fn keeps_line_break(prev: &str, next: &str) -> bool {
    is_indented(prev)
        || is_indented(next)
        || is_list_item(next)
        || is_trailer(next)
        || prev.ends_with(':')
}

// ===========================================================================
// Changed files

/// A file in the changed-files list (commit, stash or commit range).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileEntry {
    pub path: String,
    pub old_path: Option<String>,
    pub status: ChangeStatus,
    pub additions: u32,
    pub deletions: u32,
    pub binary: bool,
    /// A stash's untracked file (lives in the stash's third parent).
    pub untracked: bool,
}

impl FileEntry {
    /// What a screen reader says for the file's row.
    pub fn a11y_label(&self) -> String {
        let change = match self.status {
            ChangeStatus::Added => "added",
            ChangeStatus::Modified => "modified",
            ChangeStatus::Deleted => "deleted",
            ChangeStatus::Renamed(_) => "renamed",
            ChangeStatus::Copied(_) => "copied",
            ChangeStatus::TypeChanged => "type changed",
            ChangeStatus::Other(_) => "changed",
        };
        let mut s = format!("{}, {change}", self.path);
        if let Some(old) = &self.old_path {
            s.push_str(&format!(" from {old}"));
        }
        if self.binary {
            s.push_str(", binary");
        } else if self.additions > 0 || self.deletions > 0 {
            s.push_str(&format!(
                ", {} line{} added, {} removed",
                self.additions,
                if self.additions == 1 { "" } else { "s" },
                self.deletions
            ));
        }
        s
    }

    pub fn from_changed(f: &ChangedFile) -> Self {
        Self {
            path: f.path.clone(),
            old_path: f.old_path.clone(),
            status: f.status,
            additions: f.additions,
            deletions: f.deletions,
            binary: f.binary,
            untracked: false,
        }
    }

    pub fn from_diff(f: &FileDiff) -> Self {
        let status = match f.change {
            ChangeKind::Added => ChangeStatus::Added,
            ChangeKind::Deleted => ChangeStatus::Deleted,
            ChangeKind::Modified => ChangeStatus::Modified,
            ChangeKind::Renamed { similarity } => ChangeStatus::Renamed(similarity),
            ChangeKind::Copied { similarity } => ChangeStatus::Copied(similarity),
            ChangeKind::TypeChanged => ChangeStatus::TypeChanged,
        };
        let (a, d) = f.stats();
        let two = matches!(status, ChangeStatus::Renamed(_) | ChangeStatus::Copied(_));
        Self {
            path: f.path().to_string(),
            old_path: two.then(|| f.old_path.clone()),
            status,
            additions: a as u32,
            deletions: d as u32,
            binary: f.binary,
            untracked: false,
        }
    }

    /// The last path component.
    pub fn file_name(&self) -> &str {
        self.path.rsplit('/').next().unwrap_or(&self.path)
    }

    /// The file does not exist after the change.
    pub fn is_deleted(&self) -> bool {
        self.status == ChangeStatus::Deleted
    }
}

/// `2026-12-17 02:32` from an absolute time label (`2026-12-17 02:32:10 +0700`
/// or `2026-12-17 02:32 +00:00`): date and minutes only.
pub fn short_date(absolute: &str) -> String {
    let mut parts = absolute.split_whitespace();
    match (parts.next(), parts.next()) {
        (Some(d), Some(t)) => format!("{d} {}", t.get(..5).unwrap_or(t)),
        _ => absolute.to_string(),
    }
}

/// The folder part of a path (`src/ui` for `src/ui/main.rs`), empty at the
/// top level.
pub fn parent_dir(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(dir, _)| dir)
}

/// Height of the details pane's top half (header + changed files) that
/// shows the whole header and every file, but at most 60% of the pane (at
/// least 240px of it) so the diff keeps room.
pub fn fit_top_height(header: f32, file_rows: usize, container: f32) -> f32 {
    // Title strip, filter field, bottom padding.
    let chrome = 32.0 + if file_rows > 1 { 34.0 } else { 0.0 } + 6.0;
    let want = header + chrome + file_rows.max(1) as f32 * FILE_ROW_HEIGHT;
    let cap = (container * 0.6).max(240.0_f32.min(container - 120.0));
    want.min(cap).max(140.0)
}

/// Indices of `files` matching every whitespace-separated term of `query`
/// (case-insensitive substring of the path or the old path).
pub fn filter_files(files: &[FileEntry], query: &str) -> Vec<usize> {
    let terms: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    files
        .iter()
        .enumerate()
        .filter(|(_, f)| {
            let path = f.path.to_lowercase();
            let old = f.old_path.as_deref().unwrap_or("").to_lowercase();
            terms.iter().all(|t| path.contains(t) || old.contains(t))
        })
        .map(|(i, _)| i)
        .collect()
}

/// One row of the file list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileRowKind {
    /// A folder (tree mode). `path` is its full path, `label` the shown
    /// (possibly compacted, `a/b/c`) name, `files` the file count below it.
    Dir {
        path: String,
        label: String,
        collapsed: bool,
        files: usize,
    },
    /// Index into the file entries.
    File(usize),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileRow {
    pub depth: usize,
    pub kind: FileRowKind,
}

/// Flat list mode: the visible files in order.
pub fn list_rows(visible: &[usize]) -> Vec<FileRow> {
    visible
        .iter()
        .map(|&i| FileRow {
            depth: 0,
            kind: FileRowKind::File(i),
        })
        .collect()
}

#[derive(Default)]
struct DirNode {
    dirs: BTreeMap<String, DirNode>,
    files: Vec<usize>,
}

impl DirNode {
    fn count(&self) -> usize {
        self.files.len() + self.dirs.values().map(DirNode::count).sum::<usize>()
    }
}

/// Tree mode: folders first (chains of single folders compacted into one
/// `a/b/c` row), then files by name; children of `collapsed` folders hidden.
pub fn tree_rows(
    files: &[FileEntry],
    visible: &[usize],
    collapsed: &HashSet<String>,
) -> Vec<FileRow> {
    let mut root = DirNode::default();
    for &i in visible {
        let mut node = &mut root;
        let parts: Vec<&str> = files[i].path.split('/').collect();
        for dir in &parts[..parts.len() - 1] {
            node = node.dirs.entry((*dir).to_string()).or_default();
        }
        node.files.push(i);
    }
    let mut out = Vec::new();
    emit(&root, "", 0, files, collapsed, &mut out);
    out
}

fn emit(
    node: &DirNode,
    prefix: &str,
    depth: usize,
    files: &[FileEntry],
    collapsed: &HashSet<String>,
    out: &mut Vec<FileRow>,
) {
    for (name, child) in &node.dirs {
        let mut label = name.clone();
        let mut child = child;
        while child.files.is_empty() && child.dirs.len() == 1 {
            let (n, c) = child.dirs.iter().next().unwrap_or_else(|| unreachable!());
            label = format!("{label}/{n}");
            child = c;
        }
        let path = if prefix.is_empty() {
            label.clone()
        } else {
            format!("{prefix}/{label}")
        };
        let is_collapsed = collapsed.contains(&path);
        out.push(FileRow {
            depth,
            kind: FileRowKind::Dir {
                path: path.clone(),
                label,
                collapsed: is_collapsed,
                files: child.count(),
            },
        });
        if !is_collapsed {
            emit(child, &path, depth + 1, files, collapsed, out);
        }
    }
    let mut fs = node.files.clone();
    fs.sort_by(|a, b| files[*a].file_name().cmp(files[*b].file_name()));
    out.extend(fs.into_iter().map(|i| FileRow {
        depth,
        kind: FileRowKind::File(i),
    }));
}

/// The file `delta` file-rows away from `current` (row positions of file
/// rows only; folders are skipped). With nothing selected, ↓ picks the first
/// file and ↑ the last. Returns (row index, file index).
pub fn step_file(rows: &[FileRow], current: Option<usize>, delta: isize) -> Option<(usize, usize)> {
    let files: Vec<(usize, usize)> = rows
        .iter()
        .enumerate()
        .filter_map(|(r, row)| match row.kind {
            FileRowKind::File(i) => Some((r, i)),
            _ => None,
        })
        .collect();
    if files.is_empty() {
        return None;
    }
    let pos = current.and_then(|c| files.iter().position(|(_, i)| *i == c));
    let next = match pos {
        Some(p) => (p as isize + delta).clamp(0, files.len() as isize - 1) as usize,
        None if delta < 0 => files.len() - 1,
        None => 0,
    };
    Some(files[next])
}

// ===========================================================================
// Several commits

/// Summary of a multi-commit selection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MultiSummary {
    pub count: usize,
    /// Newest and oldest loaded commits (graph order).
    pub newest: Option<Oid>,
    pub oldest: Option<Oid>,
    /// Authors with commit counts, most commits first.
    pub authors: Vec<(String, usize)>,
    /// The commits form one first-parent chain.
    pub contiguous: bool,
    /// First parent of the oldest commit, when contiguous (None for a root).
    pub base: Option<Oid>,
    /// Selected commits not in the loaded history page.
    pub missing: usize,
    /// Author dates of the oldest and newest commit.
    pub time_span: Option<(i64, i64)>,
}

impl MultiSummary {
    /// `lookup` returns the graph row and commit for an oid when loaded.
    pub fn build<'a>(oids: &[Oid], lookup: impl Fn(&Oid) -> Option<(usize, &'a Commit)>) -> Self {
        let mut found: Vec<(usize, &Commit)> = oids.iter().filter_map(&lookup).collect();
        found.sort_by_key(|(row, _)| *row);
        found.dedup_by_key(|(row, _)| *row);
        let missing = oids.len() - found.len();
        let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
        for (_, c) in &found {
            *counts.entry(c.author.name.as_str()).or_default() += 1;
        }
        let mut authors: Vec<(String, usize)> = counts
            .into_iter()
            .map(|(n, c)| (n.to_string(), c))
            .collect();
        authors.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        let contiguous = missing == 0
            && found.len() >= 2
            && found
                .windows(2)
                .all(|w| w[0].1.parents.first() == Some(&w[1].1.oid));
        let oldest = found.last().map(|(_, c)| *c);
        let newest = found.first().map(|(_, c)| *c);
        Self {
            count: oids.len(),
            newest: newest.map(|c| c.oid.clone()),
            oldest: oldest.map(|c| c.oid.clone()),
            authors,
            contiguous,
            base: if contiguous {
                oldest.and_then(|c| c.parents.first().cloned())
            } else {
                None
            },
            missing,
            time_span: oldest
                .zip(newest)
                .map(|(o, n)| (o.author.time, n.author.time)),
        }
    }

    /// `abc1234..def5678` (contiguous, exclusive base) or `abc1234 … def5678`.
    pub fn range_label(&self) -> String {
        match (&self.oldest, &self.newest) {
            (Some(o), Some(n)) if self.contiguous => match &self.base {
                Some(b) => format!("{}..{}", b.short(), n.short()),
                None => format!("{} (root) … {}", o.short(), n.short()),
            },
            (Some(o), Some(n)) => format!("{} … {}", o.short(), n.short()),
            _ => String::new(),
        }
    }
}

// ===========================================================================
// Loading (blocking; call from a background thread)

/// What the pane shows for a selection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoadKey {
    Commit(Oid),
    Stash { index: usize, oid: Oid },
    Multi(Vec<Oid>),
}

/// The [`LoadKey`] for a selection (None: not this pane's).
pub fn load_key(sel: &Selection) -> Option<LoadKey> {
    match sel {
        Selection::Stash { index, oid }
        | Selection::File {
            origin: FileOrigin::Stash { index, oid },
            ..
        } => Some(LoadKey::Stash {
            index: *index,
            oid: oid.clone(),
        }),
        _ => match sel.detail() {
            DetailKind::Commit { oid, .. } => Some(LoadKey::Commit(oid)),
            DetailKind::MultipleCommits(oids) => Some(LoadKey::Multi(oids)),
            _ => None,
        },
    }
}

/// Commit details and its changed files.
pub fn load_commit(repo: &Repo, oid: &Oid) -> git_core::Result<(CoreDetails, Vec<FileEntry>)> {
    let d = git_core::log::commit_details(repo, oid.as_str())?;
    let files = d.files.iter().map(FileEntry::from_changed).collect();
    Ok((d, files))
}

/// Stash commit details and the stash's files (untracked ones marked).
pub fn load_stash(repo: &Repo, index: usize) -> git_core::Result<(CoreDetails, Vec<FileEntry>)> {
    let rev = format!("stash@{{{index}}}");
    let d = git_core::log::commit_details(repo, &rev)?;
    let opts = DiffOptions {
        context: 0,
        ..Default::default()
    };
    let diffs = git_core::diff::diff_stash(repo, index, &opts)?;
    let untracked: HashSet<String> = git_core::stash::changed_files(repo, index)?
        .into_iter()
        .filter(|f| f.untracked)
        .map(|f| f.path)
        .collect();
    let tracked_count = diffs.len() - untracked.len().min(diffs.len());
    let files = diffs
        .iter()
        .enumerate()
        .map(|(i, f)| {
            let mut e = FileEntry::from_diff(f);
            // diff_stash lists untracked files last.
            e.untracked = i >= tracked_count && untracked.contains(&e.path);
            e
        })
        .collect();
    Ok((d, files))
}

/// Files changed between `base` (None: the empty tree) and `newest`.
pub fn load_range(
    repo: &Repo,
    base: Option<&Oid>,
    newest: &Oid,
) -> git_core::Result<Vec<FileEntry>> {
    let opts = DiffOptions {
        context: 0,
        ..Default::default()
    };
    let diffs = match base {
        Some(b) => git_core::diff::diff_range(repo, b.as_str(), newest.as_str(), &[], &opts)?,
        None => {
            let raw = repo
                .read()
                .args([
                    "diff",
                    "--no-color",
                    "--no-ext-diff",
                    "-M",
                    "-U0",
                    EMPTY_TREE,
                ])
                .arg(newest.as_str())
                .run_bytes()?;
            git_core::diff::parse_unified(&raw)?
        }
    };
    Ok(diffs.iter().map(FileEntry::from_diff).collect())
}

/// The user's part of a stash reflog message: `On main: fix` → `fix`;
/// `WIP on main: abc subject` is kept whole.
pub fn stash_message(reflog: &str) -> String {
    match reflog.strip_prefix("On ").and_then(|r| r.split_once(": ")) {
        Some((_, msg)) if !msg.is_empty() => msg.to_string(),
        _ => reflog.to_string(),
    }
}

/// Local and remote branches containing `oid` (`git branch -a --contains`),
/// locals first; `<remote>/HEAD` skipped.
pub fn branches_containing(repo: &Repo, oid: &Oid) -> git_core::Result<Vec<String>> {
    let out = repo
        .read()
        .args(["branch", "-a", "--format=%(refname)", "--contains"])
        .arg(oid.as_str())
        .run()?;
    let mut locals = Vec::new();
    let mut remotes = Vec::new();
    for line in out.lines().map(str::trim) {
        if let Some(b) = line.strip_prefix("refs/heads/") {
            locals.push(b.to_string());
        } else if let Some(r) = line.strip_prefix("refs/remotes/")
            && !r.ends_with("/HEAD")
        {
            remotes.push(r.to_string());
        }
    }
    locals.sort();
    remotes.sort();
    locals.extend(remotes);
    Ok(locals)
}

/// `git checkout <rev> -- <path>`: overwrites the working file and the index
/// entry with the version at `rev`.
pub fn checkout_file_version(repo: &Repo, rev: &str, path: &str) -> git_core::Result<()> {
    repo.git()
        .args(["--literal-pathspecs", "checkout", rev, "--"])
        .arg(path)
        .run()?;
    Ok(())
}

/// Writes the file `path` at `rev` to `dest`.
pub fn save_file_version(
    repo: &Repo,
    rev: &str,
    path: &str,
    dest: &std::path::Path,
) -> anyhow::Result<()> {
    let bytes = git_core::diff::read_blob(
        repo,
        &BlobSpec::Commit(Oid(rev.to_string()), path.to_string()),
    )?
    .ok_or_else(|| anyhow::anyhow!("{path} does not exist at {rev}"))?;
    std::fs::write(dest, bytes)?;
    Ok(())
}

// ===========================================================================
// Per-file actions (shared with file_history)

/// A file version that the context-menu actions act on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileTarget {
    /// Revision holding this version (`<oid>`, `<stash oid>^3` for a
    /// stash's untracked file).
    pub rev: String,
    /// Short label for titles (`abc1234`, `stash@{0}`).
    pub rev_label: String,
    pub path: String,
    /// False when the change deleted the file (nothing to blame / open).
    pub exists: bool,
}

impl FileTarget {
    /// The version of `f` after commit `oid`.
    pub fn commit(oid: &Oid, f: &FileEntry) -> Self {
        Self {
            rev: oid.to_string(),
            rev_label: oid.short().to_string(),
            path: f.path.clone(),
            exists: !f.is_deleted(),
        }
    }

    /// The version of `f` stored in stash `index` (commit `oid`).
    pub fn stash(index: usize, oid: &Oid, f: &FileEntry) -> Self {
        Self {
            rev: if f.untracked {
                format!("{oid}^3")
            } else {
                oid.to_string()
            },
            rev_label: format!("stash@{{{index}}}"),
            path: f.path.clone(),
            exists: !f.is_deleted(),
        }
    }
}

/// Fills a file's context menu: copy path, history, blame, open at
/// revision, checkout this version, save as.
pub fn file_menu(menu: PopupMenu, repo: &Entity<RepoView>, t: &FileTarget) -> PopupMenu {
    let item = |label: &str, enabled: bool, f: Box<dyn Fn(&mut Window, &mut App)>| {
        PopupMenuItem::new(label.to_string())
            .disabled(!enabled)
            .on_click(move |_, window, cx| f(window, cx))
    };
    let path = t.path.clone();
    let copy = item(
        "Copy Path",
        true,
        Box::new(move |_, cx| cx.write_to_clipboard(ClipboardItem::new_string(path.clone()))),
    );
    let (r, p) = (repo.clone(), t.path.clone());
    let history = item(
        "Show File History",
        true,
        Box::new(move |w, cx| file_history::open(r.clone(), p.clone(), w, cx)),
    );
    let (r, tt) = (repo.clone(), t.clone());
    let blame = item(
        &format!("Blame at {}", t.rev_label),
        t.exists,
        Box::new(move |w, cx| {
            blame_view::open(r.clone(), tt.path.clone(), Some(tt.rev.clone()), w, cx)
        }),
    );
    let (r, tt) = (repo.clone(), t.clone());
    let open = item(
        &format!("Open at {}", t.rev_label),
        t.exists,
        Box::new(move |w, cx| {
            blame_view::open_file(r.clone(), tt.path.clone(), tt.rev.clone(), w, cx)
        }),
    );
    let (r, p) = (repo.clone(), t.path.clone());
    let edit = item(
        "Open Working Copy in Editor",
        true,
        Box::new(move |w, cx| crate::editor::open_file(&r, p.clone().into(), None, w, cx)),
    );
    let (r, tt) = (repo.clone(), t.clone());
    let checkout = item(
        "Checkout This Version…",
        t.exists,
        Box::new(move |w, cx| confirm_checkout(r.clone(), tt.clone(), w, cx)),
    );
    let (r, tt) = (repo.clone(), t.clone());
    let save = item(
        "Save This Version As…",
        t.exists,
        Box::new(move |w, cx| save_version_as(r.clone(), tt.clone(), w, cx)),
    );
    menu.item(copy)
        .separator()
        .item(history)
        .item(blame)
        .item(open)
        .item(edit)
        .separator()
        .item(checkout)
        .item(save)
}

fn confirm_checkout(repo: Entity<RepoView>, t: FileTarget, window: &mut Window, cx: &mut App) {
    dialogs::confirm(
        window,
        cx,
        format!("Checkout {} from {}?", t.path, t.rev_label),
        "The file in your working copy and in the index is replaced by this version. Uncommitted changes to it are lost.",
        "Checkout",
        true,
        move |window, cx| {
            let t = t.clone();
            repo.update(cx, |rv, cx| {
                rv.run_git_op(
                    GitOp::new(format!("Checkout {} from {}", t.path, t.rev_label))
                        .refresh(RefreshScope::STATUS),
                    move |ctx| Ok(checkout_file_version(&ctx.repo, &t.rev, &t.path)?),
                    window,
                    cx,
                )
                .detach();
            });
        },
    );
}

fn save_version_as(repo: Entity<RepoView>, t: FileTarget, window: &mut Window, cx: &mut App) {
    let git = repo.read(cx).repo().clone();
    let name = t.path.rsplit('/').next().unwrap_or(&t.path).to_string();
    let rx = cx.prompt_for_new_path(&git.workdir, Some(&name));
    window
        .spawn(cx, async move |cx| {
            let Ok(Ok(Some(dest))) = rx.await else {
                return;
            };
            let dest: PathBuf = dest;
            let shown = dest.display().to_string();
            let result = cx
                .background_executor()
                .spawn(async move { save_file_version(&git, &t.rev, &t.path, &dest) })
                .await;
            cx.update(|window, cx| {
                let n = match result {
                    Ok(()) => Notification::info(format!("Saved to {shown}")),
                    Err(e) => Notification::error(format!("{e:#}")).title("Save failed"),
                };
                window.push_notification(n, cx);
            })
            .ok();
        })
        .detach();
}

// ===========================================================================
// The pane

#[derive(Debug, Clone)]
struct StashInfo {
    index: usize,
    message: String,
    branch: Option<String>,
}

enum Content {
    Commit {
        header: HeaderModel,
        stash: Option<StashInfo>,
        files: Vec<FileEntry>,
    },
    Multi {
        summary: MultiSummary,
        files: Vec<FileEntry>,
        files_loading: bool,
    },
}

enum LoadState {
    Idle,
    Loading,
    Loaded(Content),
    Failed(String),
}

enum Contains {
    NotLoaded,
    Loading,
    Loaded(Vec<String>),
    Failed(String),
}

/// The commit's signature, checked when Settings ▸ Git ▸ Verify commit
/// signatures is on.
enum SigState {
    Off,
    Loading,
    Loaded(Option<git_core::signature::Signature>),
    Failed(String),
}

pub struct CommitDetails {
    repo: Entity<RepoView>,
    diff: Entity<DiffView>,
    split: Entity<ResizableState>,
    filter: Entity<InputState>,
    filter_text: String,
    focus: FocusHandle,
    scroll: UniformListScrollHandle,
    key: Option<LoadKey>,
    state: LoadState,
    tree: bool,
    collapsed: HashSet<String>,
    rows: Vec<FileRow>,
    /// File selected in multi-commit mode (index into the files).
    multi_file: Option<usize>,
    contains: Contains,
    signature: SigState,
    /// Measured height of the header (set while painting).
    header_h: std::rc::Rc<std::cell::Cell<f32>>,
    /// The split follows the content until the user drags it.
    auto_split: bool,
    /// What the split was last fitted to: (load key, header px, rows) and
    /// the size it got.
    fitted: Option<(Option<LoadKey>, i32, usize)>,
    fitted_size: Option<f32>,
    _load: Option<Task<()>>,
    _contains_task: Option<Task<()>>,
    _sig_task: Option<Task<()>>,
    _subs: Vec<Subscription>,
}

impl CommitDetails {
    /// True while one of this pane's text fields holds input-method
    /// composition (preedit) text, so a key handler around it leaves Esc alone.
    /// The file list's focus (where F6 lands in this pane).
    pub(crate) fn list_focus(&self) -> FocusHandle {
        self.focus.clone()
    }

    pub(crate) fn composing(&self, cx: &gpui_kit::App) -> bool {
        self.filter.read(cx).is_composing()
    }

    pub fn new(repo: Entity<RepoView>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let diff = cx.new(|cx| DiffView::new(repo.clone(), window, cx).with_host_controls());
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder("Filter files"));
        let subs = vec![
            cx.subscribe(&repo, |this, rv, ev: &RepoEvent, cx| match ev {
                RepoEvent::SelectionChanged => {
                    let sel = rv.read(cx).selection().clone();
                    this.sync_selection(&sel, cx);
                }
                RepoEvent::ModelChanged => {
                    // Refs pills are read at render time. For several commits
                    // the graph may have changed: rebuild when the summary did.
                    let sel = rv.read(cx).selection().clone();
                    if let (
                        Some(LoadKey::Multi(oids)),
                        LoadState::Loaded(Content::Multi { summary, .. }),
                    ) = (load_key(&sel), &this.state)
                    {
                        let model = rv.read(cx).model();
                        let fresh = MultiSummary::build(&oids, |o| {
                            model.commit_row(o).map(|r| (r, &model.commits[r]))
                        });
                        if &fresh != summary {
                            this.key = None;
                        }
                    }
                    this.sync_selection(&sel, cx);
                }
                _ => {}
            }),
            cx.subscribe_in(&filter, window, |this, state, ev: &InputEvent, _, cx| {
                if matches!(ev, InputEvent::Change) {
                    this.filter_text = state.read(cx).value().to_string();
                    this.rebuild_rows();
                    cx.notify();
                }
            }),
        ];
        let split = cx.new(|_| ResizableState::default());
        let mut subs = subs;
        // Settings ▸ Git ▸ Verify commit signatures, toggled while a commit
        // is shown.
        subs.push(cx.observe_global::<crate::state::UiPrefsStore>(|this, cx| {
            let on = crate::signatures::enabled(cx);
            match (&this.signature, &this.key) {
                (SigState::Off, Some(LoadKey::Commit(oid))) if on => {
                    let oid = oid.clone();
                    this.load_signature(oid, cx);
                    cx.notify();
                }
                (SigState::Off, _) => {}
                _ if !on => {
                    this.signature = SigState::Off;
                    this._sig_task = None;
                    cx.notify();
                }
                _ => {}
            }
        }));
        subs.push(
            cx.subscribe(&split, |this, split, _: &ResizablePanelEvent, cx| {
                // A size we did not set ourselves: the user dragged the divider.
                let now = split.read(cx).sizes().first().map(|s| f32::from(*s));
                if let (Some(now), Some(fit)) = (now, this.fitted_size)
                    && (now - fit).abs() > 1.5
                {
                    this.auto_split = false;
                }
            }),
        );
        Self {
            repo,
            diff,
            split,
            filter,
            filter_text: String::new(),
            focus: cx.focus_handle(),
            scroll: UniformListScrollHandle::new(),
            key: None,
            state: LoadState::Idle,
            tree: false,
            collapsed: HashSet::new(),
            rows: Vec::new(),
            multi_file: None,
            contains: Contains::NotLoaded,
            signature: SigState::Off,
            header_h: Default::default(),
            auto_split: true,
            fitted: None,
            fitted_size: None,
            _load: None,
            _contains_task: None,
            _sig_task: None,
            _subs: subs,
        }
    }

    fn sync_selection(&mut self, sel: &Selection, cx: &mut Context<Self>) {
        let source = match (sel, sel.detail()) {
            (Selection::Stash { index, .. }, _) => Some(DiffSource::Stash {
                index: *index,
                path: None,
            }),
            (
                Selection::File {
                    origin: FileOrigin::Stash { index, .. },
                    path,
                },
                _,
            ) => Some(DiffSource::Stash {
                index: *index,
                path: Some(path.clone()),
            }),
            (_, DetailKind::Commit { oid, file }) => Some(DiffSource::Commit { oid, path: file }),
            (_, DetailKind::MultipleCommits(_)) if self.key == load_key(sel) => self.range_source(),
            _ => None,
        };
        self.diff.update(cx, |d, cx| d.set_source(source, cx));
        if let Some(key) = load_key(sel)
            && self.key.as_ref() != Some(&key)
        {
            self.reload(key, cx);
        }
        cx.notify();
    }

    fn files(&self) -> &[FileEntry] {
        match &self.state {
            LoadState::Loaded(Content::Commit { files, .. } | Content::Multi { files, .. }) => {
                files
            }
            _ => &[],
        }
    }

    fn rebuild_rows(&mut self) {
        let visible = filter_files(self.files(), &self.filter_text);
        self.rows = if self.tree {
            tree_rows(self.files(), &visible, &self.collapsed)
        } else {
            list_rows(&visible)
        };
    }

    fn reload(&mut self, key: LoadKey, cx: &mut Context<Self>) {
        // Keep the old content while loading a stash at a new index: same data.
        self.key = Some(key.clone());
        self.contains = Contains::NotLoaded;
        self._contains_task = None;
        self.signature = SigState::Off;
        self._sig_task = None;
        if let LoadKey::Commit(oid) = &key
            && crate::signatures::enabled(cx)
        {
            self.load_signature(oid.clone(), cx);
        }
        self.multi_file = None;
        self.collapsed.clear();
        let repo = self.repo.read(cx).repo().clone();
        let now = now_secs();
        match key.clone() {
            LoadKey::Commit(oid) => {
                self.state = LoadState::Loading;
                let task = cx.background_spawn(async move {
                    load_commit(&repo, &oid).map(|(d, files)| Content::Commit {
                        header: HeaderModel::build(&d, now, &absolute_time),
                        stash: None,
                        files,
                    })
                });
                self.finish_load(key, task, cx);
            }
            LoadKey::Stash { index, oid } => {
                self.state = LoadState::Loading;
                let entry = self
                    .repo
                    .read(cx)
                    .model()
                    .refs
                    .as_ref()
                    .and_then(|r| r.stashes.iter().find(|s| s.oid == oid).cloned());
                let info = StashInfo {
                    index,
                    message: entry
                        .as_ref()
                        .map(|e| stash_message(&e.message))
                        .unwrap_or_default(),
                    branch: entry.and_then(|e| e.branch),
                };
                let task = cx.background_spawn(async move {
                    load_stash(&repo, index).map(|(d, files)| {
                        let mut header = HeaderModel::build(&d, now, &absolute_time);
                        // Without a listed entry keep the stash commit's subject.
                        if !info.message.is_empty() {
                            header.subject = info.message.clone();
                        }
                        Content::Commit {
                            header,
                            stash: Some(info),
                            files,
                        }
                    })
                });
                self.finish_load(key, task, cx);
            }
            LoadKey::Multi(oids) => {
                let model = self.repo.read(cx).model();
                let summary = MultiSummary::build(&oids, |o| {
                    model.commit_row(o).map(|r| (r, &model.commits[r]))
                });
                let range = summary
                    .contiguous
                    .then(|| (summary.base.clone(), summary.newest.clone()));
                self.state = LoadState::Loaded(Content::Multi {
                    summary,
                    files: Vec::new(),
                    files_loading: range.is_some(),
                });
                self.sync_range_diff(cx);
                self.rebuild_rows();
                if let Some((base, Some(newest))) = range {
                    let k = key.clone();
                    let task = cx
                        .background_spawn(async move { load_range(&repo, base.as_ref(), &newest) });
                    self._load = Some(cx.spawn(async move |this, cx| {
                        let result = task.await;
                        this.update(cx, |this, cx| {
                            if this.key.as_ref() != Some(&k) {
                                return;
                            }
                            if let LoadState::Loaded(Content::Multi {
                                files,
                                files_loading,
                                ..
                            }) = &mut this.state
                            {
                                *files_loading = false;
                                match result {
                                    Ok(f) => *files = f,
                                    Err(e) => this.state = LoadState::Failed(e.to_string()),
                                }
                            }
                            this.rebuild_rows();
                            cx.notify();
                        })
                        .ok();
                    }));
                }
            }
        }
    }

    fn finish_load(
        &mut self,
        key: LoadKey,
        task: Task<git_core::Result<Content>>,
        cx: &mut Context<Self>,
    ) {
        self._load = Some(cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if this.key.as_ref() != Some(&key) {
                    return;
                }
                this.state = match result {
                    Ok(c) => LoadState::Loaded(c),
                    Err(e) => LoadState::Failed(match e.stderr() {
                        Some(s) if !s.trim().is_empty() => s.trim().to_string(),
                        _ => e.to_string(),
                    }),
                };
                this.rebuild_rows();
                cx.notify();
            })
            .ok();
        }));
    }

    fn load_signature(&mut self, oid: Oid, cx: &mut Context<Self>) {
        self.signature = SigState::Loading;
        let repo = self.repo.read(cx).repo().clone();
        let task = cx.background_spawn(async move { git_core::signature::verify_one(&repo, &oid) });
        self._sig_task = Some(cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.signature = match result {
                    Ok(sig) => SigState::Loaded(sig),
                    Err(e) => SigState::Failed(e.to_string()),
                };
                cx.notify();
            })
            .ok();
        }));
    }

    /// The "Signature" row's value, or `None` when checking is off.
    fn signature_value(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let muted = cx.theme().muted_foreground;
        let text = |t: String| {
            div()
                .text_xs()
                .text_color(muted)
                .child(t)
                .into_any_element()
        };
        Some(match &self.signature {
            SigState::Off => return None,
            SigState::Loading => text("Checking…".into()),
            SigState::Failed(e) => text(e.clone()),
            SigState::Loaded(None) => text("Not signed".into()),
            SigState::Loaded(Some(sig)) => {
                let level = sig.level();
                let tip = match &sig.raw {
                    Some(raw) if !raw.trim().is_empty() => {
                        format!("{}\n\n{}", sig.details(), raw.trim_end())
                    }
                    _ => sig.details(),
                };
                h_flex()
                    .id("signature")
                    .flex_1()
                    .min_w_0()
                    .gap_1p5()
                    .items_center()
                    .child(crate::signatures::badge(sig, cx))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_xs()
                            .text_color(cx.theme().foreground.opacity(0.85))
                            .child(format!(
                                "{}: {}",
                                crate::signatures::level_word(level),
                                sig.summary()
                            )),
                    )
                    .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                    .into_any_element()
            }
        })
    }

    fn load_contains(&mut self, cx: &mut Context<Self>) {
        let Some(LoadKey::Commit(oid)) = self.key.clone() else {
            return;
        };
        self.contains = Contains::Loading;
        let repo = self.repo.read(cx).repo().clone();
        let task = cx.background_spawn(async move { branches_containing(&repo, &oid) });
        self._contains_task = Some(cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.contains = match result {
                    Ok(b) => Contains::Loaded(b),
                    Err(e) => Contains::Failed(e.to_string()),
                };
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    /// Several contiguous commits: their combined diff (`base..newest`),
    /// of the selected file or of every file.
    fn range_source(&self) -> Option<DiffSource> {
        let LoadState::Loaded(Content::Multi { summary, files, .. }) = &self.state else {
            return None;
        };
        let to = summary.newest.clone().filter(|_| summary.contiguous)?;
        Some(DiffSource::Range {
            from: summary.base.clone(),
            to,
            path: self
                .multi_file
                .and_then(|i| files.get(i))
                .map(|f| f.path.clone()),
        })
    }

    fn sync_range_diff(&mut self, cx: &mut Context<Self>) {
        let source = self.range_source();
        self.diff.update(cx, |d, cx| d.set_source(source, cx));
    }

    /// File index of the selected file, if any.
    fn selected_file(&self, cx: &App) -> Option<usize> {
        self.selected_file_in(self.repo.read(cx).selection())
    }

    /// [`Self::selected_file`] for a caller that holds the repo view (it
    /// can't be read while it is being updated).
    fn selected_file_in(&self, sel: &crate::model::Selection) -> Option<usize> {
        if let LoadState::Loaded(Content::Multi { .. }) = &self.state {
            return self.multi_file;
        }
        let (_, path) = sel.file()?;
        self.files().iter().position(|f| f.path == path)
    }

    fn select_file(&mut self, ix: usize, cx: &mut Context<Self>) {
        if let LoadState::Loaded(Content::Multi { .. }) = &self.state {
            self.multi_file = Some(ix);
            self.sync_range_diff(cx);
            cx.notify();
            return;
        }
        let Some(path) = self.files().get(ix).map(|f| f.path.clone()) else {
            return;
        };
        self.repo.update(cx, |rv, cx| {
            if let Some(sel) = rv.selection().with_file(path, false) {
                rv.select(sel, cx);
            }
        });
    }

    pub(crate) fn step(&mut self, delta: isize, cx: &mut Context<Self>) {
        let current = self.selected_file(cx);
        if let Some((row, file)) = step_file(&self.rows, current, delta) {
            self.select_file(file, cx);
            self.scroll.scroll_to_item(row, ScrollStrategy::Center);
        }
    }

    fn on_key(&mut self, ev: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let m = &ev.keystroke.modifiers;
        if m.control || m.alt || m.platform || m.shift {
            return;
        }
        match ev.keystroke.key.as_str() {
            "up" => self.step(-1, cx),
            "down" => self.step(1, cx),
            "escape" => {
                if let LoadState::Loaded(Content::Commit { .. }) = &self.state {
                    self.repo.update(cx, |rv, cx| {
                        let sel = rv.selection().without_file();
                        rv.select(sel, cx);
                    });
                }
            }
            _ => return,
        }
        cx.stop_propagation();
    }

    fn file_target(&self, ix: usize) -> Option<FileTarget> {
        let f = self.files().get(ix)?;
        match (&self.state, &self.key) {
            (
                LoadState::Loaded(Content::Commit {
                    stash: Some(s),
                    header,
                    ..
                }),
                _,
            ) => Some(FileTarget::stash(s.index, &header.oid, f)),
            (LoadState::Loaded(Content::Commit { header, .. }), _) => {
                Some(FileTarget::commit(&header.oid, f))
            }
            (LoadState::Loaded(Content::Multi { summary, .. }), _) => {
                summary.newest.as_ref().map(|o| FileTarget::commit(o, f))
            }
            _ => None,
        }
    }

    // ------------------------------------------------- expanded / popped out

    /// The pane's diff (also shown in the centre when expanded).
    pub(crate) fn diff(&self) -> &Entity<DiffView> {
        &self.diff
    }

    /// False for several commits that aren't one chain (no combined diff).
    pub(crate) fn has_diff(&self) -> bool {
        !matches!(
            &self.state,
            LoadState::Loaded(Content::Multi { summary, .. }) if !summary.contiguous
        )
    }

    /// The selected file's place among the listed files and their count
    /// (`(0, n)` when none is selected).
    pub(crate) fn file_position(&self, sel: &crate::model::Selection) -> (usize, usize) {
        let listed: Vec<usize> = self
            .rows
            .iter()
            .filter_map(|r| match r.kind {
                FileRowKind::File(ix) => Some(ix),
                FileRowKind::Dir { .. } => None,
            })
            .collect();
        let current = self.selected_file_in(sel);
        let at = current
            .and_then(|c| listed.iter().position(|&ix| ix == c))
            .map_or(0, |p| p + 1);
        (at, listed.len())
    }

    /// What is shown, in a few words: "a1b2c3d Fix the build",
    /// "stash@{0} WIP on main", "a1b2c3d..e4f5a6b (3 commits)".
    pub(crate) fn context_label(&self) -> Option<(String, String)> {
        match &self.state {
            LoadState::Loaded(Content::Commit {
                header,
                stash: Some(s),
                ..
            }) => Some((format!("stash@{{{}}}", s.index), header.subject.clone())),
            LoadState::Loaded(Content::Commit { header, .. }) => {
                Some((header.oid.short().to_string(), header.subject.clone()))
            }
            LoadState::Loaded(Content::Multi { summary, .. }) => {
                Some((summary.range_label(), format!("{} commits", summary.count)))
            }
            _ => None,
        }
    }

    /// The diff of `path` (`None`: every file) in what is shown.
    fn source_for(&self, path: Option<String>) -> Option<DiffSource> {
        match &self.state {
            LoadState::Loaded(Content::Commit { stash: Some(s), .. }) => Some(DiffSource::Stash {
                index: s.index,
                path,
            }),
            LoadState::Loaded(Content::Commit { header, .. }) => Some(DiffSource::Commit {
                oid: header.oid.clone(),
                path,
            }),
            LoadState::Loaded(Content::Multi { summary, .. }) => {
                let to = summary.newest.clone().filter(|_| summary.contiguous)?;
                Some(DiffSource::Range {
                    from: summary.base.clone(),
                    to,
                    path,
                })
            }
            _ => None,
        }
    }

    /// What a popped-out diff window shows: every file of what is shown
    /// here, with the selected one open.
    pub(crate) fn snapshot(
        &self,
        sel: &crate::model::Selection,
    ) -> Option<crate::diff_focus::Snapshot> {
        let whole = self.source_for(None)?;
        let selected_path = self
            .selected_file_in(sel)
            .and_then(|ix| self.files().get(ix))
            .map(|f| f.path.clone());
        let (files, sources): (Vec<FileEntry>, Vec<DiffSource>) = self
            .files()
            .iter()
            .filter_map(|f| Some((f.clone(), self.source_for(Some(f.path.clone()))?)))
            .unzip();
        let selected = selected_path.and_then(|p| files.iter().position(|f| f.path == p));
        let (id, subject) = self.context_label().unwrap_or_default();
        Some(crate::diff_focus::Snapshot {
            context_id: id,
            context_subject: subject,
            files,
            sources,
            whole: Some(whole),
            selected,
        })
    }

    // ------------------------------------------------------------- render

    fn render_header(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        match &self.state {
            LoadState::Idle => div().into_any_element(),
            LoadState::Loading => div()
                .p_3()
                .text_sm()
                .text_color(muted)
                .child("Loading…")
                .into_any_element(),
            LoadState::Failed(e) => div()
                .p_3()
                .text_sm()
                .text_color(theme::conflict(cx))
                .child(format!("Could not load: {e}"))
                .into_any_element(),
            LoadState::Loaded(Content::Commit { header, stash, .. }) => {
                self.render_commit_header(header, stash.as_ref(), cx)
            }
            LoadState::Loaded(Content::Multi {
                summary,
                files_loading,
                ..
            }) => self.render_multi_header(summary, *files_loading, cx),
        }
    }

    fn render_commit_header(
        &self,
        h: &HeaderModel,
        stash: Option<&StashInfo>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let mono = theme.mono_font_family.clone();
        let link = theme::accent(cx);
        let fg = theme.foreground;
        let (lane, refs) = {
            let model = self.repo.read(cx).model();
            let lane = model
                .commit_row(&h.oid)
                .and_then(|r| model.graph.rows.get(r))
                .map_or(0, |g| g.color);
            let refs = model
                .commit(&h.oid)
                .map(|c| ref_pills(&c.refs))
                .unwrap_or_default();
            (lane, refs)
        };
        let lane = theme::lane(lane, cx);

        let kv = |label: &str, cx: &App| {
            h_flex()
                .min_h(px(22.))
                .gap_2()
                .items_center()
                .child(crate::ui::graph_kv_label(label.to_string(), cx))
        };
        let date_value = |t: &TimeLabel| {
            h_flex()
                .min_w_0()
                .gap_1p5()
                .text_xs()
                .child(div().flex_none().text_color(fg).child(t.relative.clone()))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_color(muted)
                        .child(t.absolute.clone()),
                )
        };

        let mut col = v_flex().gap_3().px(theme::PAD_X).pt_3().pb_3();

        if let Some(s) = stash {
            col = col.child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(crate::ui::graph_ref_chip(
                        IconName::Archive,
                        format!("stash@{{{}}}", s.index),
                        lane,
                        crate::ui::GraphChipFill::Neutral,
                        true,
                        cx,
                    ))
                    .when_some(s.branch.clone(), |d, b| {
                        d.child(div().text_xs().text_color(muted).child(format!("on {b}")))
                    }),
            );
        }
        // Summary: wraps, semibold.
        col = col.child(
            div()
                .text_base()
                .line_height(px(22.))
                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                .text_color(fg)
                .child(h.subject.clone()),
        );
        // Author: avatar, name, email, relative date.
        let authored_abs = h.authored.absolute.clone();
        col = col.child(
            h_flex()
                .gap_2p5()
                .items_center()
                .child(crate::ui::graph_avatar(
                    h.author.initials.clone(),
                    h.author.slot,
                    px(32.),
                    cx,
                ))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .child(
                            div()
                                .text_sm()
                                .font_weight(gpui_kit::FontWeight::MEDIUM)
                                .truncate()
                                .child(h.author.name.clone()),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(muted)
                                .truncate()
                                .child(h.author.email.clone()),
                        ),
                )
                .child(
                    v_flex()
                        .id("authored")
                        .flex_none()
                        .items_end()
                        .text_xs()
                        .child(div().text_color(fg).child(h.authored.relative.clone()))
                        .child(
                            div()
                                .text_color(muted)
                                .child(short_date(&h.authored.absolute)),
                        )
                        .tooltip(move |window, cx| {
                            Tooltip::new(format!("Authored {authored_abs}")).build(window, cx)
                        }),
                ),
        );
        if let Some(s) = stash {
            let index = s.index;
            col = col.child(
                h_flex()
                    .gap_1()
                    .flex_wrap()
                    .child(
                        self.stash_button("stash-apply", "Apply", index, StashOp::Apply, cx)
                            .icon(IconName::ArchiveRestore)
                            .primary(),
                    )
                    .child(
                        self.stash_button("stash-pop", "Pop", index, StashOp::Pop, cx)
                            .outline(),
                    )
                    .child(
                        self.stash_button("stash-branch", "Branch…", index, StashOp::Branch, cx)
                            .icon(IconName::GitBranchPlus)
                            .outline(),
                    )
                    .child(
                        self.stash_button("stash-drop", "Drop…", index, StashOp::Drop, cx)
                            .ghost(),
                    ),
            );
        }

        // Key / value grid.
        let mut grid = v_flex()
            .gap_0p5()
            .pt_2()
            .border_t_1()
            .border_color(theme::hairline(cx));
        if let Some(c) = &h.committer {
            grid = grid.child(
                kv("Committer", cx)
                    .child(crate::ui::graph_avatar(
                        c.initials.clone(),
                        c.slot,
                        px(18.),
                        cx,
                    ))
                    .child(div().text_xs().flex_none().child(c.name.clone()))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_xs()
                            .text_color(muted)
                            .child(c.email.clone()),
                    ),
            );
        }
        if let Some(t) = &h.committed {
            grid = grid.child(kv("Committed", cx).child(date_value(t)));
        }

        // SHA + copy.
        let sha = h.oid.to_string();
        grid = grid.child(
            kv(if stash.is_some() { "Stash" } else { "Commit" }, cx)
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_xs()
                        .font_family(mono.clone())
                        .text_color(fg)
                        .child(sha.clone()),
                )
                .child(
                    Button::new("copy-sha")
                        .icon(IconName::Copy)
                        .xsmall()
                        .ghost()
                        .tooltip("Copy SHA")
                        .on_click(move |_, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(sha.clone()))
                        }),
                ),
        );

        // Parents.
        if !h.parents.is_empty() {
            let repo = self.repo.clone();
            grid = grid.child(
                kv(
                    if h.parents.len() > 1 {
                        "Parents"
                    } else {
                        "Parent"
                    },
                    cx,
                )
                .children(h.parents.iter().enumerate().map(|(i, p)| {
                    let repo = repo.clone();
                    let oid = p.clone();
                    h_flex()
                        .id(("parent", i))
                        .gap_1()
                        .items_center()
                        .text_xs()
                        .font_family(mono.clone())
                        .text_color(link)
                        .cursor_pointer()
                        .hover(|s| s.underline())
                        .child(Icon::new(IconName::GitCommitHorizontal).size(px(12.)))
                        .child(p.short().to_string())
                        .tooltip(|window, cx| Tooltip::new("Show this commit").build(window, cx))
                        .on_click(move |_, _, cx| {
                            let oid = oid.clone();
                            repo.update(cx, |rv, cx| rv.reveal(oid, cx));
                        })
                })),
            );
        }

        // Refs pointing here.
        let on_branch = refs
            .iter()
            .any(|r| r.kind == RefKind::LocalBranch && r.is_head);
        let refs: Vec<&RefPill> = refs
            .iter()
            .filter(|r| !(on_branch && r.kind == RefKind::Head))
            .collect();
        if !refs.is_empty() {
            grid = grid.child(
                kv("Refs", cx).py_0p5().child(
                    h_flex()
                        .flex_1()
                        .min_w_0()
                        .gap_1()
                        .flex_wrap()
                        .children(refs.iter().map(|r| ref_pill(r, lane, cx))),
                ),
            );
        }

        if stash.is_none()
            && let Some(value) = self.signature_value(cx)
        {
            grid = grid.child(kv("Signature", cx).py_0p5().child(value));
        }

        // Contained in (lazy).
        if stash.is_none() {
            let value: AnyElement = match &self.contains {
                Contains::NotLoaded => Button::new("contains")
                    .label("Show Branches")
                    .icon(IconName::GitBranch)
                    .xsmall()
                    .outline()
                    .tooltip("Find the branches that contain this commit")
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.load_contains(cx)))
                    .into_any_element(),
                Contains::Loading => div()
                    .text_xs()
                    .text_color(muted)
                    .child("Searching…")
                    .into_any_element(),
                Contains::Failed(e) => div()
                    .text_xs()
                    .text_color(theme::conflict(cx))
                    .child(e.clone())
                    .into_any_element(),
                Contains::Loaded(b) if b.is_empty() => div()
                    .text_xs()
                    .text_color(muted)
                    .child("Not on any branch")
                    .into_any_element(),
                Contains::Loaded(b) => h_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_1()
                    .flex_wrap()
                    .children(b.iter().map(|name| {
                        let kind = if name.contains('/') && !self.is_local_branch(name, cx) {
                            RefKind::RemoteBranch
                        } else {
                            RefKind::LocalBranch
                        };
                        ref_pill(
                            &RefPill {
                                kind,
                                name: name.clone(),
                                is_head: false,
                            },
                            lane,
                            cx,
                        )
                    }))
                    .into_any_element(),
            };
            grid = grid.child(kv("Branches", cx).py_0p5().child(value));
        }
        col = col.child(grid);

        // Body last: a long message scrolls without pushing the author, SHA
        // and parents out of view.
        if !h.body.trim().is_empty() {
            col = col.child(
                div()
                    .pt_2()
                    .border_t_1()
                    .border_color(theme::hairline(cx))
                    .text_sm()
                    .text_color(fg.opacity(0.9))
                    .child(
                        TextView::markdown(
                            SharedString::from(format!("body-{}", h.oid)),
                            h.body_markdown.clone(),
                        )
                        .selectable(true),
                    ),
            );
        }

        col.into_any_element()
    }

    fn is_local_branch(&self, name: &str, cx: &App) -> bool {
        self.repo
            .read(cx)
            .model()
            .refs
            .as_ref()
            .is_some_and(|r| r.branches.iter().any(|b| b.name == name))
    }

    fn stash_button(
        &self,
        id: &'static str,
        label: &'static str,
        index: usize,
        op: StashOp,
        cx: &mut Context<Self>,
    ) -> Button {
        let repo = self.repo.clone();
        let busy = !self.repo.read(cx).running_ops().is_empty();
        let b = Button::new(id).label(label).small().disabled(busy);
        let b = if op == StashOp::Drop { b.outline() } else { b };
        b.on_click(move |_, window, cx| stash_op(repo.clone(), index, op, window, cx))
    }

    fn render_multi_header(
        &self,
        s: &MultiSummary,
        loading: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let mono = theme.mono_font_family.clone();
        let mut col = v_flex().gap_2().px(theme::PAD_X).py_3().child(
            div()
                .text_base()
                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                .child(format!("{} commits selected", s.count)),
        );
        let range = s.range_label();
        if !range.is_empty() {
            col = col.child(
                h_flex()
                    .gap_2()
                    .text_xs()
                    .child(crate::ui::graph_kv_label("Range", cx))
                    .child(div().font_family(mono).child(range)),
            );
        }
        if let Some((from, to)) = s.time_span {
            let now = now_secs();
            col = col.child(
                h_flex()
                    .gap_2()
                    .text_xs()
                    .child(crate::ui::graph_kv_label("Dates", cx))
                    .child(format!("{} – {}", when(from, now), when(to, now))),
            );
        }
        col = col.child(
            h_flex()
                .gap_2()
                .flex_wrap()
                .text_xs()
                .child(crate::ui::graph_kv_label("Authors", cx))
                .children(s.authors.iter().map(|(name, n)| {
                    div().child(if *n == 1 {
                        name.clone()
                    } else {
                        format!("{name} ({n})")
                    })
                })),
        );
        let note = if loading {
            Some("Loading combined changes…".to_string())
        } else if !s.contiguous {
            Some("The commits are not one continuous line of history, so no combined file list is shown.".to_string())
        } else {
            None
        };
        if s.missing > 0 {
            col = col.child(div().text_xs().text_color(muted).child(format!(
                "{} selected commit(s) are not in the loaded history.",
                s.missing
            )));
        }
        col.when_some(note, |d, n| {
            d.child(div().text_xs().text_color(muted).child(n))
        })
        .into_any_element()
    }

    fn render_file_row(
        &self,
        row_ix: usize,
        selected: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(row) = self.rows.get(row_ix) else {
            return div().into_any_element();
        };
        // Files fade their selection and hover; folders only hover.
        let fade = {
            let (active, hover) = (cx.theme().list_active, cx.theme().list_hover);
            let (key, sel) = match &row.kind {
                FileRowKind::File(ix) => (("file-row-bg", *ix), selected == Some(*ix)),
                FileRowKind::Dir { .. } => (("dir-row-bg", row_ix), false),
            };
            crate::motion::fade(key, sel.then_some(active), (!sel).then_some(hover), window, cx)
        };
        let theme = cx.theme();
        let indent = theme::PAD_X + px(row.depth as f32 * TREE_INDENT);
        let muted = theme.muted_foreground;
        match &row.kind {
            FileRowKind::Dir {
                path,
                label,
                collapsed,
                files,
            } => {
                let p = path.clone();
                fade.apply(
                    h_flex()
                        .id(("dir-row", row_ix))
                        .role(gpui_kit::Role::TreeItem)
                        .aria_label(format!("Folder {label}, {files} files"))
                        .aria_level(row.depth + 1)
                        .aria_expanded(!*collapsed),
                )
                    .w_full()
                    .h(px(FILE_ROW_HEIGHT))
                    .pl(indent)
                    .pr(theme::PAD_X)
                    .gap_1p5()
                    .items_center()
                    .text_sm()
                    .text_color(muted)
                    .child(
                        Icon::new(if *collapsed {
                            IconName::ChevronRight
                        } else {
                            IconName::ChevronDown
                        })
                        .size(px(14.))
                        .flex_none(),
                    )
                    .child(Icon::new(IconName::Folder).size(px(14.)).flex_none())
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(theme.foreground)
                            .child(label.clone()),
                    )
                    .child(crate::ui::chip(files.to_string(), cx).flex_none())
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        if !this.collapsed.remove(&p) {
                            this.collapsed.insert(p.clone());
                        }
                        this.rebuild_rows();
                        cx.notify();
                    }))
                    .into_any_element()
            }
            FileRowKind::File(ix) => {
                let ix = *ix;
                let Some(f) = self.files().get(ix) else {
                    return div().into_any_element();
                };
                let is_sel = selected == Some(ix);
                let color = theme::change_status(f.status, cx);
                let name = f.file_name().to_string();
                // List mode: the folder follows the name, muted.
                let dir = (!self.tree)
                    .then(|| parent_dir(&f.path).to_string())
                    .filter(|d| !d.is_empty());
                let rename = f.old_path.as_ref().map(|o| format!("← {o}"));
                let (added, removed) = (theme::added(cx), theme::removed(cx));
                let target = self.file_target(ix);
                let repo = self.repo.clone();
                fade.apply(
                    h_flex()
                        .id(("file-row", ix))
                        .role(gpui_kit::Role::TreeItem)
                        .aria_label(f.a11y_label())
                        .aria_level(row.depth + 1)
                        .aria_selected(is_sel),
                )
                    .relative()
                    .w_full()
                    .h(px(FILE_ROW_HEIGHT))
                    .pl(indent)
                    .pr(theme::PAD_X)
                    .gap_2()
                    .items_center()
                    .text_sm()
                    .when(is_sel, |d| d.child(crate::ui::graph_selection_bar(cx)))
                    .child(
                        div()
                            .w(px(18.))
                            .h(px(18.))
                            .flex_none()
                            .rounded(px(4.))
                            .bg(color.opacity(0.14))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_xs()
                            .font_weight(gpui_kit::FontWeight::BOLD)
                            .text_color(color)
                            .child(f.status.letter().to_string()),
                    )
                    .child(
                        h_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_1p5()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .child(
                                div()
                                    .flex_none()
                                    .max_w_full()
                                    .truncate()
                                    .when(f.is_deleted(), |d| d.line_through())
                                    .child(name),
                            )
                            .when_some(dir, |d, dir| {
                                d.child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .text_xs()
                                        .text_color(muted)
                                        .child(dir),
                                )
                            })
                            .when_some(rename, |d, r| {
                                d.child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .text_xs()
                                        .text_color(muted)
                                        .child(r),
                                )
                            })
                            .when(f.untracked, |d| {
                                d.child(crate::ui::chip("untracked", cx).flex_none())
                            }),
                    )
                    .child(
                        h_flex()
                            .flex_none()
                            .gap_1()
                            .justify_end()
                            .text_xs()
                            .font_family(theme.mono_font_family.clone())
                            .when(f.binary, |d| d.text_color(muted).child("binary"))
                            .when(!f.binary && (f.additions > 0 || f.deletions > 0), |d| {
                                d.child(
                                    div()
                                        .min_w(px(30.))
                                        .flex()
                                        .justify_end()
                                        .text_color(if f.additions > 0 { added } else { muted })
                                        .child(format!("+{}", f.additions)),
                                )
                                .child(
                                    div()
                                        .min_w(px(30.))
                                        .flex()
                                        .justify_end()
                                        .text_color(if f.deletions > 0 { removed } else { muted })
                                        .child(format!("−{}", f.deletions)),
                                )
                            }),
                    )
                    .on_click(cx.listener(move |this, ev: &ClickEvent, window, cx| {
                        window.focus(&this.focus, cx);
                        this.select_file(ix, cx);
                        // Double click: read it at full size in the centre.
                        if ev.click_count() == 2 {
                            let repo = this.repo.clone();
                            window.defer(cx, move |window, cx| {
                                repo.update(cx, |rv, cx| rv.set_diff_expanded(true, window, cx));
                            });
                        }
                    }))
                    .test_support()
                    .context_menu(move |menu, _, _| match &target {
                        Some(t) => file_menu(menu, &repo, t),
                        None => menu,
                    })
                    .into_any_element()
            }
        }
    }

    fn render_files(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let count = self.files().len();
        let shown = self
            .rows
            .iter()
            .filter(|r| matches!(r.kind, FileRowKind::File(_)))
            .count();
        let label = if shown == count {
            count.to_string()
        } else {
            format!("{shown} of {count}")
        };
        let (adds, dels) = self.files().iter().fold((0u64, 0u64), |(a, d), f| {
            (a + f.additions as u64, d + f.deletions as u64)
        });
        let mode = ButtonGroup::new("files-mode")
            .outline()
            .xsmall()
            .child(
                Button::new("files-list")
                    .icon(IconName::Rows2)
                    .tooltip("List")
                    .selected(!self.tree),
            )
            .child(
                Button::new("files-tree")
                    .icon(IconName::ListTree)
                    .tooltip("Tree")
                    .selected(self.tree),
            )
            .on_click(cx.listener(|this, on: &Vec<usize>, _, cx| {
                this.tree = on.contains(&1);
                this.rebuild_rows();
                cx.notify();
            }));
        let title = h_flex()
            .h(px(32.))
            .flex_none()
            .px(theme::PAD_X)
            .gap_2()
            .items_center()
            .border_t_1()
            .border_color(theme::hairline(cx))
            .child(
                div()
                    .text_xs()
                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                    .text_color(theme.foreground)
                    .child("Changed files"),
            )
            .child(crate::ui::chip(label, cx))
            .when(adds + dels > 0, |d| {
                d.child(
                    h_flex()
                        .gap_1()
                        .text_xs()
                        .font_family(theme.mono_font_family.clone())
                        .child(div().text_color(theme::added(cx)).child(format!("+{adds}")))
                        .child(
                            div()
                                .text_color(theme::removed(cx))
                                .child(format!("−{dels}")),
                        ),
                )
            })
            .child(div().flex_1())
            .child(mode);
        let filter = div().flex_none().px(theme::PAD_X).pb_1p5().child(
            Input::new(&self.filter).aria_label("Filter changed files")
                .small()
                .cleanable(true)
                .prefix(Icon::new(IconName::Search).size(px(14.)).text_color(muted)),
        );
        let rows = self.rows.len();
        let list = if rows == 0 {
            div()
                .px(theme::PAD_X)
                .py_3()
                .text_sm()
                .text_color(muted)
                .child(if count == 0 {
                    "No changed files"
                } else {
                    "No files match the filter"
                })
                .into_any_element()
        } else {
            let selected = self.selected_file(cx);
            uniform_list(
                "commit-files",
                rows,
                cx.processor(move |this, range: Range<usize>, window, cx| {
                    range
                        .map(|ix| this.render_file_row(ix, selected, window, cx))
                        .collect::<Vec<_>>()
                }),
            )
            .size_full()
            .track_scroll(&self.scroll)
            .into_any_element()
        };
        v_flex()
            .size_full()
            .child(title)
            .when(count > 1, |d| d.child(filter))
            .child(
                div()
                    .id("commit-files-box")
                    .role(gpui_kit::Role::Tree)
                    .aria_label("Changed files")
                    .flex_1()
                    .min_h_0()
                    .pb_1()
                    .track_focus(&self.focus)
                    .on_key_down(cx.listener(Self::on_key))
                    .child(list),
            )
            .into_any_element()
    }
}

fn ref_pill(r: &RefPill, lane: Hsla, cx: &App) -> AnyElement {
    use crate::ui::GraphChipFill as Fill;
    let (icon, fill, dashed) = match r.kind {
        RefKind::Head => (IconName::CircleDot, Fill::Solid, false),
        RefKind::LocalBranch if r.is_head => (IconName::GitBranch, Fill::Solid, false),
        RefKind::LocalBranch => (IconName::GitBranch, Fill::Lane, false),
        RefKind::RemoteBranch => (IconName::Cloud, Fill::Lane, true),
        RefKind::Tag => (IconName::Tag, Fill::Neutral, false),
        RefKind::Stash => (IconName::Archive, Fill::Neutral, true),
    };
    crate::ui::graph_ref_chip(icon, r.name.clone(), lane, fill, dashed, cx).into_any_element()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StashOp {
    Apply,
    Pop,
    Drop,
    Branch,
}

fn stash_op(repo: Entity<RepoView>, index: usize, op: StashOp, window: &mut Window, cx: &mut App) {
    let name = format!("stash@{{{index}}}");
    match op {
        StashOp::Apply | StashOp::Pop => {
            let pop = op == StashOp::Pop;
            repo.update(cx, |rv, cx| {
                rv.run_git_op_outcome(
                    GitOp::undoable(format!("{} {name}", if pop { "Pop" } else { "Apply" })),
                    move |ctx| {
                        Ok(if pop {
                            git_core::stash::pop(&ctx.repo, index)?
                        } else {
                            git_core::stash::apply(&ctx.repo, index)?
                        })
                    },
                    window,
                    cx,
                )
                .detach();
            });
        }
        StashOp::Drop => dialogs::confirm(
            window,
            cx,
            format!("Drop {name}?"),
            crate::ui::keys("The stashed changes are deleted. You can undo this with Undo (⌘Z)."),
            "Drop",
            true,
            move |window, cx| {
                let name = name.clone();
                repo.update(cx, |rv, cx| {
                    rv.run_git_op(
                        GitOp::undoable(format!("Drop {name}")),
                        move |ctx| Ok(git_core::stash::drop(&ctx.repo, index)?),
                        window,
                        cx,
                    )
                    .detach();
                });
            },
        ),
        StashOp::Branch => dialogs::prompt(
            window,
            cx,
            format!("New branch from {name}"),
            vec![dialogs::Field::new("Branch name").placeholder("feature/name")],
            "Create Branch",
            move |values, window, cx| {
                let branch = values[0].clone();
                if branch.is_empty() {
                    return;
                }
                repo.update(cx, |rv, cx| {
                    rv.run_git_op_outcome(
                        GitOp::undoable(format!("Branch {branch} from stash")),
                        move |ctx| Ok(git_core::stash::stash_branch(&ctx.repo, index, &branch)?),
                        window,
                        cx,
                    )
                    .detach();
                });
            },
        ),
    }
}

impl CommitDetails {
    /// Fits the top half to the header and the file list, until the user
    /// drags the divider.
    fn fit_split(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.auto_split || !matches!(self.state, LoadState::Loaded(_)) {
            return;
        }
        let header = self.header_h.get().min(HEADER_MAX_H);
        let container = f32::from(self.split.read(cx).container_size());
        if header <= 0.0 || container <= 0.0 || self.split.read(cx).is_resizing() {
            return;
        }
        let rows = self.files().len();
        let key = (self.key.clone(), header.round() as i32, rows);
        if self.fitted.as_ref() == Some(&key) {
            return;
        }
        self.fitted = Some(key);
        let want = fit_top_height(header, rows, container);
        let current = self.split.read(cx).sizes().first().map(|s| f32::from(*s));
        if current.is_some_and(|c| (c - want).abs() <= 1.0) {
            self.fitted_size = current;
            return;
        }
        self.split
            .update(cx, |s, cx| s.resize_panel(0, px(want), window, cx));
        self.fitted_size = self.split.read(cx).sizes().first().map(|s| f32::from(*s));
    }
}

impl Render for CommitDetails {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.fit_split(window, cx);
        let header = self.render_header(cx);
        let files = self.render_files(cx);
        let theme = cx.theme();
        let side = theme::surface_side(cx);
        // Contiguous commits show their combined diff; others can't.
        let is_multi = matches!(
            &self.state,
            LoadState::Loaded(Content::Multi { summary, .. }) if !summary.contiguous
        );
        let expanded = self.repo.read(cx).diff_expanded();
        let bottom: AnyElement = if is_multi {
            crate::ui::empty_state(
                IconName::GitCompare,
                "No combined diff",
                Some("Select one commit, or several adjacent ones, to see a diff.".into()),
                cx,
            )
            .into_any_element()
        } else {
            self.diff.clone().into_any_element()
        };
        let measured = self.header_h.clone();
        let header_h = measured.get();
        let this = cx.entity().downgrade();
        let top = v_flex()
            .size_full()
            .bg(side)
            .child(
                div()
                    .id("commit-header")
                    .flex_none()
                    // The scroll container fills its max height, so give it
                    // the measured content height (capped) once known.
                    .map(|d| match header_h {
                        h if h > 0.0 => d.h(px(h.min(HEADER_MAX_H))),
                        _ => d.max_h(px(HEADER_MAX_H)),
                    })
                    .overflow_y_scrollbar()
                    .child(
                        div().relative().child(header).child(
                            gpui_kit::canvas(
                                move |bounds, _, cx| {
                                    let h = f32::from(bounds.size.height);
                                    if (measured.get() - h).abs() > 0.5 {
                                        measured.set(h);
                                        // Drawing ignores notifications:
                                        // re-render once this frame is done.
                                        let this = this.clone();
                                        cx.defer(move |cx| {
                                            this.update(cx, |_, cx| cx.notify()).ok();
                                        });
                                    }
                                },
                                |_, _, _, _| {},
                            )
                            .absolute()
                            .inset_0(),
                        ),
                    ),
            )
            .child(div().flex_1().min_h_0().child(files));
        if expanded {
            // The diff is in the centre: the header and files get the room.
            return v_flex()
                .size_full()
                .bg(theme.background)
                .child(div().flex_1().min_h_0().child(top))
                .child(crate::diff_focus::shown_in_center_bar(
                    self.repo.clone(),
                    cx,
                ))
                .into_any_element();
        }
        v_flex()
            .size_full()
            .bg(theme.background)
            .child(
                v_resizable("commit-details-split")
                    .with_state(&self.split)
                    .child(
                        resizable_panel()
                            .size(px(380.))
                            .size_range(px(140.)..gpui_kit::Pixels::MAX)
                            .child(top),
                    )
                    .child(
                        resizable_panel()
                            .size_range(px(120.)..gpui_kit::Pixels::MAX)
                            .child(bottom),
                    ),
            )
            .into_any_element()
    }
}

// ===========================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_a11y_label_reads_change_and_lines() {
        let f = FileEntry {
            path: "src/a.rs".into(),
            old_path: Some("src/b.rs".into()),
            status: ChangeStatus::Renamed(90),
            additions: 1,
            deletions: 2,
            binary: false,
            untracked: false,
        };
        assert_eq!(f.a11y_label(), "src/a.rs, renamed from src/b.rs, 1 line added, 2 removed");
    }
    use crate::testutil::TestRepo;
    use git_core::types::Signature;

    const DAY: i64 = 86_400;

    #[test]
    fn short_dates() {
        assert_eq!(short_date("2026-12-17 02:32 +00:00"), "2026-12-17 02:32");
        assert_eq!(short_date("2026-12-17 02:32:10 +0700"), "2026-12-17 02:32");
        assert_eq!(short_date("x"), "x");
    }

    #[test]
    fn parent_dirs() {
        assert_eq!(parent_dir("src/ui/main.rs"), "src/ui");
        assert_eq!(parent_dir("README.md"), "");
    }

    #[test]
    fn top_half_fits_content_but_leaves_the_diff_room() {
        // Small commit: everything fits, nothing wasted.
        let h = fit_top_height(200.0, 3, 900.0);
        assert!(h >= 200.0 + 3.0 * FILE_ROW_HEIGHT && h < 400.0, "{h}");
        // Many files: capped at 60% of the pane.
        assert_eq!(fit_top_height(200.0, 500, 900.0), 540.0);
        // More files never shrink it.
        assert!(fit_top_height(200.0, 6, 900.0) > fit_top_height(200.0, 5, 900.0));
        // Tiny pane: still a usable minimum.
        assert!(fit_top_height(200.0, 5, 200.0) >= 140.0);
    }

    #[test]
    fn relative_times() {
        let now = 1_000_000_000;
        let utc = chrono::Utc;
        // 2026-10-19 11:24 UTC, shown from later that year and from 2027.
        let t = 1_792_409_040;
        assert_eq!(short_date_in(t, t + 86_400, &utc), "Oct 19, 11:24");
        assert_eq!(short_date_in(t, t + 200 * 86_400, &utc), "Oct 19, 2026");
        assert_eq!(when(now - 60, now), "1 min ago");
        assert_eq!(relative_time(now, now), "just now");
        assert_eq!(relative_time(now + 30, now), "just now");
        assert_eq!(relative_time(now + 3600, now), "in the future");
        assert_eq!(relative_time(now - 60, now), "1 min ago");
        assert_eq!(relative_time(now - 5 * 60, now), "5 min ago");
        assert_eq!(relative_time(now - 3600, now), "1 hour ago");
        assert_eq!(relative_time(now - 5 * 3600, now), "5 hours ago");
        assert_eq!(relative_time(now - 26 * 3600, now), "yesterday");
        assert_eq!(relative_time(now - 3 * DAY, now), "3 days ago");
        // 6 days 23 hours is still 6 days, as in the graph's date column.
        assert_eq!(relative_time(now - 7 * DAY + 3600, now), "6 days ago");
        assert_eq!(relative_time(now - 8 * DAY, now), "8 days ago");
        assert_eq!(relative_time(now - 21 * DAY, now), "3 weeks ago");
        assert_eq!(relative_time(now - 90 * DAY, now), "3 months ago");
        assert_eq!(relative_time(now - 400 * DAY, now), "1 year ago");
        assert_eq!(relative_time(now - 3 * 365 * DAY, now), "3 years ago");
    }

    #[test]
    fn absolute_time_formats_with_offset() {
        let tz = chrono::FixedOffset::east_opt(7 * 3600).unwrap();
        // 2026-01-01T00:00:00Z
        assert_eq!(
            absolute_time_in(1_767_225_600, &tz),
            "2026-01-01 07:00 +07:00"
        );
        assert_eq!(
            absolute_time_in(1_767_225_600, &chrono::Utc),
            "2026-01-01 00:00 +00:00"
        );
    }

    #[test]
    fn initials_and_avatar_slots() {
        assert_eq!(initials("Ada Lovelace", "a@x"), "AL");
        assert_eq!(initials("Grace Brewster Murray Hopper", ""), "GH");
        assert_eq!(initials("linus", ""), "L");
        assert_eq!(initials("", "bob@example.com"), "B");
        assert_eq!(initials("", ""), "?");
        assert_eq!(initials("jean-luc picard", ""), "JP");
        assert_eq!(avatar_slot("A@x.com", "n"), avatar_slot("a@x.com", "other"));
        assert!(avatar_slot("someone@x", "") < theme::LANE_COUNT);
    }

    fn sig(name: &str, email: &str, time: i64) -> Signature {
        Signature {
            name: name.into(),
            email: email.into(),
            time,
        }
    }

    fn oid(c: char) -> Oid {
        Oid(c.to_string().repeat(40))
    }

    fn details(author: Signature, committer: Signature) -> CoreDetails {
        CoreDetails {
            oid: oid('a'),
            parents: vec![oid('b'), oid('c')],
            author,
            committer,
            message: "Subject\n\nBody line\nsee https://x.org/a.".into(),
            subject: "Subject".into(),
            body: "Body line\nsee https://x.org/a.".into(),
            files: Vec::new(),
        }
    }

    #[test]
    fn header_model_same_and_different_committer() {
        let now = 10 * DAY;
        let abs = |t: i64| format!("T{t}");
        let h = HeaderModel::build(
            &details(
                sig("Ada Lovelace", "ada@x", now - DAY * 3),
                sig("Ada Lovelace", "ada@x", now - DAY * 3),
            ),
            now,
            &abs,
        );
        assert_eq!(h.subject, "Subject");
        assert_eq!(h.author.initials, "AL");
        assert_eq!(h.authored.relative, "3 days ago");
        assert_eq!(h.authored.absolute, format!("T{}", now - 3 * DAY));
        assert!(h.committer.is_none());
        assert!(h.committed.is_none());
        assert_eq!(h.parents.len(), 2);
        assert_eq!(h.body_markdown, "Body line see <https://x.org/a>\\.");

        let h = HeaderModel::build(
            &details(
                sig("Ada", "ada@x", now - DAY * 3),
                sig("Bot", "bot@x", now - 60),
            ),
            now,
            &abs,
        );
        assert_eq!(h.committer.as_ref().unwrap().name, "Bot");
        assert_eq!(h.committed.as_ref().unwrap().relative, "1 min ago");

        // Same person, rebased later: only the date differs.
        let h = HeaderModel::build(&details(sig("A", "a@x", 1), sig("A", "a@x", 2)), now, &abs);
        assert!(h.committer.is_none());
        assert!(h.committed.is_some());
    }

    #[test]
    fn ref_pills_are_ordered() {
        let label = |kind, name: &str, is_head| RefLabel {
            kind,
            name: name.into(),
            full_name: name.into(),
            is_head,
        };
        let pills = ref_pills(&[
            label(RefKind::Tag, "v1", false),
            label(RefKind::RemoteBranch, "origin/main", false),
            label(RefKind::LocalBranch, "main", true),
            label(RefKind::Head, "HEAD", false),
            label(RefKind::LocalBranch, "dev", false),
        ]);
        let names: Vec<_> = pills.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["HEAD", "dev", "main", "origin/main", "v1"]);
        assert!(pills[2].is_head);
    }

    #[test]
    fn urls_are_found_and_trimmed() {
        let s =
            "see https://a.org/x(y) and (http://b.io/p). also xhttps://no and https://c.dev/q?a=1,";
        let found: Vec<&str> = find_urls(s).into_iter().map(|r| &s[r]).collect();
        assert_eq!(
            found,
            ["https://a.org/x(y)", "http://b.io/p", "https://c.dev/q?a=1"]
        );
        assert!(find_urls("https:// nothing").is_empty());
        assert!(find_urls("plain text").is_empty());
    }

    #[test]
    fn body_markdown_keeps_text_and_breaks() {
        let md = body_to_markdown("# not a heading\n* not a list\n\n    indented\nend");
        assert_eq!(
            md,
            "\\# not a heading\\\n\\* not a list\n\n\u{a0}\u{a0}\u{a0}\u{a0}indented\\\nend"
        );
        assert_eq!(body_to_markdown(""), "");
        assert_eq!(body_to_markdown("a_b <c>"), "a\\_b \\<c\\>");
    }

    #[test]
    fn body_markdown_reflows_hard_wrapped_prose() {
        let body = "Hope main took 0109, so the branch\nrenumbered its four\nmigrations.\n\nChanges:\n- one\n- two\n1. three\n\nCo-Authored-By: A <a@x>\nClaude-Session: s1\nFixes: #3";
        // Hard breaks shown as ⏎, escapes dropped.
        let plain = body_to_markdown(body)
            .replace("\\\n", "⏎")
            .replace('\\', "");
        assert_eq!(
            plain,
            "Hope main took 0109, so the branch renumbered its four migrations.\n\n\
             Changes:⏎- one⏎- two⏎1. three\n\n\
             Co-Authored-By: A <a@x>⏎Claude-Session: s1⏎Fixes: #3"
        );
        // A lowercase "key: value" inside prose is not a trailer.
        assert!(!keeps_line_break(
            "renumbered its four",
            "migrations: a -> b,"
        ));
        assert!(keeps_line_break("x", "Signed-off-by: B <b@x>"));
    }

    fn entry(path: &str, status: ChangeStatus) -> FileEntry {
        FileEntry {
            path: path.into(),
            old_path: None,
            status,
            additions: 1,
            deletions: 2,
            binary: false,
            untracked: false,
        }
    }

    fn sample_files() -> Vec<FileEntry> {
        let mut renamed = entry("src/ui/new_name.rs", ChangeStatus::Renamed(90));
        renamed.old_path = Some("src/old_name.rs".into());
        vec![
            entry("README.md", ChangeStatus::Modified),
            entry("src/main.rs", ChangeStatus::Modified),
            renamed,
            entry("src/ui/widgets/button.rs", ChangeStatus::Added),
            entry("docs/deep/nested/guide.md", ChangeStatus::Deleted),
        ]
    }

    #[test]
    fn filter_by_terms_and_old_path() {
        let files = sample_files();
        assert_eq!(filter_files(&files, ""), vec![0, 1, 2, 3, 4]);
        assert_eq!(filter_files(&files, "SRC rs"), vec![1, 2, 3]);
        assert_eq!(filter_files(&files, "old_name"), vec![2]);
        assert_eq!(filter_files(&files, "ui button"), vec![3]);
        assert!(filter_files(&files, "zzz").is_empty());
    }

    fn describe(rows: &[FileRow], files: &[FileEntry]) -> Vec<String> {
        rows.iter()
            .map(|r| {
                let pad = "  ".repeat(r.depth);
                match &r.kind {
                    FileRowKind::Dir {
                        label,
                        collapsed,
                        files,
                        ..
                    } => format!(
                        "{pad}{label}/ ({files}){}",
                        if *collapsed { " +" } else { "" }
                    ),
                    FileRowKind::File(i) => format!("{pad}{}", files[*i].file_name()),
                }
            })
            .collect()
    }

    #[test]
    fn tree_rows_compact_and_collapse() {
        let files = sample_files();
        let all = filter_files(&files, "");
        let rows = tree_rows(&files, &all, &HashSet::new());
        assert_eq!(
            describe(&rows, &files),
            [
                "docs/deep/nested/ (1)",
                "  guide.md",
                "src/ (3)",
                "  ui/ (2)",
                "    widgets/ (1)",
                "      button.rs",
                "    new_name.rs",
                "  main.rs",
                "README.md",
            ]
        );
        let collapsed: HashSet<String> = ["src/ui".to_string()].into();
        let rows = tree_rows(&files, &all, &collapsed);
        assert_eq!(
            describe(&rows, &files),
            [
                "docs/deep/nested/ (1)",
                "  guide.md",
                "src/ (3)",
                "  ui/ (2) +",
                "  main.rs",
                "README.md"
            ]
        );
        // Filtering prunes empty folders.
        let rows = tree_rows(&files, &filter_files(&files, "button"), &HashSet::new());
        assert_eq!(
            describe(&rows, &files),
            ["src/ui/widgets/ (1)", "  button.rs"]
        );
        assert_eq!(list_rows(&[3, 1]).len(), 2);
    }

    #[test]
    fn stepping_skips_folders() {
        let files = sample_files();
        let rows = tree_rows(&files, &filter_files(&files, ""), &HashSet::new());
        // Visual file order: guide(4), button(3), new_name(2), main(1), README(0).
        assert_eq!(step_file(&rows, None, 1), Some((1, 4)));
        assert_eq!(step_file(&rows, None, -1), Some((8, 0)));
        assert_eq!(step_file(&rows, Some(4), 1), Some((5, 3)));
        assert_eq!(step_file(&rows, Some(3), 1), Some((6, 2)));
        assert_eq!(
            step_file(&rows, Some(0), 1),
            Some((8, 0)),
            "clamped at the end"
        );
        assert_eq!(
            step_file(&rows, Some(4), -1),
            Some((1, 4)),
            "clamped at the start"
        );
        assert_eq!(step_file(&[], None, 1), None);
    }

    fn commit(c: char, parent: Option<char>, author: &str, time: i64) -> Commit {
        Commit {
            oid: oid(c),
            parents: parent.map(oid).into_iter().collect(),
            author: sig(author, "", time),
            committer: sig(author, "", time),
            subject: String::new(),
            refs: Vec::new(),
        }
    }

    #[test]
    fn multi_summary_contiguous_and_not() {
        // Graph order: d (row 0) -> c -> b -> a (root).
        let commits = [
            commit('d', Some('c'), "Ann", 40),
            commit('c', Some('b'), "Bob", 30),
            commit('b', Some('a'), "Ann", 20),
            commit('a', None, "Cid", 10),
        ];
        let lookup = |o: &Oid| {
            commits
                .iter()
                .position(|c| &c.oid == o)
                .map(|r| (r, &commits[r]))
        };

        let s = MultiSummary::build(&[oid('b'), oid('d'), oid('c')], lookup);
        assert_eq!(s.count, 3);
        assert!(s.contiguous);
        assert_eq!(s.newest, Some(oid('d')));
        assert_eq!(s.oldest, Some(oid('b')));
        assert_eq!(s.base, Some(oid('a')));
        assert_eq!(
            s.authors,
            vec![("Ann".to_string(), 2), ("Bob".to_string(), 1)]
        );
        assert_eq!(s.time_span, Some((20, 40)));
        assert_eq!(s.range_label(), "aaaaaaa..ddddddd");

        let s = MultiSummary::build(&[oid('d'), oid('b')], lookup);
        assert!(!s.contiguous);
        assert_eq!(s.base, None);
        assert_eq!(s.range_label(), "bbbbbbb … ddddddd");

        let s = MultiSummary::build(&[oid('a'), oid('b')], lookup);
        assert!(s.contiguous);
        assert_eq!(s.base, None, "range starts at the root");
        assert_eq!(s.range_label(), "aaaaaaa (root) … bbbbbbb");

        let s = MultiSummary::build(&[oid('a'), oid('z')], lookup);
        assert_eq!(s.missing, 1);
        assert!(!s.contiguous);
    }

    #[test]
    fn load_keys_from_selection() {
        let c = oid('a');
        assert_eq!(
            load_key(&Selection::Commit(c.clone())),
            Some(LoadKey::Commit(c.clone()))
        );
        let s = Selection::Stash {
            index: 1,
            oid: c.clone(),
        };
        let expect = Some(LoadKey::Stash {
            index: 1,
            oid: c.clone(),
        });
        assert_eq!(load_key(&s), expect);
        assert_eq!(load_key(&s.with_file("p", false).unwrap()), expect);
        assert_eq!(
            load_key(&Selection::Commits(vec![c.clone(), oid('b')])),
            Some(LoadKey::Multi(vec![c.clone(), oid('b')]))
        );
        assert_eq!(load_key(&Selection::WorkingCopy), None);
        assert_eq!(load_key(&Selection::None), None);
    }

    #[test]
    fn stash_messages() {
        assert_eq!(stash_message("On main: fix it"), "fix it");
        assert_eq!(
            stash_message("WIP on main: abc123 subject"),
            "WIP on main: abc123 subject"
        );
        assert_eq!(stash_message("custom"), "custom");
    }

    #[test]
    fn file_targets() {
        let f = entry("a.txt", ChangeStatus::Modified);
        let t = FileTarget::commit(&oid('a'), &f);
        assert_eq!(
            (t.rev.as_str(), t.rev_label.as_str(), t.exists),
            (oid('a').as_str(), "aaaaaaa", true)
        );
        let mut u = entry("new.txt", ChangeStatus::Added);
        u.untracked = true;
        let t = FileTarget::stash(2, &oid('b'), &u);
        assert_eq!(t.rev, format!("{}^3", oid('b')));
        assert_eq!(t.rev_label, "stash@{2}");
        assert!(!FileTarget::commit(&oid('a'), &entry("x", ChangeStatus::Deleted)).exists);
    }

    #[test]
    fn loads_commits_stashes_ranges_and_containing_branches() {
        let t = TestRepo::new();
        let c1 = Oid(t.commit("first", &[("a.txt", "1\n"), ("dir/b.txt", "b\n")]));
        t.git(&["mv", "a.txt", "renamed.txt"]);
        let c2 = Oid(t.commit("second\n\nwith body", &[("dir/b.txt", "b\nmore\n")]));
        t.git(&["branch", "side", c1.as_str()]);

        let (d, files) = load_commit(&t.repo, &c2).unwrap();
        assert_eq!(d.subject, "second");
        assert_eq!(d.body, "with body");
        let b = files.iter().find(|f| f.path == "dir/b.txt").unwrap();
        assert_eq!(
            (b.additions, b.deletions, b.status),
            (1, 0, ChangeStatus::Modified)
        );
        let r = files.iter().find(|f| f.path == "renamed.txt").unwrap();
        assert_eq!(r.old_path.as_deref(), Some("a.txt"));

        // Range from the root: both commits combined.
        let all = load_range(&t.repo, None, &c2).unwrap();
        let mut paths: Vec<_> = all.iter().map(|f| f.path.as_str()).collect();
        paths.sort();
        assert_eq!(paths, ["dir/b.txt", "renamed.txt"]);
        let one = load_range(&t.repo, Some(&c1), &c2).unwrap();
        assert_eq!(one.len(), 2);

        assert_eq!(branches_containing(&t.repo, &c1).unwrap(), ["main", "side"]);
        assert_eq!(branches_containing(&t.repo, &c2).unwrap(), ["main"]);

        // Stash with an untracked file.
        t.write("dir/b.txt", "changed\n");
        t.write("new.txt", "n\n");
        t.git(&["stash", "push", "-u", "-q", "-m", "wip"]);
        let (sd, sfiles) = load_stash(&t.repo, 0).unwrap();
        assert!(sd.subject.contains("wip"));
        let n = sfiles.iter().find(|f| f.path == "new.txt").unwrap();
        assert!(n.untracked);
        assert!(
            !sfiles
                .iter()
                .find(|f| f.path == "dir/b.txt")
                .unwrap()
                .untracked
        );

        // Checkout and save file versions.
        let stash_oid = t.repo.rev_parse("stash@{0}").unwrap().unwrap();
        let target = FileTarget::stash(0, &stash_oid, n);
        let dest = t.dir.path().join("saved.txt");
        save_file_version(&t.repo, &target.rev, &target.path, &dest).unwrap();
        assert_eq!(std::fs::read_to_string(&dest).unwrap(), "n\n");
        checkout_file_version(&t.repo, c1.as_str(), "dir/b.txt").unwrap();
        assert_eq!(t.read("dir/b.txt"), "b\n");
        checkout_file_version(&t.repo, c2.as_str(), "dir/b.txt").unwrap();
        assert_eq!(t.read("dir/b.txt"), "b\nmore\n");
        assert!(save_file_version(&t.repo, c2.as_str(), "a.txt", &dest).is_err());
    }
}
