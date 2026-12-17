//! File history: every commit that touched one file (following renames),
//! with that commit's diff of the file.
//!
//! Shown as a sheet that slides in from the right over the repository tab
//! (85 % of the window): the detail pane is too narrow for a list *and* a
//! diff, and a sheet can be opened from anywhere — the commit details'
//! file menu, blame, or the "File History…" command when the working copy
//! is selected — without disturbing the current selection. Esc or the close
//! button returns to exactly where the user was.
//!
//! * Entry points: [`open`] (a path) and [`open_for_selection`] (the
//!   selected file, else asks for a path; used by the palette command).
//! * Left: commits newest first, with the file's path at each commit when it
//!   differs (renames). ↑/↓ move, Enter / double-click reveals the commit in
//!   the graph. Right: `DiffView` with `DiffSource::Commit { oid, path }`.
//! * Pure, unit-tested part: [`history_row`].

use std::ops::Range;

use git_core::history::FileHistoryEntry;
use git_core::log::ChangeStatus;
use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenuItem};
use gpui_kit::component::resizable::{ResizableState, h_resizable, resizable_panel};
use gpui_kit::component::{ActiveTheme as _, Icon, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, AppContext as _, ClickEvent, ClipboardItem, Context, Entity, FocusHandle,
    InteractiveElement as _, IntoElement, KeyDownEvent, ParentElement as _, Render, ScrollStrategy,
    StatefulInteractiveElement as _, Styled as _, Task, UniformListScrollHandle, Window, div, px,
    relative, uniform_list,
};

use crate::commit_details::{FileTarget, file_menu, now_secs, relative_time};
use crate::dialogs;
use crate::diff_view::{DiffSource, DiffView};
use crate::icons::IconName;
use crate::repo_view::RepoView;
use crate::theme;

/// Most commits listed.
pub const HISTORY_LIMIT: usize = 5000;
const ROW_HEIGHT: f32 = 46.;

/// One list row, ready to render.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryRow {
    pub subject: String,
    pub sha: String,
    pub author: String,
    pub when: String,
    pub status: char,
    /// "renamed from x", "copied from x", or "as x" when the file had another
    /// path at this commit than the one asked for.
    pub path_note: Option<String>,
}

/// Formats one history entry. `requested` is the path the history was
/// opened for.
pub fn history_row(e: &FileHistoryEntry, requested: &str, now: i64) -> HistoryRow {
    let path_note = match (&e.status, &e.old_path) {
        (ChangeStatus::Renamed(_), Some(old)) => Some(format!("renamed from {old}")),
        (ChangeStatus::Copied(_), Some(old)) => Some(format!("copied from {old}")),
        _ if e.path != requested.trim_end_matches('/') => Some(format!("as {}", e.path)),
        _ => None,
    };
    HistoryRow {
        subject: e.commit.subject.clone(),
        sha: e.commit.oid.short().to_string(),
        author: e.commit.author.name.clone(),
        when: relative_time(e.commit.author.time, now),
        status: e.status.letter(),
        path_note,
    }
}

/// Opens the history of `path`.
pub fn open(repo: Entity<RepoView>, path: String, window: &mut Window, cx: &mut App) {
    let title = format!("History of {path}");
    let view = cx.new(|cx| FileHistory::new(repo, path, window, cx));
    let focus = view.read(cx).focus.clone();
    let first = std::cell::Cell::new(true);
    window.open_sheet(cx, move |sheet, window, cx| {
        if first.replace(false) {
            window.focus(&focus, cx);
        }
        let h = (window.viewport_size().height - px(110.)).max(px(200.));
        sheet
            .size(relative(0.85))
            .title(title.clone())
            .child(div().h(h).w_full().child(view.clone()))
    });
}

/// Opens the history of the selected file, or asks which file.
pub fn open_for_selection(repo: Entity<RepoView>, window: &mut Window, cx: &mut App) {
    if let Some((_, path)) = repo.read(cx).selection().file() {
        let path = path.to_string();
        open(repo, path, window, cx);
        return;
    }
    dialogs::prompt(
        window,
        cx,
        "File History",
        vec![dialogs::Field::new("Path in the repository").placeholder("src/main.rs")],
        "Show History",
        move |values, window, cx| {
            let path = values[0].trim_start_matches("./").to_string();
            if !path.is_empty() {
                open(repo.clone(), path, window, cx);
            }
        },
    );
}

enum State {
    Loading,
    Failed(String),
    Loaded(Vec<FileHistoryEntry>),
}

pub struct FileHistory {
    repo: Entity<RepoView>,
    path: String,
    state: State,
    selected: Option<usize>,
    diff: Entity<DiffView>,
    split: Entity<ResizableState>,
    scroll: UniformListScrollHandle,
    focus: FocusHandle,
    now: i64,
    _task: Task<()>,
}

impl FileHistory {
    fn new(
        repo: Entity<RepoView>,
        path: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let diff = cx.new(|cx| DiffView::new(repo.clone(), window, cx));
        let git = repo.read(cx).repo().clone();
        let p = path.clone();
        let task = cx.background_spawn(async move {
            git_core::history::file_history(&git, &p, Some(HISTORY_LIMIT))
        });
        let task = cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.state = match result {
                    Ok(entries) => State::Loaded(entries),
                    Err(e) => State::Failed(match e.stderr() {
                        Some(s) if !s.trim().is_empty() => s.trim().to_string(),
                        _ => e.to_string(),
                    }),
                };
                this.select(0, cx);
            })
            .ok();
        });
        Self {
            repo,
            path,
            state: State::Loading,
            selected: None,
            diff,
            split: cx.new(|_| ResizableState::default()),
            scroll: UniformListScrollHandle::new(),
            focus: cx.focus_handle(),
            now: now_secs(),
            _task: task,
        }
    }

    fn entries(&self) -> &[FileHistoryEntry] {
        match &self.state {
            State::Loaded(e) => e,
            _ => &[],
        }
    }

    fn select(&mut self, ix: usize, cx: &mut Context<Self>) {
        let source = self.entries().get(ix).map(|e| DiffSource::Commit {
            oid: e.commit.oid.clone(),
            path: Some(e.path.clone()),
        });
        self.selected = source.as_ref().map(|_| ix);
        self.diff.update(cx, |d, cx| d.set_source(source, cx));
        self.scroll.scroll_to_item(ix, ScrollStrategy::Center);
        cx.notify();
    }

    fn reveal(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(oid) = self.entries().get(ix).map(|e| e.commit.oid.clone()) {
            window.close_sheet(cx);
            self.repo.update(cx, |rv, cx| rv.reveal(oid, cx));
        }
    }

    fn on_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let m = &ev.keystroke.modifiers;
        if m.control || m.alt || m.platform || m.shift {
            return;
        }
        let n = self.entries().len();
        if n == 0 {
            return;
        }
        let cur = self.selected.unwrap_or(0);
        match ev.keystroke.key.as_str() {
            "up" => self.select(cur.saturating_sub(1), cx),
            "down" => self.select((cur + 1).min(n - 1), cx),
            "enter" => self.reveal(cur, window, cx),
            _ => return,
        }
        cx.stop_propagation();
    }

    fn render_row(&self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let Some(e) = self.entries().get(ix) else {
            return div().into_any_element();
        };
        let row = history_row(e, &self.path, self.now);
        let selected = self.selected == Some(ix);
        let hover = theme.list_hover;
        let status_color = theme::change_status(e.status, cx);
        let target = FileTarget {
            rev: e.commit.oid.to_string(),
            rev_label: row.sha.clone(),
            path: e.path.clone(),
            exists: e.status != ChangeStatus::Deleted,
        };
        let repo = self.repo.clone();
        let oid = e.commit.oid.clone();
        let this = cx.entity().downgrade();
        let accent = theme::accent(cx);
        let letter = row.status.to_string();
        v_flex()
            .id(("history-row", ix))
            .relative()
            .h(px(ROW_HEIGHT))
            .px(theme::PAD_X)
            .gap_0p5()
            .justify_center()
            .border_b_1()
            .border_color(theme.border.opacity(0.6))
            .when(selected, |d| d.bg(theme.list_active))
            .when(!selected, |d| d.hover(move |s| s.bg(hover)))
            .when(selected, |d| {
                d.child(
                    div()
                        .absolute()
                        .left_0()
                        .top_0()
                        .bottom_0()
                        .w(px(2.))
                        .bg(accent),
                )
            })
            .child(
                h_flex()
                    .gap_2()
                    .text_sm()
                    .child(
                        div()
                            .size(px(16.))
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(theme::CHIP_RADIUS)
                            .bg(status_color.opacity(0.14))
                            .text_xs()
                            .font_weight(gpui_kit::FontWeight::BOLD)
                            .text_color(status_color)
                            .child(letter),
                    )
                    .child(div().flex_1().min_w_0().truncate().child(row.subject))
                    .child(
                        div()
                            .flex_none()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(row.when),
                    ),
            )
            .child(
                h_flex()
                    .gap_2()
                    .pl(px(24.))
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(
                        div()
                            .flex_none()
                            .font_family(theme.mono_font_family.clone())
                            .child(row.sha),
                    )
                    .child(
                        div()
                            .flex_none()
                            .max_w(px(160.))
                            .truncate()
                            .child(row.author),
                    )
                    .when_some(row.path_note, |d, n| {
                        d.child(div().min_w_0().truncate().italic().child(n))
                    }),
            )
            .on_click(cx.listener(move |this, ev: &ClickEvent, window, cx| {
                window.focus(&this.focus, cx);
                if ev.click_count() >= 2 {
                    this.reveal(ix, window, cx);
                } else {
                    this.select(ix, cx);
                }
            }))
            .context_menu(move |menu, _, _| {
                let t = this.clone();
                let sha = oid.to_string();
                let menu = menu
                    .item(
                        PopupMenuItem::new("Reveal in Graph").on_click(move |_, window, cx| {
                            t.update(cx, |v, cx| v.reveal(ix, window, cx)).ok();
                        }),
                    )
                    .item(PopupMenuItem::new("Copy SHA").on_click(move |_, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(sha.clone()))
                    }))
                    .separator();
                file_menu(menu, &repo, &target)
            })
            .into_any_element()
    }
}

impl Render for FileHistory {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let count = self.entries().len();
        let list: AnyElement = match &self.state {
            State::Loading => div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .text_sm()
                .text_color(muted)
                .child("Loading history…")
                .into_any_element(),
            State::Failed(e) => crate::ui::empty_state(
                IconName::TriangleAlert,
                "Couldn't load the history",
                Some(e.clone().into()),
                cx,
            )
            .into_any_element(),
            State::Loaded(_) if count == 0 => {
                crate::ui::empty_state(IconName::FileClock, "No commits touch this path", None, cx)
                    .into_any_element()
            }
            State::Loaded(_) => uniform_list(
                "file-history-rows",
                count,
                cx.processor(|this, range: Range<usize>, _, cx| {
                    range.map(|ix| this.render_row(ix, cx)).collect::<Vec<_>>()
                }),
            )
            .size_full()
            .track_scroll(&self.scroll)
            .into_any_element(),
        };
        let footer = match &self.state {
            State::Loaded(_) if count >= HISTORY_LIMIT => format!("First {count} commits"),
            State::Loaded(_) => format!("{count} commit{}", if count == 1 { "" } else { "s" }),
            _ => String::new(),
        };
        let left = v_flex()
            .size_full()
            .bg(theme::surface_side(cx))
            .child(
                div()
                    .id("file-history-list")
                    .flex_1()
                    .min_h_0()
                    .track_focus(&self.focus)
                    .on_key_down(cx.listener(Self::on_key))
                    .child(list),
            )
            .child(
                h_flex()
                    .h(px(28.))
                    .flex_none()
                    .px(theme::PAD_X)
                    .gap_1()
                    .border_t_1()
                    .border_color(theme::hairline(cx))
                    .text_xs()
                    .text_color(muted)
                    .child(Icon::new(IconName::GitCommitHorizontal).size(px(12.)))
                    .child(footer),
            );
        h_resizable("file-history-split")
            .with_state(&self.split)
            .child(
                resizable_panel()
                    .size(px(360.))
                    .size_range(px(220.)..px(900.))
                    .child(left),
            )
            .child(
                resizable_panel()
                    .size_range(px(240.)..gpui_kit::Pixels::MAX)
                    .child(self.diff.clone()),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TestRepo;

    #[test]
    fn rows_follow_renames() {
        let t = TestRepo::new();
        t.commit("create", &[("old.txt", "one\ntwo\nthree\nfour\n")]);
        t.git(&["mv", "old.txt", "new.txt"]);
        t.commit("rename", &[]);
        t.commit("edit", &[("new.txt", "one\ntwo\nthree\nfour\nfive\n")]);
        t.commit("unrelated", &[("other.txt", "x")]);

        let entries =
            git_core::history::file_history(&t.repo, "new.txt", Some(HISTORY_LIMIT)).unwrap();
        let now = 1_767_225_600 + 2 * 3600;
        let rows: Vec<HistoryRow> = entries
            .iter()
            .map(|e| history_row(e, "new.txt", now))
            .collect();
        let subjects: Vec<&str> = rows.iter().map(|r| r.subject.as_str()).collect();
        assert_eq!(subjects, ["edit", "rename", "create"]);
        assert_eq!(rows[0].path_note, None);
        assert_eq!(rows[0].status, 'M');
        assert_eq!(rows[1].status, 'R');
        assert_eq!(rows[1].path_note.as_deref(), Some("renamed from old.txt"));
        assert_eq!(rows[2].status, 'A');
        assert_eq!(rows[2].path_note.as_deref(), Some("as old.txt"));
        assert_eq!(rows[0].author, "Tester");
        assert_eq!(rows[0].when, "2 hours ago");
        assert_eq!(rows[0].sha.len(), 7);
    }
}
