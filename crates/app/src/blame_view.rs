//! Blame view and read-only file viewer, shown in a sheet that slides in
//! from the right over the repository tab.
//!
//! * Entry points: [`open`] (blame `path` at a revision, or the working copy
//!   with `rev: None`) and [`open_file`] (the file's content at a revision,
//!   with a toggle to switch to blame). Both can be called from any context
//!   menu or action handler (`&mut App` + window).
//! * Layout: a left gutter shows, on the first line of each run of lines
//!   from the same commit, author, relative date, short SHA and summary;
//!   runs alternate subtle backgrounds; a thin bar shows the age on a
//!   single-hue (blue) ramp: dark/saturated = recent, pale = old, safe for
//!   red-green colour blindness. Uncommitted lines say "Not committed yet".
//! * Interaction: hover a gutter entry for full commit info; click it to
//!   reveal the commit in the graph (closes the sheet); its context menu
//!   has "Blame Parent" (re-blame at the hunk's `previous` commit, with a
//!   Back button to return).
//! * Rows are a `uniform_list`: only visible lines are laid out.
//!
//! Pure, unit-tested parts: [`build_gutter`], [`hunk_label`],
//! [`age_bucket`], [`age_ramp`], [`hover_text`], [`expand_tabs`].

use std::ops::Range;

use git_core::Oid;
use git_core::blame::{Blame, BlameHunk};
use git_core::diff::BlobSpec;
use gpui_kit::component::button::{Button, ButtonGroup};
use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenuItem};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{
    ActiveTheme as _, Icon, Selectable as _, Sizable as _, WindowExt as _, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, AppContext as _, ClickEvent, ClipboardItem, Context, Entity, Hsla,
    InteractiveElement as _, IntoElement, ParentElement as _, Render, ScrollStrategy, SharedString,
    StatefulInteractiveElement as _, Styled as _, Task, UniformListScrollHandle, Window, div, hsla,
    px, relative, uniform_list,
};

use crate::commit_details::{absolute_time, now_secs, relative_time};
use crate::file_history;
use crate::icons::IconName;
use crate::repo_view::RepoView;

/// Number of age steps of the heat ramp.
pub const AGE_BUCKETS: usize = 8;
const ROW_HEIGHT: f32 = 20.;
const GUTTER_WIDTH: f32 = 380.;
/// Upper age bounds (days) of buckets 0..AGE_BUCKETS-1; older is the last.
const AGE_LIMITS_DAYS: [i64; AGE_BUCKETS - 1] = [1, 7, 30, 90, 180, 365, 730];
/// Lines longer than this are cut for display.
const MAX_LINE_CHARS: usize = 2000;

// ===========================================================================
// Pure model

/// One gutter row per file line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GutterRow {
    /// Index into `Blame::hunks`.
    pub hunk: usize,
    /// First line of a run of lines from the same commit: shows the label.
    pub first: bool,
    /// Alternating background per run.
    pub stripe: bool,
    /// Age bucket, 0 = newest.
    pub age: usize,
    pub uncommitted: bool,
}

/// Age bucket of a commit made at `time` (0 = within a day … 7 = over two years).
pub fn age_bucket(time: i64, now: i64) -> usize {
    let days = (now - time).max(0) / 86_400;
    AGE_LIMITS_DAYS
        .iter()
        .position(|&limit| days < limit)
        .unwrap_or(AGE_BUCKETS - 1)
}

/// Gutter rows for every line: runs of consecutive lines from the same
/// commit share one label and one background.
pub fn build_gutter(blame: &Blame, now: i64) -> Vec<GutterRow> {
    let mut out = Vec::with_capacity(blame.lines.len());
    let mut prev: Option<&Oid> = None;
    let mut stripe = true;
    for line in &blame.lines {
        let Some(h) = blame.hunks.get(line.hunk) else {
            continue;
        };
        let first = prev != Some(&h.oid);
        if first {
            stripe = !stripe;
        }
        prev = Some(&h.oid);
        out.push(GutterRow {
            hunk: line.hunk,
            first,
            stripe,
            age: if h.uncommitted {
                0
            } else {
                age_bucket(h.author.time, now)
            },
            uncommitted: h.uncommitted,
        });
    }
    out
}

/// What the gutter shows on the first line of a run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HunkLabel {
    pub author: String,
    pub when: String,
    pub sha: String,
    pub summary: String,
}

pub fn hunk_label(h: &BlameHunk, now: i64) -> HunkLabel {
    if h.uncommitted {
        return HunkLabel {
            author: "You".into(),
            when: String::new(),
            sha: String::new(),
            summary: "Not committed yet".into(),
        };
    }
    HunkLabel {
        author: h.author.name.clone(),
        when: crate::commit_details::when(h.author.time, now),
        sha: h.oid.short().to_string(),
        summary: h.summary.clone(),
    }
}

/// Full commit info for the hover card. `abs` formats absolute dates.
pub fn hover_text(h: &BlameHunk, now: i64, abs: &dyn Fn(i64) -> String) -> String {
    if h.uncommitted {
        return "Not committed yet\nThese lines differ from the last commit.".into();
    }
    let mut s = format!(
        "{}\n{} <{}>\nAuthored {} ({})",
        h.oid,
        h.author.name,
        h.author.email,
        relative_time(h.author.time, now),
        abs(h.author.time)
    );
    if h.committer.name != h.author.name || h.committer.email != h.author.email {
        s.push_str(&format!(
            "\nCommitted by {} <{}> {}",
            h.committer.name,
            h.committer.email,
            relative_time(h.committer.time, now)
        ));
    }
    s.push_str(&format!("\n\n{}", h.summary));
    if h.boundary {
        s.push_str("\n\n(boundary commit)");
    }
    s
}

/// Heat colour of an age bucket: one hue (blue, 210°), varying lightness
/// and saturation. Recent lines contrast most with the background.
pub fn age_ramp(bucket: usize, dark: bool) -> Hsla {
    let t = bucket.min(AGE_BUCKETS - 1) as f32 / (AGE_BUCKETS - 1) as f32;
    let (l0, l1) = if dark { (0.68, 0.30) } else { (0.38, 0.86) };
    let s = 0.85 - 0.45 * t;
    hsla(210. / 360., s, l0 + (l1 - l0) * t, 1.)
}

/// Up to two initials for an author avatar: first letters of the first and
/// last words ("Ploy Srisuk" → "PS", "mali" → "M").
pub fn initials(name: &str) -> String {
    let words: Vec<&str> = name.split_whitespace().collect();
    let first = |w: &str| {
        w.chars()
            .next()
            .map(|c| c.to_uppercase().collect::<String>())
    };
    match words.as_slice() {
        [] => "?".into(),
        [one] => first(one).unwrap_or_default(),
        [a, .., b] => format!(
            "{}{}",
            first(a).unwrap_or_default(),
            first(b).unwrap_or_default()
        ),
    }
}

/// A stable colour slot (graph lane palette) for an author: the same name
/// always gets the same colour, in every run.
pub fn avatar_slot(name: &str) -> usize {
    // FNV-1a: tiny, stable across runs and platforms (unlike `DefaultHasher`).
    let mut h: u32 = 0x811c_9dc5;
    for b in name.trim().to_lowercase().bytes() {
        h ^= b as u32;
        h = h.wrapping_mul(0x0100_0193);
    }
    h as usize % crate::theme::LANE_COUNT
}

/// Replaces tabs with spaces to the next multiple of `width`, and cuts very
/// long lines.
pub fn expand_tabs(line: &str, width: usize) -> String {
    let mut out = String::with_capacity(line.len());
    let mut col = 0;
    for c in line.chars() {
        if col >= MAX_LINE_CHARS {
            out.push('…');
            break;
        }
        if c == '\t' {
            let n = width - col % width;
            out.extend(std::iter::repeat_n(' ', n));
            col += n;
        } else {
            out.push(c);
            col += 1;
        }
    }
    out
}

/// Splits file bytes into display lines; `None` for binary content.
pub fn text_lines(bytes: &[u8]) -> Option<Vec<String>> {
    if bytes.iter().take(8000).any(|&b| b == 0) {
        return None;
    }
    let text = String::from_utf8_lossy(bytes);
    Some(
        text.lines()
            .map(|l| l.strip_suffix('\r').unwrap_or(l).to_string())
            .collect(),
    )
}

// ===========================================================================
// Opening

/// Opens the blame of `path` at `rev` (`None`: the working-copy file).
pub fn open(
    repo: Entity<RepoView>,
    path: String,
    rev: Option<String>,
    window: &mut Window,
    cx: &mut App,
) {
    let view = cx.new(|cx| BlameView::new(repo, path, rev, Mode::Blame, cx));
    show(view, "Blame", window, cx);
}

/// Opens `path` as it was at `rev`, read-only.
pub fn open_file(
    repo: Entity<RepoView>,
    path: String,
    rev: String,
    window: &mut Window,
    cx: &mut App,
) {
    let view = cx.new(|cx| BlameView::new(repo, path, Some(rev), Mode::Plain, cx));
    show(view, "File", window, cx);
}

fn show(view: Entity<BlameView>, title: &'static str, window: &mut Window, cx: &mut App) {
    window.open_sheet(cx, move |sheet, window, _| {
        // The sheet body scrolls; give the view a definite height so its own
        // virtual list does the scrolling.
        let h = (window.viewport_size().height - px(110.)).max(px(200.));
        sheet
            .size(relative(0.85))
            .title(title)
            .child(div().h(h).w_full().child(view.clone()))
    });
}

// ===========================================================================
// View

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Blame,
    Plain,
}

enum State {
    Loading,
    Failed(String),
    Binary,
    Blame { blame: Blame, rows: Vec<GutterRow> },
    Plain { lines: Vec<String> },
}

pub struct BlameView {
    repo: Entity<RepoView>,
    path: String,
    rev: Option<String>,
    mode: Mode,
    /// Where "Back" returns to after "Blame Parent": (path, rev, first line).
    back: Vec<(String, Option<String>, usize)>,
    state: State,
    scroll: UniformListScrollHandle,
    pending_line: Option<usize>,
    now: i64,
    _task: Option<Task<()>>,
}

impl BlameView {
    fn new(
        repo: Entity<RepoView>,
        path: String,
        rev: Option<String>,
        mode: Mode,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut this = Self {
            repo,
            path,
            rev,
            mode,
            back: Vec::new(),
            state: State::Loading,
            scroll: UniformListScrollHandle::new(),
            pending_line: None,
            now: now_secs(),
            _task: None,
        };
        this.load(cx);
        this
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        self.state = State::Loading;
        self.now = now_secs();
        let repo = self.repo.read(cx).repo().clone();
        let (path, rev, mode, now) = (self.path.clone(), self.rev.clone(), self.mode, self.now);
        let task = cx.background_spawn(async move {
            match mode {
                Mode::Blame => git_core::blame::blame(&repo, &path, rev.as_deref())
                    .map(|blame| {
                        let rows = build_gutter(&blame, now);
                        State::Blame { blame, rows }
                    })
                    .map_err(|e| core_error(&e)),
                Mode::Plain => {
                    let spec = match rev {
                        Some(r) => BlobSpec::Commit(Oid(r), path.clone()),
                        None => BlobSpec::Worktree(path.clone()),
                    };
                    match git_core::diff::read_blob(&repo, &spec) {
                        Ok(Some(bytes)) => Ok(match text_lines(&bytes) {
                            Some(lines) => State::Plain { lines },
                            None => State::Binary,
                        }),
                        Ok(None) => Err(format!("{path} does not exist at this revision")),
                        Err(e) => Err(core_error(&e)),
                    }
                }
            }
        });
        self._task = Some(cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.state = match result {
                    Ok(s) => s,
                    Err(e) => State::Failed(e),
                };
                if let Some(line) = this.pending_line.take() {
                    this.scroll.scroll_to_item(line, ScrollStrategy::Center);
                }
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    fn line_count(&self) -> usize {
        match &self.state {
            State::Blame { blame, .. } => blame.lines.len(),
            State::Plain { lines } => lines.len(),
            _ => 0,
        }
    }

    fn set_mode(&mut self, mode: Mode, cx: &mut Context<Self>) {
        if self.mode != mode {
            self.mode = mode;
            self.load(cx);
        }
    }

    /// Re-blames at the commit before the one that last changed `hunk`.
    fn blame_parent(&mut self, hunk: usize, line: usize, cx: &mut Context<Self>) {
        let State::Blame { blame, .. } = &self.state else {
            return;
        };
        let Some(h) = blame.hunks.get(hunk) else {
            return;
        };
        let Some(prev) = h.previous.clone() else {
            return;
        };
        let target = h.orig_start.saturating_sub(1) as usize + (line + 1 - h.final_start as usize);
        self.back.push((self.path.clone(), self.rev.clone(), line));
        self.path = prev.path;
        self.rev = Some(prev.oid.to_string());
        self.mode = Mode::Blame;
        self.pending_line = Some(target);
        self.load(cx);
    }

    fn go_back(&mut self, cx: &mut Context<Self>) {
        if let Some((path, rev, line)) = self.back.pop() {
            self.path = path;
            self.rev = rev;
            self.mode = Mode::Blame;
            self.pending_line = Some(line);
            self.load(cx);
        }
    }

    fn reveal(&self, oid: Oid, window: &mut Window, cx: &mut App) {
        window.close_sheet(cx);
        self.repo.update(cx, |rv, cx| rv.reveal(oid, cx));
    }

    fn render_line(&self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let dark = theme.is_dark();
        let muted = theme.muted_foreground;
        let border = theme.border;
        let mono = theme.mono_font_family.clone();
        let (text, gutter): (String, Option<AnyElement>) = match &self.state {
            State::Plain { lines } => (lines.get(ix).cloned().unwrap_or_default(), None),
            State::Blame { blame, rows } => {
                let text = blame
                    .lines
                    .get(ix)
                    .map(|l| l.content.clone())
                    .unwrap_or_default();
                let g = rows.get(ix).and_then(|row| {
                    let h = blame.hunks.get(row.hunk)?;
                    Some(self.render_gutter(ix, row, h, dark, cx))
                });
                (text, g)
            }
            _ => (String::new(), None),
        };
        h_flex()
            .h(px(ROW_HEIGHT))
            .w_full()
            .text_xs()
            .font_family(mono)
            .when_some(gutter, |d, g| d.child(g))
            .child(
                div()
                    .w(px(52.))
                    .h_full()
                    .flex_none()
                    .pr_2()
                    .text_right()
                    .text_color(muted.opacity(0.8))
                    .border_r_1()
                    .border_color(border.opacity(0.8))
                    .child((ix + 1).to_string()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .pl_3()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .child(expand_tabs(&text, 4)),
            )
            .into_any_element()
    }

    fn render_gutter(
        &self,
        ix: usize,
        row: &GutterRow,
        h: &BlameHunk,
        dark: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let stripe_bg = if row.stripe {
            theme.foreground.opacity(if dark { 0.06 } else { 0.035 })
        } else {
            gpui_kit::transparent_black()
        };
        let base = h_flex()
            .id(("gutter", ix))
            .w(px(GUTTER_WIDTH))
            .h_full()
            .flex_none()
            .gap_2()
            .pr_2()
            .bg(stripe_bg)
            .border_r_1()
            .border_color(theme.border)
            .font_family(theme.font_family.clone())
            .child(
                div()
                    .w(px(3.))
                    .h_full()
                    .flex_none()
                    .bg(age_ramp(row.age, dark)),
            );
        if !row.first {
            return base.into_any_element();
        }
        let label = hunk_label(h, self.now);
        let tip: SharedString = hover_text(h, self.now, &absolute_time).into();
        let oid = h.oid.clone();
        let uncommitted = h.uncommitted;
        let has_parent = h.previous.is_some();
        let hunk = row.hunk;
        let this = cx.entity().downgrade();
        let sha_full = h.oid.to_string();
        let (repo, path) = (self.repo.clone(), self.path.clone());
        let avatar = if uncommitted {
            div()
                .size(px(16.))
                .flex_none()
                .rounded_full()
                .border_1()
                .border_color(muted)
                .flex()
                .items_center()
                .justify_center()
                .child(Icon::new(IconName::Pencil).size(px(9.)).text_color(muted))
        } else {
            let bg = crate::theme::lane(avatar_slot(&h.author.name), cx);
            div()
                .size(px(16.))
                .flex_none()
                .rounded_full()
                .bg(bg)
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(8.))
                .font_weight(gpui_kit::FontWeight::BOLD)
                .text_color(if dark {
                    gpui_kit::black().opacity(0.85)
                } else {
                    gpui_kit::white()
                })
                .child(initials(&h.author.name))
        };
        base.cursor_pointer()
            .hover(|s| s.bg(theme.list_hover))
            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            .child(avatar)
            .child(div().w(px(100.)).flex_none().truncate().child(label.author))
            .child(
                div()
                    .w(px(74.))
                    .flex_none()
                    .truncate()
                    .text_color(muted)
                    .child(label.when),
            )
            .child(
                div()
                    .w(px(52.))
                    .flex_none()
                    .font_family(theme.mono_font_family.clone())
                    .text_color(muted)
                    .child(label.sha),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .when(uncommitted, |d| d.italic().text_color(muted))
                    .child(label.summary),
            )
            .when(!uncommitted, |d| {
                let this = this.clone();
                let oid = oid.clone();
                d.on_click(move |_: &ClickEvent, window, cx| {
                    let oid = oid.clone();
                    this.update(cx, |v, cx| v.reveal(oid, window, cx)).ok();
                })
            })
            .context_menu(move |menu, _, _| {
                let (t1, t2) = (this.clone(), this.clone());
                let o = oid.clone();
                let sha = sha_full.clone();
                let (r, p) = (repo.clone(), path.clone());
                menu.item(
                    PopupMenuItem::new("Reveal in Graph")
                        .disabled(uncommitted)
                        .on_click(move |_, window, cx| {
                            let o = o.clone();
                            t1.update(cx, |v, cx| v.reveal(o, window, cx)).ok();
                        }),
                )
                .item(
                    PopupMenuItem::new("Blame Parent")
                        .disabled(!has_parent)
                        .on_click(move |_, _, cx| {
                            t2.update(cx, |v, cx| v.blame_parent(hunk, ix, cx)).ok();
                        }),
                )
                .item(
                    PopupMenuItem::new("Copy SHA")
                        .disabled(uncommitted)
                        .on_click(move |_, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(sha.clone()))
                        }),
                )
                .separator()
                .item(
                    PopupMenuItem::new("Show File History").on_click(move |_, window, cx| {
                        file_history::open(r.clone(), p.clone(), window, cx)
                    }),
                )
            })
            .into_any_element()
    }
}

fn core_error(e: &git_core::Error) -> String {
    match e.stderr() {
        Some(s) if !s.trim().is_empty() => s.trim().to_string(),
        _ => e.to_string(),
    }
}

impl Render for BlameView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let at = match &self.rev {
            Some(r) => {
                let short = if r.len() >= 40 && r.chars().all(|c| c.is_ascii_hexdigit()) {
                    &r[..7]
                } else {
                    r.as_str()
                };
                format!("at {short}")
            }
            None => "in the working copy".into(),
        };
        let can_plain = self.rev.is_some();
        let (dir, name) = match self.path.rsplit_once('/') {
            Some((d, n)) => (Some(format!("{d}/")), n.to_string()),
            None => (None, self.path.clone()),
        };
        let dark = theme.is_dark();
        let toolbar = h_flex()
            .h(px(36.))
            .flex_none()
            .gap_2()
            .pb_1()
            .when(!self.back.is_empty(), |d| {
                d.child(
                    Button::new("blame-back")
                        .icon(IconName::ArrowLeft)
                        .label("Back")
                        .small()
                        .outline()
                        .tooltip("Return to the blame you came from")
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.go_back(cx))),
                )
            })
            .child(
                Icon::new(IconName::FileText)
                    .size(px(15.))
                    .text_color(muted)
                    .flex_none(),
            )
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_2()
                    .text_sm()
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .child(
                        h_flex()
                            .min_w_0()
                            .overflow_hidden()
                            .when_some(dir, |d, dir| {
                                d.child(div().min_w_0().truncate().text_color(muted).child(dir))
                            })
                            .child(
                                div()
                                    .flex_none()
                                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                    .child(name),
                            ),
                    )
                    .child(
                        div()
                            .flex_none()
                            .px_1p5()
                            .rounded(px(4.))
                            .bg(theme.secondary)
                            .text_xs()
                            .text_color(muted)
                            .child(at),
                    ),
            )
            .when(self.mode == Mode::Blame, |d| {
                // Legend for the age bar: words at both ends, so the ramp
                // isn't the only cue (each run also shows its date).
                d.child(
                    h_flex()
                        .flex_none()
                        .gap_1()
                        .mr_2()
                        .text_xs()
                        .text_color(muted)
                        .child("Newer")
                        .child(
                            h_flex().rounded_sm().overflow_hidden().children(
                                (0..AGE_BUCKETS)
                                    .map(|b| div().w(px(10.)).h(px(10.)).bg(age_ramp(b, dark))),
                            ),
                        )
                        .child("Older"),
                )
            })
            .child(
                ButtonGroup::new("blame-mode")
                    .small()
                    .outline()
                    .when(can_plain, |g| {
                        g.child(
                            Button::new("mode-plain")
                                .icon(IconName::FileText)
                                .label("Content")
                                .selected(self.mode == Mode::Plain),
                        )
                    })
                    .child(
                        Button::new("mode-blame")
                            .icon(IconName::UserRound)
                            .label("Blame")
                            .selected(self.mode == Mode::Blame),
                    )
                    .on_click(cx.listener(move |this, ixs: &Vec<usize>, _, cx| {
                        let plain = can_plain && ixs.first() == Some(&0);
                        this.set_mode(if plain { Mode::Plain } else { Mode::Blame }, cx)
                    })),
            );
        let count = self.line_count();
        let body: AnyElement = match &self.state {
            State::Loading => div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .text_sm()
                .text_color(muted)
                .child("Loading…")
                .into_any_element(),
            State::Failed(e) => crate::ui::empty_state(
                IconName::TriangleAlert,
                "Couldn't read the file",
                Some(e.clone().into()),
                cx,
            )
            .into_any_element(),
            State::Binary => crate::ui::empty_state(
                IconName::File,
                "Binary file",
                Some("Blame and content are shown for text files only.".into()),
                cx,
            )
            .into_any_element(),
            _ if count == 0 => crate::ui::empty_state(IconName::FileText, "Empty file", None, cx)
                .into_any_element(),
            _ => uniform_list(
                "blame-lines",
                count,
                cx.processor(|this, range: Range<usize>, _, cx| {
                    range.map(|ix| this.render_line(ix, cx)).collect::<Vec<_>>()
                }),
            )
            .size_full()
            .track_scroll(&self.scroll)
            .into_any_element(),
        };
        v_flex().size_full().child(toolbar).child(
            div()
                .flex_1()
                .min_h_0()
                .border_t_1()
                .border_color(theme.border)
                .child(body),
        )
    }
}

// ===========================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TestRepo;

    const DAY: i64 = 86_400;

    #[test]
    fn initials_and_avatar_slots() {
        assert_eq!(initials("Ploy Srisuk"), "PS");
        assert_eq!(initials("mali"), "M");
        assert_eq!(initials("Anna van der Berg"), "AB");
        assert_eq!(initials("  "), "?");
        assert_eq!(initials("ส้ม ใจดี"), "สใ");
        // Stable and case/space-insensitive, always a valid lane.
        assert_eq!(avatar_slot("Nok Chaiyo"), avatar_slot(" nok chaiyo "));
        for n in ["a", "Ploy Srisuk", "Tanawat Kaew", ""] {
            assert!(avatar_slot(n) < crate::theme::LANE_COUNT);
        }
        let slots: std::collections::HashSet<usize> = [
            "Ploy Srisuk",
            "Tanawat Kaew",
            "Nok Chaiyo",
            "Mali Thong",
            "You",
        ]
        .iter()
        .map(|n| avatar_slot(n))
        .collect();
        assert!(slots.len() >= 3, "names should spread over the palette");
    }

    #[test]
    fn age_buckets() {
        let now = 1_000 * DAY;
        assert_eq!(age_bucket(now, now), 0);
        assert_eq!(age_bucket(now + DAY, now), 0, "future clamps to newest");
        assert_eq!(age_bucket(now - 3 * DAY, now), 1);
        assert_eq!(age_bucket(now - 10 * DAY, now), 2);
        assert_eq!(age_bucket(now - 60 * DAY, now), 3);
        assert_eq!(age_bucket(now - 100 * DAY, now), 4);
        assert_eq!(age_bucket(now - 200 * DAY, now), 5);
        assert_eq!(age_bucket(now - 400 * DAY, now), 6);
        assert_eq!(age_bucket(now - 900 * DAY, now), AGE_BUCKETS - 1);
        // Monotonic.
        let mut last = 0;
        for d in 0..1000 {
            let b = age_bucket(now - d * DAY, now);
            assert!(b >= last);
            last = b;
        }
    }

    #[test]
    fn age_ramp_is_one_hue_and_fades() {
        for dark in [false, true] {
            let colors: Vec<Hsla> = (0..AGE_BUCKETS).map(|b| age_ramp(b, dark)).collect();
            for c in &colors {
                assert!((c.h - 210. / 360.).abs() < 1e-6, "single hue");
                assert!(c.a == 1.0);
            }
            for w in colors.windows(2) {
                // Older = closer to the background: lighter on light themes,
                // darker on dark themes; and less saturated.
                if dark {
                    assert!(w[1].l < w[0].l);
                } else {
                    assert!(w[1].l > w[0].l);
                }
                assert!(w[1].s < w[0].s);
            }
        }
        assert_eq!(age_ramp(99, false), age_ramp(AGE_BUCKETS - 1, false));
    }

    #[test]
    fn tabs_and_long_lines() {
        assert_eq!(expand_tabs("\tx", 4), "    x");
        assert_eq!(expand_tabs("ab\tc", 4), "ab  c");
        assert_eq!(expand_tabs("abcd\te", 4), "abcd    e");
        let long = "x".repeat(MAX_LINE_CHARS + 10);
        assert_eq!(expand_tabs(&long, 4).chars().count(), MAX_LINE_CHARS + 1);
        assert_eq!(
            text_lines(b"a\r\nb\n"),
            Some(vec!["a".to_string(), "b".to_string()])
        );
        assert_eq!(text_lines(b"a\0b"), None);
    }

    #[test]
    fn gutter_rows_labels_and_blame_parent_from_a_repo() {
        let t = TestRepo::new();
        t.commit("one", &[("f.txt", "a\nb\nc\n")]);
        let c2 = t.commit("two", &[("f.txt", "a\nB\nc\n")]);
        t.write("f.txt", "a\nB\nc\nd\n");

        let now = 1_767_225_600 + 3 * DAY; // test commits are dated 2026-01-01
        let blame = git_core::blame::blame(&t.repo, "f.txt", None).unwrap();
        let rows = build_gutter(&blame, now);
        assert_eq!(rows.len(), 4);
        let firsts: Vec<bool> = rows.iter().map(|r| r.first).collect();
        assert_eq!(
            firsts,
            [true, true, true, true],
            "each line comes from another source than the line above"
        );
        let stripes: Vec<bool> = rows.iter().map(|r| r.stripe).collect();
        assert_eq!(stripes, [false, true, false, true]);
        assert!(rows[3].uncommitted);
        assert_eq!(rows[3].age, 0);
        assert_eq!(rows[0].age, 1, "3 days old");

        let h1 = &blame.hunks[rows[1].hunk];
        assert_eq!(h1.oid.as_str(), c2);
        let label = hunk_label(h1, now);
        assert_eq!(label.author, "Tester");
        assert_eq!(label.when, "3 days ago");
        assert_eq!(label.sha, &c2[..7]);
        assert_eq!(label.summary, "two");
        let tip = hover_text(h1, now, &|_| "ABS".into());
        assert!(tip.starts_with(&c2));
        assert!(tip.contains("Tester <tester@example.com>"));
        assert!(tip.contains("Authored 3 days ago (ABS)"));
        assert!(tip.ends_with("two"));
        assert!(h1.previous.is_some(), "blame parent target exists");

        let un = hunk_label(&blame.hunks[rows[3].hunk], now);
        assert_eq!(un.summary, "Not committed yet");
        assert!(un.sha.is_empty());

        // Same commit on adjacent lines → one run.
        let blame = git_core::blame::blame(&t.repo, "f.txt", Some(&c2)).unwrap();
        let rows = build_gutter(&blame, now);
        assert_eq!(rows.len(), 3);
        assert_eq!(rows.iter().filter(|r| r.first).count(), 3);
        let first_commit = git_core::blame::blame(&t.repo, "f.txt", Some("HEAD~1")).unwrap();
        let rows = build_gutter(&first_commit, now);
        assert_eq!(
            rows.iter().map(|r| r.first).collect::<Vec<_>>(),
            [true, false, false]
        );
        assert!(rows.iter().all(|r| r.stripe == rows[0].stripe));
    }
}
