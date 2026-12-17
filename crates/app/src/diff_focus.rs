//! The details diff at full size.
//!
//! The diff at the bottom of the details panel (a commit's, a stash's, a
//! range's or a working-copy file's) can be read two bigger ways:
//!
//! * **Expand** (⇧⌘↩, the header's expand button, or a double click on a
//!   file in the commit's list): the same diff moves into the centre pane,
//!   in place of the graph, until Back / Esc / ⇧⌘↩. The details panel keeps
//!   its file list (now taller), and ↑ ↓ step through the files from the
//!   centre too.
//! * **Pop out** (⌥⌘↩, or the header's pop-out button): a window of its own
//!   ([`DiffWindow`]) with every file of what was shown and the selected one
//!   open. It keeps showing that commit while the main window moves on.
//!
//! Both are the regular [`DiffView`], so unified/split, line/syntax
//! (difftastic), whitespace, wrap and context all work the same.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::resizable::{ResizableState, h_resizable, resizable_panel};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Entity, FocusHandle, Focusable, FontWeight,
    InteractiveElement as _, IntoElement, KeyDownEvent, ParentElement as _, Render, ScrollStrategy,
    SharedString, StatefulInteractiveElement as _, Styled as _, UniformListScrollHandle, Window,
    WindowBounds, WindowOptions, div, px, size, uniform_list,
};

use crate::commit_details::{FileEntry, parent_dir};
use crate::diff_view::{DiffSource, DiffView};
use crate::icons::IconName;
use crate::repo_view::RepoView;
use crate::theme;

/// The panel whose diff is shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiffOwner {
    /// A commit, stash or range (`CommitDetails`).
    Details,
    /// The working copy (`ChangesPane`).
    Changes,
}

impl DiffOwner {
    pub fn diff(self, rv: &RepoView, cx: &App) -> Entity<DiffView> {
        match self {
            DiffOwner::Details => rv.details_pane().read(cx).diff().clone(),
            DiffOwner::Changes => rv.changes_pane().read(cx).diff().clone(),
        }
    }

    fn has_diff(self, rv: &RepoView, cx: &App) -> bool {
        match self {
            DiffOwner::Details => rv.details_pane().read(cx).has_diff(),
            DiffOwner::Changes => rv.changes_pane().read(cx).has_diff(),
        }
    }

    fn context(self, rv: &RepoView, cx: &App) -> Option<(String, String)> {
        match self {
            DiffOwner::Details => rv.details_pane().read(cx).context_label(),
            DiffOwner::Changes => Some(rv.changes_pane().read(cx).context_label()),
        }
    }

    pub fn snapshot(self, rv: &RepoView, cx: &App) -> Option<Snapshot> {
        match self {
            DiffOwner::Details => rv.details_pane().read(cx).snapshot(rv.selection()),
            DiffOwner::Changes => rv.changes_pane().read(cx).snapshot(),
        }
    }
}

/// What a popped-out window shows, taken when it opens.
#[derive(Debug, Clone)]
pub struct Snapshot {
    /// "a1b2c3d", "stash@{0}", "a1b2c3d..e4f5a6b", "Working copy".
    pub context_id: String,
    /// The commit's subject (or "3 commits", "Staged").
    pub context_subject: String,
    pub files: Vec<FileEntry>,
    /// The diff of each file, same order as `files`.
    pub sources: Vec<DiffSource>,
    /// The diff of every file at once ("All files"), if there is one.
    pub whole: Option<DiffSource>,
    pub selected: Option<usize>,
}

impl Snapshot {
    /// Rows of the window's list: "All files" (when there is a whole diff
    /// and more than one file) then the files.
    pub fn rows(&self) -> Vec<Option<usize>> {
        let all = (self.whole.is_some() && self.files.len() > 1).then_some(None);
        all.into_iter()
            .chain((0..self.files.len()).map(Some))
            .collect()
    }

    /// The diff for a row (`None`: every file).
    pub fn source(&self, file: Option<usize>) -> Option<DiffSource> {
        match file {
            Some(ix) => self.sources.get(ix).cloned(),
            None => self.whole.clone().or_else(|| self.sources.first().cloned()),
        }
    }
}

// ===========================================================================
// Expanded into the centre pane

/// The centre pane while the diff is expanded: a slim bar (back, what is
/// shown, file stepper) over the diff.
pub fn render_expanded(rv: &RepoView, owner: DiffOwner, cx: &mut Context<RepoView>) -> AnyElement {
    let theme = cx.theme();
    let muted = theme.muted_foreground;
    let repo = cx.entity();
    let details = rv.details_pane().clone();
    let back = rv.center_mode().label();
    let (ctx_id, ctx_subject) = owner.context(rv, cx).unwrap_or_default();
    let stepper = (owner == DiffOwner::Details)
        .then(|| details.read(cx).file_position(rv.selection()))
        .filter(|(_, n)| *n > 1);

    let back_repo = repo.clone();
    let bar = h_flex()
        .id("expanded-diff-bar")
        .h(px(36.))
        .flex_none()
        .px(theme::PAD_X)
        .gap_2()
        .items_center()
        .bg(theme::surface_side(cx))
        .border_b_1()
        .border_color(theme::hairline(cx))
        .child(
            Button::new("expanded-diff-back")
                .xsmall()
                .ghost()
                .icon(IconName::ArrowLeft)
                .label(back)
                .tooltip(format!("Back to {back}   Esc"))
                .on_click(move |_, window, cx| {
                    back_repo.update(cx, |rv, cx| rv.set_diff_expanded(false, window, cx));
                }),
        )
        .child(
            div()
                .flex_none()
                .w(px(1.))
                .h(px(16.))
                .bg(theme::hairline(cx)),
        )
        .child(
            Icon::new(match owner {
                DiffOwner::Details => IconName::GitCommitHorizontal,
                DiffOwner::Changes => IconName::FileDiff,
            })
            .size(px(14.))
            .text_color(muted)
            .flex_none(),
        )
        .child(
            div()
                .flex_none()
                .text_xs()
                .when(owner == DiffOwner::Details, |d| {
                    d.font_family(theme.mono_font_family.clone())
                })
                .text_color(muted)
                .child(ctx_id),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_sm()
                .font_weight(FontWeight::MEDIUM)
                .child(ctx_subject),
        )
        .when_some(stepper, |d, (at, n)| {
            let (prev, next) = (details.clone(), details.clone());
            d.child(
                div()
                    .flex_none()
                    .text_xs()
                    .text_color(muted)
                    .child(if at == 0 {
                        format!("{n} files")
                    } else {
                        format!("File {at} of {n}")
                    }),
            )
            .child(
                Button::new("expanded-prev-file")
                    .xsmall()
                    .ghost()
                    .icon(IconName::ChevronUp)
                    .tooltip("Previous file   ↑")
                    .disabled(at == 1)
                    .on_click(move |_, _, cx| prev.update(cx, |d, cx| d.step(-1, cx))),
            )
            .child(
                Button::new("expanded-next-file")
                    .xsmall()
                    .ghost()
                    .icon(IconName::ChevronDown)
                    .tooltip("Next file   ↓")
                    .disabled(at == n)
                    .on_click(move |_, _, cx| next.update(cx, |d, cx| d.step(1, cx))),
            )
        });

    let body: AnyElement = if owner.has_diff(rv, cx) {
        owner.diff(rv, cx).into_any_element()
    } else {
        match owner {
            DiffOwner::Details => crate::ui::empty_state(
                IconName::GitCompare,
                "No combined diff",
                Some("Select one commit, or several adjacent ones, to see a diff.".into()),
                cx,
            ),
            DiffOwner::Changes => crate::ui::empty_state(
                IconName::FileDiff,
                "Select a file to see its changes",
                Some("Pick one in the lists on the right.".into()),
                cx,
            ),
        }
        .into_any_element()
    };

    let key_repo = repo;
    let key_details = (owner == DiffOwner::Details).then_some(details);
    v_flex()
        .id("expanded-diff")
        .key_context("ExpandedDiff")
        .size_full()
        .bg(cx.theme().background)
        // After the diff had its turn (Esc first clears a line selection).
        .on_key_down(move |ev: &KeyDownEvent, window, cx| {
            let m = &ev.keystroke.modifiers;
            if m.control || m.alt || m.platform || m.shift {
                return;
            }
            match (ev.keystroke.key.as_str(), &key_details) {
                ("escape", _) => {
                    key_repo.update(cx, |rv, cx| rv.set_diff_expanded(false, window, cx))
                }
                ("up", Some(d)) => d.update(cx, |d, cx| d.step(-1, cx)),
                ("down", Some(d)) => d.update(cx, |d, cx| d.step(1, cx)),
                _ => return,
            }
            cx.stop_propagation();
        })
        .child(bar)
        .child(div().flex_1().min_h_0().child(body))
        .into_any_element()
}

/// Stands in the details panel for the diff while it is in the centre.
pub fn shown_in_center_bar(repo: Entity<RepoView>, cx: &App) -> AnyElement {
    let muted = cx.theme().muted_foreground;
    h_flex()
        .id("diff-in-center")
        .h(px(34.))
        .flex_none()
        .px(theme::PAD_X)
        .gap_2()
        .items_center()
        .bg(theme::surface_side(cx))
        .border_t_1()
        .border_color(theme::hairline(cx))
        .child(
            Icon::new(IconName::Maximize2)
                .size(px(12.))
                .text_color(muted)
                .flex_none(),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_xs()
                .text_color(muted)
                .child("Diff is open in the center"),
        )
        .child(
            Button::new("diff-show-here")
                .xsmall()
                .ghost()
                .icon(IconName::Minimize2)
                .label("Show here")
                .tooltip(crate::ui::keys("Back to the details panel   ⇧⌘↩"))
                .on_click(move |_, window, cx| {
                    repo.update(cx, |rv, cx| rv.set_diff_expanded(false, window, cx));
                }),
        )
        .into_any_element()
}

// ===========================================================================
// Popped out into a window

/// Opens `snapshot` in a window of its own.
pub fn open_window(repo: Entity<RepoView>, snapshot: Snapshot, cx: &mut App) {
    let repo_name = repo
        .read(cx)
        .repo()
        .workdir
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut titlebar = crate::chrome::titlebar_options();
    titlebar.title = Some(window_title(&snapshot, &repo_name).into());
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::centered(None, size(px(1180.), px(800.)), cx)),
        titlebar: Some(titlebar),
        app_id: Some(crate::chrome::APP_ID.into()),
        ..Default::default()
    };
    gpui_kit::open_window(options, cx, move |window, cx| {
        cx.new(|cx| DiffWindow::new(repo, snapshot, repo_name, window, cx))
    })
    .detach();
}

fn window_title(s: &Snapshot, repo: &str) -> String {
    let file = s
        .selected
        .and_then(|i| s.files.get(i))
        .map(|f| f.file_name().to_string());
    match file {
        Some(f) => format!("{f} — {} — {repo}", s.context_id),
        None => format!("{} — {repo}", s.context_id),
    }
}

/// Root of a popped-out diff window: the files on the left, the diff on
/// the right.
pub struct DiffWindow {
    diff: Entity<DiffView>,
    snapshot: Snapshot,
    repo_name: String,
    /// Index into `snapshot.rows()`.
    row: usize,
    rows: Vec<Option<usize>>,
    split: Entity<ResizableState>,
    scroll: UniformListScrollHandle,
    focus: FocusHandle,
}

impl DiffWindow {
    fn new(
        repo: Entity<RepoView>,
        snapshot: Snapshot,
        repo_name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let diff = cx.new(|cx| DiffView::new(repo, window, cx));
        let rows = snapshot.rows();
        let row = rows
            .iter()
            .position(|r| *r == snapshot.selected)
            .unwrap_or(0);
        let source = rows.get(row).and_then(|r| snapshot.source(*r));
        diff.update(cx, |d, cx| d.set_source(source, cx));
        let focus = cx.focus_handle();
        window.focus(&diff.focus_handle(cx), cx);
        let scroll = UniformListScrollHandle::new();
        scroll.scroll_to_item(row, ScrollStrategy::Center);
        Self {
            diff,
            snapshot,
            repo_name,
            row,
            rows,
            split: cx.new(|_| ResizableState::default()),
            scroll,
            focus,
        }
    }

    fn select(&mut self, row: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(file) = self.rows.get(row).copied() else {
            return;
        };
        self.row = row;
        self.snapshot.selected = file;
        let source = self.snapshot.source(file);
        self.diff.update(cx, |d, cx| d.set_source(source, cx));
        self.scroll.scroll_to_item(row, ScrollStrategy::Center);
        window.set_window_title(&window_title(&self.snapshot, &self.repo_name));
        cx.notify();
    }

    fn on_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let m = &ev.keystroke.modifiers;
        let secondary = crate::ui::secondary_held(m);
        if m.alt || m.shift || (m.control && !secondary) {
            return;
        }
        match ev.keystroke.key.as_str() {
            "w" if secondary => window.remove_window(),
            "up" if !m.platform && !secondary && self.row > 0 => {
                self.select(self.row - 1, window, cx)
            }
            "down" if !m.platform && !secondary && self.row + 1 < self.rows.len() => {
                self.select(self.row + 1, window, cx)
            }
            _ => return,
        }
        cx.stop_propagation();
    }

    fn render_row(&self, row: usize, cx: &mut Context<Self>) -> AnyElement {
        let Some(file) = self.rows.get(row).copied() else {
            return div().into_any_element();
        };
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let selected = row == self.row;
        let base = h_flex()
            .id(("diff-window-row", row))
            .relative()
            .w_full()
            .h(px(28.))
            .pl(theme::PAD_X)
            .pr(theme::PAD_X)
            .gap_2()
            .items_center()
            .text_sm()
            .when(selected, |d| {
                d.bg(theme.list_active)
                    .child(crate::ui::graph_selection_bar(cx))
            })
            .when(!selected, |d| d.hover(|s| s.bg(theme.list_hover)))
            .on_click(cx.listener(move |this, _, window, cx| {
                window.focus(&this.focus, cx);
                this.select(row, window, cx);
            }));
        let Some(ix) = file else {
            let n = self.snapshot.files.len();
            return base
                .child(
                    Icon::new(IconName::Files)
                        .size(px(14.))
                        .text_color(muted)
                        .flex_none(),
                )
                .child(
                    div()
                        .flex_1()
                        .font_weight(FontWeight::MEDIUM)
                        .child("All files"),
                )
                .child(crate::ui::chip(n.to_string(), cx).flex_none())
                .into_any_element();
        };
        let Some(f) = self.snapshot.files.get(ix) else {
            return base.into_any_element();
        };
        let color = theme::change_status(f.status, cx);
        let dir = parent_dir(&f.path).to_string();
        let (added, removed) = (theme::added(cx), theme::removed(cx));
        base.child(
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
                .font_weight(FontWeight::BOLD)
                .text_color(color)
                .child(f.status.letter().to_string()),
        )
        .child(
            h_flex()
                .flex_1()
                .min_w_0()
                .gap_1p5()
                .items_baseline()
                .child(
                    div()
                        .flex_shrink_0()
                        .max_w_full()
                        .truncate()
                        .when(f.is_deleted(), |d| d.line_through())
                        .child(f.file_name().to_string()),
                )
                .when(!dir.is_empty(), |d| {
                    d.child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_xs()
                            .text_color(muted)
                            .child(dir),
                    )
                }),
        )
        .when(f.additions > 0 || f.deletions > 0, |d| {
            d.child(
                h_flex()
                    .flex_none()
                    .gap_1()
                    .text_xs()
                    .font_family(theme.mono_font_family.clone())
                    .child(
                        div()
                            .text_color(if f.additions > 0 { added } else { muted })
                            .child(format!("+{}", f.additions)),
                    )
                    .child(
                        div()
                            .text_color(if f.deletions > 0 { removed } else { muted })
                            .child(format!("−{}", f.deletions)),
                    ),
            )
        })
        .into_any_element()
    }
}

impl Focusable for DiffWindow {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for DiffWindow {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let title: SharedString = self.snapshot.context_subject.clone().into();
        // Same height as the main window's tab bar, so the traffic lights
        // sit centred in it on macOS.
        let bar = crate::chrome::drag_region(
            h_flex()
                .id("diff-window-bar")
                .h(px(34.))
                .flex_none()
                .pl(crate::chrome::leading_inset() + theme::PAD_X)
                .pr(theme::PAD_X)
                .gap_2()
                .items_center()
                .bg(theme::surface_side(cx))
                .border_b_1()
                .border_color(theme::hairline(cx))
                .child(
                    Icon::new(IconName::GitCompare)
                        .size(px(14.))
                        .text_color(muted)
                        .flex_none(),
                )
                .child(
                    div()
                        .flex_none()
                        .text_xs()
                        .font_family(theme.mono_font_family.clone())
                        .text_color(muted)
                        .child(self.snapshot.context_id.clone()),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_sm()
                        .font_weight(FontWeight::MEDIUM)
                        .child(title),
                )
                .child(
                    div()
                        .flex_none()
                        .text_xs()
                        .text_color(muted)
                        .child(self.repo_name.clone()),
                ),
        );
        let diff = div()
            .size_full()
            .child(self.diff.clone())
            .into_any_element();
        let body: AnyElement = if self.rows.len() > 1 {
            let n = self.rows.len();
            let list = v_flex()
                .id("diff-window-files")
                .size_full()
                .bg(theme::surface_side(cx))
                .track_focus(&self.focus)
                .on_key_down(cx.listener(Self::on_key))
                .child(
                    uniform_list(
                        "diff-window-list",
                        n,
                        cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                            range.map(|ix| this.render_row(ix, cx)).collect::<Vec<_>>()
                        }),
                    )
                    .size_full()
                    .py_1()
                    .track_scroll(&self.scroll),
                );
            h_resizable("diff-window-split")
                .with_state(&self.split)
                .child(
                    resizable_panel()
                        .size(px(280.))
                        .size_range(px(180.)..px(640.))
                        .child(list),
                )
                .child(resizable_panel().child(diff))
                .into_any_element()
        } else {
            diff
        };
        v_flex()
            .id("diff-window")
            .size_full()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            // ⌘W and ↑ ↓ from anywhere in the window.
            .on_key_down(cx.listener(Self::on_key))
            .child(bar)
            .child(div().flex_1().min_h_0().child(body))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use git_core::Oid;
    use git_core::log::ChangeStatus;

    fn entry(path: &str) -> FileEntry {
        FileEntry {
            path: path.into(),
            old_path: None,
            status: ChangeStatus::Modified,
            additions: 1,
            deletions: 0,
            binary: false,
            untracked: false,
        }
    }

    fn commit_snapshot(n: usize, selected: Option<usize>) -> Snapshot {
        let oid = Oid::from("a".repeat(40).as_str());
        let files: Vec<FileEntry> = (0..n).map(|i| entry(&format!("src/f{i}.rs"))).collect();
        Snapshot {
            context_id: "aaaaaaa".into(),
            context_subject: "Fix".into(),
            sources: files
                .iter()
                .map(|f| DiffSource::Commit {
                    oid: oid.clone(),
                    path: Some(f.path.clone()),
                })
                .collect(),
            files,
            whole: Some(DiffSource::Commit { oid, path: None }),
            selected,
        }
    }

    #[test]
    fn rows_start_with_all_files_when_there_are_several() {
        let s = commit_snapshot(3, Some(1));
        assert_eq!(s.rows(), vec![None, Some(0), Some(1), Some(2)]);
        let one = commit_snapshot(1, Some(0));
        assert_eq!(one.rows(), vec![Some(0)]);
    }

    #[test]
    fn sources_per_row() {
        let s = commit_snapshot(2, None);
        assert!(matches!(
            s.source(None),
            Some(DiffSource::Commit { path: None, .. })
        ));
        assert!(matches!(
            s.source(Some(1)),
            Some(DiffSource::Commit { path: Some(p), .. }) if p == "src/f1.rs"
        ));
        // Working copy: no whole diff, the one file stands in.
        let mut w = commit_snapshot(1, Some(0));
        w.whole = None;
        assert_eq!(w.source(None), w.sources.first().cloned());
    }

    #[test]
    fn titles_name_the_file_when_one_is_selected() {
        let s = commit_snapshot(2, Some(1));
        assert_eq!(window_title(&s, "fuji"), "f1.rs — aaaaaaa — fuji");
        let all = commit_snapshot(2, None);
        assert_eq!(window_title(&all, "fuji"), "aaaaaaa — fuji");
    }
}
