//! `LiveDiffPane`: the right half of the agent split (terminal | live
//! diff). Shows everything a worktree changed since HEAD (staged, unstaged
//! and new files) and reloads as files change on disk, so an agent's edits
//! appear while it works.
//!
//! The owner (`RepoView`) picks the worktree with [`LiveDiffPane::watch`]
//! (the one the active terminal tab runs in). The pane watches that
//! worktree itself, compares each reload with the last one to mark the
//! files that just changed, and, with Follow on, scrolls to the newest.
//!
//! Review: select lines and press Comment (or Enter) to write a comment
//! that goes straight to the agent working in that worktree
//! ([`LiveDiffEvent::SendComment`]; `RepoView::send_to_agent` picks the
//! chat or the terminal tab). Land… opens the board's land dialog for it.
//!
//! Pure bits ([`changed_paths`], [`ago_label`]) are unit-tested.

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use futures::StreamExt as _;
use futures::channel::mpsc;
use git_core::diff::{ChangeKind, FileDiff};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{InputEvent, Textarea, TextareaState};
use gpui_kit::component::{ActiveTheme as _, Icon, Selectable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Entity, EventEmitter, FocusHandle, Focusable, Hsla,
    InteractiveElement as _, IntoElement, KeyDownEvent, ParentElement as _, Render, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, Task, Window, div, px,
};

use crate::diff_view::comment::{self, CommentTarget};
use crate::diff_view::{DiffSource, DiffView, DiffViewEvent};
use crate::icons::IconName;
use crate::model::RefreshScope;
use crate::repo_view::RepoView;
use crate::watcher::{self, RepoWatcher, WatchRoots};

/// How long a file keeps its "just changed" mark.
const RECENT: Duration = Duration::from_secs(12);
/// Width of the file list beside the diff.
const LIST_W: f32 = 220.;

/// One file of the live diff, as the list shows it.
#[derive(Debug, Clone, PartialEq)]
struct FileRow {
    path: String,
    change: ChangeKind,
    added: usize,
    removed: usize,
}

/// What the live diff asks its owner to do.
#[derive(Debug, Clone)]
pub enum LiveDiffEvent {
    /// Give `text` (a review comment) to the agent working in `workdir`.
    SendComment { workdir: PathBuf, text: String },
    /// Open the land dialog for the worktree at `workdir`.
    Land(PathBuf),
}

impl EventEmitter<LiveDiffEvent> for LiveDiffPane {}

pub struct LiveDiffPane {
    focus_handle: FocusHandle,
    /// The preview shows beside it (for its Preview button).
    preview_shown: bool,
    diff: Entity<DiffView>,
    /// The lines a comment is being written about.
    composing: Option<CommentTarget>,
    input: Entity<TextareaState>,
    /// Where the last comment went ("Sent to Claude Code in the terminal").
    last_sent: Option<SharedString>,
    /// The worktree being watched.
    workdir: Option<PathBuf>,
    /// Its branch (or folder) for the header.
    label: String,
    /// Scroll to each file as it changes.
    follow: bool,
    /// Each file's diff at the last load, to spot what changed since.
    seen: HashMap<String, FileDiff>,
    /// Whether `seen` holds a first load of this worktree yet.
    seeded: bool,
    /// When each file last changed while watched.
    recent: HashMap<String, Instant>,
    rows: Vec<FileRow>,
    /// The file picked in the list.
    selected: Option<String>,
    _watcher: Option<RepoWatcher>,
    _watch_task: Option<Task<()>>,
    _tick: Task<()>,
    _subs: Vec<Subscription>,
}

impl LiveDiffPane {
    pub fn new(repo_view: Entity<RepoView>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let diff = cx.new(|cx| {
            let mut d = DiffView::new(repo_view, window, cx);
            d.set_comments(true, cx);
            d
        });
        let input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 6)
                .submit_on_enter(true)
                .placeholder("What should the agent change here?")
        });
        let subs = vec![
            cx.subscribe_in(&diff, window, |this, _, ev: &DiffViewEvent, window, cx| {
                match ev {
                    DiffViewEvent::Loaded => this.on_loaded(cx),
                    DiffViewEvent::Comment(t) => this.compose(t.clone(), window, cx),
                    DiffViewEvent::LinesAction { .. } => {}
                }
            }),
            cx.subscribe_in(&input, window, |this, _, ev: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { shift: false, .. } = ev {
                    this.send_comment(window, cx);
                }
            }),
        ];
        // Fades the "just changed" marks.
        let tick = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let alive = this.update(cx, |p, cx| {
                    if !p.recent.is_empty() {
                        let now = Instant::now();
                        p.recent.retain(|_, t| now.duration_since(*t) < RECENT);
                        cx.notify();
                    }
                });
                if alive.is_err() {
                    break;
                }
            }
        });
        Self {
            focus_handle: cx.focus_handle(),
            diff,
            composing: None,
            input,
            last_sent: None,
            workdir: None,
            label: String::new(),
            follow: true,
            preview_shown: false,
            seen: HashMap::new(),
            seeded: false,
            recent: HashMap::new(),
            rows: Vec::new(),
            selected: None,
            _watcher: None,
            _watch_task: None,
            _tick: tick,
            _subs: subs,
        }
    }

    /// The worktree being watched.
    #[allow(dead_code)] // read by tests and the agent split
    pub fn workdir(&self) -> Option<&PathBuf> {
        self.workdir.as_ref()
    }

    /// Watches `workdir` (labelled `label`); nothing happens when it is
    /// already the one watched.
    pub fn watch(&mut self, workdir: PathBuf, label: String, cx: &mut Context<Self>) {
        if self.label != label {
            self.label = label;
            cx.notify();
        }
        if self.workdir.as_ref() == Some(&workdir) {
            return;
        }
        self.workdir = Some(workdir.clone());
        self.composing = None;
        self.last_sent = None;
        self.seen.clear();
        self.seeded = false;
        self.recent.clear();
        self.rows.clear();
        self.selected = None;
        self._watcher = None;
        self.diff.update(cx, |d, cx| {
            d.set_source(
                Some(DiffSource::Live {
                    workdir: workdir.clone(),
                    path: None,
                }),
                cx,
            )
        });
        // The watcher needs the worktree's git dirs, which take a git call.
        let (tx, mut rx) = mpsc::unbounded::<RefreshScope>();
        self._watch_task = Some(cx.spawn(async move |this, cx| {
            let dir = workdir.clone();
            let repo = cx
                .background_spawn(async move { git_core::Repo::open(&dir) })
                .await;
            let Ok(repo) = repo else { return };
            let started = this.update(cx, |p, _| {
                if p.workdir.as_ref() != Some(&workdir) {
                    return false;
                }
                p._watcher = RepoWatcher::start(WatchRoots::from_repo(&repo), tx).ok();
                p._watcher.is_some()
            });
            if !matches!(started, Ok(true)) {
                return;
            }
            while rx.next().await.is_some() {
                cx.background_executor().timer(watcher::DEBOUNCE).await;
                while rx.try_recv().is_ok() {}
                if this
                    .update(cx, |p, cx| p.diff.update(cx, |d, cx| d.refresh(cx)))
                    .is_err()
                {
                    break;
                }
            }
        }));
        cx.notify();
    }

    /// Stops watching (the split closed).
    pub fn stop(&mut self, cx: &mut Context<Self>) {
        self.composing = None;
        self._watcher = None;
        self._watch_task = None;
        self.workdir = None;
        self.diff.update(cx, |d, cx| d.set_source(None, cx));
        self.seen.clear();
        self.seeded = false;
        self.recent.clear();
        self.rows.clear();
        cx.notify();
    }

    // ---------------------------------------------------------- comments

    /// Opens the comment box for `target`.
    fn compose(&mut self, target: CommentTarget, window: &mut Window, cx: &mut Context<Self>) {
        if self.workdir.is_none() {
            return;
        }
        // Reading and commenting: don't jump away.
        self.follow = false;
        self.composing = Some(target);
        self.last_sent = None;
        self.input.update(cx, |i, cx| i.focus(window, cx));
        cx.notify();
    }

    fn cancel_comment(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.composing = None;
        let handle = self.diff.focus_handle(cx);
        window.focus(&handle, cx);
        cx.notify();
    }

    fn send_comment(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let body = self.input.read(cx).value().trim().to_string();
        let (Some(target), Some(workdir)) = (self.composing.clone(), self.workdir.clone()) else {
            return;
        };
        if body.is_empty() {
            return;
        }
        self.input.update(cx, |i, cx| i.set_value("", window, cx));
        self.composing = None;
        let text = comment::message(&target, &body);
        cx.emit(LiveDiffEvent::SendComment { workdir, text });
        let handle = self.diff.focus_handle(cx);
        window.focus(&handle, cx);
        cx.notify();
    }

    /// Shows where the last comment went, under the diff.
    pub fn set_sent(&mut self, note: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.last_sent = Some(note.into());
        cx.notify();
    }

    fn render_composer(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let shell = || {
            v_flex()
                .flex_none()
                .px(crate::theme::PAD_X)
                .py_2()
                .gap_1p5()
                .bg(crate::theme::surface_side(cx))
                .border_t_1()
                .border_color(crate::theme::hairline(cx))
                .text_xs()
        };
        let Some(t) = &self.composing else {
            let note = self.last_sent.clone()?;
            return Some(
                shell()
                    .child(
                        h_flex()
                            .gap_2()
                            .text_color(muted)
                            .child(Icon::new(IconName::Check).size(px(13.)))
                            .child(div().flex_1().min_w_0().truncate().child(note)),
                    )
                    .into_any_element(),
            );
        };
        let n = t.line_count();
        let quoted: Vec<AnyElement> = t
            .quoted
            .iter()
            .take(3)
            .map(|q| {
                div()
                    .truncate()
                    .font_family(theme.mono_font_family.clone())
                    .text_color(muted)
                    .child(q.clone())
                    .into_any_element()
            })
            .collect();
        Some(
            shell()
                .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                    if ev.keystroke.key == "escape" {
                        this.cancel_comment(window, cx);
                        cx.stop_propagation();
                    }
                }))
                .child(
                    h_flex()
                        .gap_2()
                        .child(
                            Icon::new(IconName::MessageSquare)
                                .size(px(13.))
                                .text_color(crate::theme::accent(cx)),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .font_weight(gpui_kit::FontWeight::MEDIUM)
                                .child(format!(
                                    "Comment on {} ({n} line{})",
                                    t.location(),
                                    if n == 1 { "" } else { "s" }
                                )),
                        )
                        .child(div().flex_none().text_color(muted).child(format!(
                            "for the agent in {}",
                            if self.label.is_empty() {
                                "this worktree"
                            } else {
                                &self.label
                            }
                        ))),
                )
                .children(quoted)
                .when(n > 3, |d| {
                    d.child(
                        div()
                            .text_color(muted)
                            .child(format!("… {} more", n - 3)),
                    )
                })
                .child(Textarea::new(&self.input).aria_label("Comment for the agent").small())
                .child(
                    h_flex()
                        .gap_2()
                        .child(
                            div()
                                .flex_1()
                                .text_color(muted)
                                .child("Enter sends · Shift+Enter new line · Esc cancels"),
                        )
                        .child(
                            Button::new("live-comment-cancel")
                                .xsmall()
                                .ghost()
                                .label("Cancel")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.cancel_comment(window, cx)
                                })),
                        )
                        .child(
                            Button::new("live-comment-send")
                                .xsmall()
                                .primary()
                                .icon(IconName::Send)
                                .label("Send to agent")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.send_comment(window, cx)
                                })),
                        ),
                )
                .into_any_element(),
        )
    }

    /// A reload landed: mark what changed and follow it.
    fn on_loaded(&mut self, cx: &mut Context<Self>) {
        let files = self.diff.read(cx).files().to_vec();
        let changed = changed_paths(&self.seen, &files);
        self.seen = files
            .iter()
            .map(|f| (f.path().to_string(), f.clone()))
            .collect();
        self.rows = files
            .iter()
            .map(|f| {
                let (added, removed) = f.stats();
                FileRow {
                    path: f.path().to_string(),
                    change: f.change,
                    added,
                    removed,
                }
            })
            .collect();
        if !self.seeded {
            // What was already there when watching started isn't news.
            self.seeded = true;
            cx.notify();
            return;
        }
        let now = Instant::now();
        for path in &changed {
            self.recent.insert(path.clone(), now);
        }
        if self.follow
            && let Some(path) = changed.first()
        {
            let path = path.clone();
            self.selected = Some(path.clone());
            self.diff.update(cx, |d, cx| d.scroll_to_file(&path, cx));
        }
        cx.notify();
    }

    /// Shows `path` (relative to the worktree), as a click in the list
    /// does: the chat's links to the files an agent edited.
    pub fn reveal(&mut self, path: String, cx: &mut Context<Self>) {
        self.pick(path, cx);
    }

    fn pick(&mut self, path: String, cx: &mut Context<Self>) {
        // Reading a file: stop jumping away from it.
        self.follow = false;
        self.diff.update(cx, |d, cx| d.scroll_to_file(&path, cx));
        self.selected = Some(path);
        cx.notify();
    }

    /// Marks the Preview button as on or off.
    pub fn set_preview_shown(&mut self, on: bool, cx: &mut Context<Self>) {
        self.preview_shown = on;
        cx.notify();
    }

    fn toggle_follow(&mut self, cx: &mut Context<Self>) {
        self.follow = !self.follow;
        if self.follow {
            // Jump to the newest change right away.
            let newest = self
                .recent
                .iter()
                .max_by_key(|(_, t)| **t)
                .map(|(p, _)| p.clone());
            if let Some(path) = newest {
                self.diff.update(cx, |d, cx| d.scroll_to_file(&path, cx));
                self.selected = Some(path);
            }
        }
        cx.notify();
    }

    fn render_header(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let (added, removed) = self
            .rows
            .iter()
            .fold((0, 0), |(a, r), f| (a + f.added, r + f.removed));
        let files = match self.rows.len() {
            1 => "1 file".to_string(),
            n => format!("{n} files"),
        };
        h_flex()
            .flex_none()
            .h(px(32.))
            .px(crate::theme::PAD_X)
            .gap_2()
            .bg(crate::theme::surface_chrome(cx))
            .border_b_1()
            .border_color(crate::theme::hairline(cx))
            .text_xs()
            .child(
                Icon::new(IconName::FileDiff)
                    .size(px(14.))
                    .text_color(crate::theme::accent(cx)),
            )
            .child(
                div()
                    .flex_none()
                    .font_weight(gpui_kit::FontWeight::MEDIUM)
                    .child("Live diff"),
            )
            .when(!self.label.is_empty(), |d| {
                d.child(
                    div()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .text_color(muted)
                        .child(format!("{} · since HEAD", self.label)),
                )
            })
            .child(div().flex_1())
            .when(!self.rows.is_empty(), |d| {
                d.child(div().flex_none().text_color(muted).child(files))
                    .child(
                        div()
                            .flex_none()
                            .text_color(crate::theme::added(cx))
                            .child(format!("+{added}")),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_color(crate::theme::removed(cx))
                            .child(format!("−{removed}")),
                    )
            })
            .when_some(self.workdir.clone(), |d, dir| {
                d.child(
                    Button::new("live-diff-land")
                        .ghost()
                        .xsmall()
                        .icon(Icon::new(IconName::GitMerge))
                        .label("Land…")
                        .tooltip("Land this worktree's commits on the base branch")
                        .on_click(cx.listener(move |_, _, _, cx| {
                            cx.emit(LiveDiffEvent::Land(dir.clone()))
                        })),
                )
            })
            .child(
                Button::new("live-diff-preview")
                    .ghost()
                    .xsmall()
                    .icon(Icon::new(IconName::Globe))
                    .label("Preview")
                    .selected(self.preview_shown)
                    .tooltip("This worktree's dev server beside the diff")
                    .on_click(|_, window, cx| {
                        window.dispatch_action(Box::new(crate::preview::TogglePreview), cx);
                    }),
            )
            .child(
                Button::new("live-diff-follow")
                    .ghost()
                    .xsmall()
                    .icon(Icon::new(IconName::LocateFixed))
                    .label("Follow")
                    .selected(self.follow)
                    .tooltip("Jump to each file as it changes")
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_follow(cx))),
            )
            .into_any_element()
    }

    fn render_list(&self, cx: &mut Context<Self>) -> AnyElement {
        let now = Instant::now();
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let hover = theme.list_hover;
        let active_bg = theme.list_active;
        let accent = crate::theme::accent(cx);
        let rows: Vec<AnyElement> = self
            .rows
            .iter()
            .enumerate()
            .map(|(i, f)| {
                let (letter, color) = change_letter(&f.change, cx);
                let since = self.recent.get(&f.path).map(|t| now.duration_since(*t));
                let selected = self.selected.as_deref() == Some(f.path.as_str());
                let (dir, name) = split_path(&f.path);
                let path = f.path.clone();
                v_flex()
                    .id(("live-diff-file", i))
                    .px_2()
                    .py_1()
                    .gap_0p5()
                    .cursor_pointer()
                    .when(selected, |d| d.bg(active_bg))
                    .when(!selected, |d| d.hover(move |s| s.bg(hover)))
                    .on_click(cx.listener(move |this, _, _, cx| this.pick(path.clone(), cx)))
                    .child(
                        h_flex()
                            .gap_1p5()
                            .text_xs()
                            .child(
                                div()
                                    .flex_none()
                                    .w(px(12.))
                                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                    .text_color(color)
                                    .child(letter),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .when(since.is_some(), |d| {
                                        d.font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                    })
                                    .child(name),
                            )
                            .when_some(since, |d, since| {
                                // A dot and words, not colour alone.
                                d.child(
                                    h_flex()
                                        .flex_none()
                                        .gap_1()
                                        .text_color(accent)
                                        .child("●")
                                        .child(ago_label(since)),
                                )
                            }),
                    )
                    .child(
                        h_flex()
                            .pl(px(18.))
                            .gap_1p5()
                            .text_xs()
                            .text_color(muted)
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .child(dir),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .text_color(crate::theme::added(cx))
                                    .child(format!("+{}", f.added)),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .text_color(crate::theme::removed(cx))
                                    .child(format!("−{}", f.removed)),
                            ),
                    )
                    .into_any_element()
            })
            .collect();
        v_flex()
            .id("live-diff-files")
            .flex_none()
            .w(px(LIST_W))
            .h_full()
            .overflow_y_scroll()
            .bg(crate::theme::surface_side(cx))
            .border_r_1()
            .border_color(crate::theme::hairline(cx))
            .py_1()
            .children(rows)
            .into_any_element()
    }
}

/// The letter and colour hint for a kind of change (the letter always shows).
fn change_letter(change: &ChangeKind, cx: &App) -> (&'static str, Hsla) {
    match change {
        ChangeKind::Added => ("A", crate::theme::added(cx)),
        ChangeKind::Deleted => ("D", crate::theme::removed(cx)),
        ChangeKind::Renamed { .. } => ("R", crate::theme::renamed(cx)),
        ChangeKind::Copied { .. } => ("C", crate::theme::renamed(cx)),
        _ => ("M", crate::theme::modified(cx)),
    }
}

/// `("crates/app/src", "main.rs")`; the folder is empty at the top.
fn split_path(path: &str) -> (SharedString, SharedString) {
    match path.rsplit_once('/') {
        Some((dir, name)) => (dir.to_string().into(), name.to_string().into()),
        None => (SharedString::default(), path.to_string().into()),
    }
}

/// Paths whose diff differs from the last load (new, changed or gone back
/// to clean), in the order of `files`, then the ones that disappeared.
fn changed_paths(seen: &HashMap<String, FileDiff>, files: &[FileDiff]) -> Vec<String> {
    let mut out: Vec<String> = files
        .iter()
        .filter(|f| seen.get(f.path()) != Some(*f))
        .map(|f| f.path().to_string())
        .collect();
    let mut gone: Vec<String> = seen
        .keys()
        .filter(|p| !files.iter().any(|f| f.path() == p.as_str()))
        .cloned()
        .collect();
    gone.sort();
    out.extend(gone);
    out
}

/// "now", "8s".
fn ago_label(since: Duration) -> String {
    match since.as_secs() {
        0..=2 => "now".into(),
        s => format!("{s}s"),
    }
}

impl Focusable for LiveDiffPane {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.diff.focus_handle(cx)
    }
}

impl Render for LiveDiffPane {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let header = self.render_header(cx);
        let body = if self.workdir.is_none() {
            crate::ui::empty_state(
                IconName::FileDiff,
                "Nothing to watch yet",
                Some(
                    "Open a terminal or start an agent, and its worktree's changes show here."
                        .into(),
                ),
                cx,
            )
            .into_any_element()
        } else if self.rows.is_empty() && self.seeded {
            crate::ui::empty_state(
                IconName::FileDiff,
                "No changes since HEAD",
                Some("Edits in this worktree show up here as they happen.".into()),
                cx,
            )
            .into_any_element()
        } else {
            h_flex()
                .size_full()
                .child(self.render_list(cx))
                .child(div().flex_1().min_w_0().h_full().child(self.diff.clone()))
                .into_any_element()
        };
        v_flex()
            .key_context("LiveDiff")
            .track_focus(&self.focus_handle)
            .size_full()
            .bg(cx.theme().background)
            .child(header)
            .child(div().flex_1().min_h_0().child(body))
            .children(self.render_composer(cx))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(path: &str, change: ChangeKind) -> FileDiff {
        let mut f = FileDiff::new_named(path, path);
        f.change = change;
        f
    }

    #[test]
    fn only_files_that_moved_count_as_changed() {
        let a = file("a.rs", ChangeKind::Modified);
        let b = file("b.rs", ChangeKind::Added);
        let seen: HashMap<String, FileDiff> = [a.clone(), b.clone()]
            .into_iter()
            .map(|f| (f.path().to_string(), f))
            .collect();
        // Same diff again: nothing changed.
        assert!(changed_paths(&seen, &[a.clone(), b.clone()]).is_empty());
        // b changed, c is new, a went back to clean.
        let mut b2 = b.clone();
        b2.binary = true;
        let c = file("c.rs", ChangeKind::Added);
        assert_eq!(changed_paths(&seen, &[b2, c]), vec!["b.rs", "c.rs", "a.rs"]);
    }

    #[test]
    fn labels() {
        assert_eq!(ago_label(Duration::from_millis(400)), "now");
        assert_eq!(ago_label(Duration::from_secs(9)), "9s");
        let (dir, name) = split_path("crates/app/src/main.rs");
        assert_eq!((dir.as_ref(), name.as_ref()), ("crates/app/src", "main.rs"));
        let (dir, name) = split_path("README.md");
        assert_eq!((dir.as_ref(), name.as_ref()), ("", "README.md"));
    }
}
