//! Left sidebar: branches (as a folder tree), remotes, tags, stashes,
//! worktrees and submodules, with a filter box.
//!
//! * click: select / reveal the commit in the graph (`RepoView::reveal`);
//! * double-click or Enter: checkout / open the worktree in a new tab;
//! * right-click: context menu (see `ops.rs`);
//! * ↑/↓ move the selection, Enter activates;
//! * drag a branch / remote branch row onto another one (or onto a graph
//!   pill or commit row): drag-to-merge / rebase / push menu at the drop
//!   point (`branch_ops::drag`).
//!
//! Collapsed sections are remembered in `state::ui_prefs` (`UiPrefs::sidebar`).
//!
//! The row list is built by the pure `tree::build_rows`, so all filtering and
//! tree logic is unit tested without a window.

mod ops;
pub mod tree;

use std::collections::HashSet;

use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::ContextMenuExt as _;
use gpui_kit::component::{ActiveTheme as _, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, AppContext as _, ClickEvent, Context, Entity, FocusHandle, Focusable,
    FontWeight, Hsla, InteractiveElement as _, IntoElement, ParentElement as _, Render,
    ScrollStrategy, SharedString, StatefulInteractiveElement as _, Styled as _, Subscription,
    UniformListScrollHandle, Window, div, px, uniform_list,
};

use crate::actions::{Confirm, SelectNext, SelectPrevious};
use crate::branch_ops::drag::{self, BranchDrag, DropMenu, DropTarget};
use crate::repo_view::{RepoEvent, RepoView};
use crate::theme;
use tree::{Row, RowKind};

const ROW_HEIGHT: f32 = 24.;
const INDENT: f32 = 12.;

pub struct Sidebar {
    repo: Entity<RepoView>,
    filter: Entity<InputState>,
    filter_text: String,
    collapsed: HashSet<String>,
    rows: Vec<Row>,
    selected: Option<String>,
    scroll: UniformListScrollHandle,
    focus_handle: FocusHandle,
    /// The menu of a branch dropped on a row.
    drop_menu: Option<DropMenu>,
    _subs: Vec<Subscription>,
}

/// What dragging a row carries, and where dropping on it lands (branch and
/// remote branch rows only).
fn row_drag(row: &Row) -> Option<(BranchDrag, DropTarget)> {
    let (name, oid, remote) = match &row.kind {
        RowKind::Branch { name, oid, .. } => (name, oid, false),
        RowKind::RemoteBranch {
            short_name, oid, ..
        } => (short_name, oid, true),
        _ => return None,
    };
    let tip = Some(oid.clone());
    let drag = if remote {
        BranchDrag::remote(name.clone(), tip)
    } else {
        BranchDrag::local(name.clone(), tip)
    };
    Some((
        drag,
        DropTarget::Branch {
            name: name.clone(),
            remote,
        },
    ))
}

/// Section keys remembered as collapsed.
fn remembered_sections(prefs: &crate::state::UiPrefs) -> HashSet<String> {
    tree::Section::ALL
        .iter()
        .map(|s| s.key())
        .filter(|k| prefs.section_collapsed(k))
        .collect()
}

impl Focusable for Sidebar {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Sidebar {
    /// `repo` may still be under construction: nothing is read here; the
    /// rows arrive with the first `RepoEvent::ModelChanged`.
    pub fn new(repo: Entity<RepoView>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder("Filter"));
        let subs = vec![
            cx.subscribe(&repo, |this, _, ev: &RepoEvent, cx| {
                if matches!(ev, RepoEvent::ModelChanged) {
                    this.rebuild(cx);
                }
            }),
            cx.subscribe_in(
                &filter,
                window,
                |this, state, ev: &InputEvent, window, cx| match ev {
                    InputEvent::Change => {
                        this.filter_text = state.read(cx).value().to_string();
                        this.rebuild(cx);
                    }
                    InputEvent::PressEnter { .. } => window.focus(&this.focus_handle, cx),
                    _ => {}
                },
            ),
        ];
        Self {
            repo,
            filter,
            filter_text: String::new(),
            collapsed: remembered_sections(&crate::state::ui_prefs(cx)),
            rows: Vec::new(),
            selected: None,
            scroll: UniformListScrollHandle::new(),
            focus_handle: cx.focus_handle(),
            drop_menu: None,
            _subs: subs,
        }
    }

    /// The rows currently shown (after filtering and collapsing).
    #[allow(dead_code)] // shared API for the pane modules
    pub fn rows(&self) -> &[Row] {
        &self.rows
    }

    fn rebuild(&mut self, cx: &mut Context<Self>) {
        let model = self.repo.read(cx).model();
        self.rows = tree::build_rows(model, &self.filter_text, &self.collapsed);
        if let Some(sel) = &self.selected
            && !self.rows.iter().any(|r| &r.key == sel)
        {
            self.selected = None;
        }
        cx.notify();
    }

    fn row_index(&self, key: &str) -> Option<usize> {
        self.rows.iter().position(|r| r.key == key)
    }

    fn toggle(&mut self, key: &str, cx: &mut Context<Self>) {
        let collapsed = !self.collapsed.remove(key);
        if collapsed {
            self.collapsed.insert(key.to_string());
        }
        if tree::Section::ALL.iter().any(|s| s.key() == key) {
            crate::state::update_ui_prefs(cx, |p| p.set_section_collapsed(key, collapsed));
        }
        self.rebuild(cx);
    }

    fn click_row(
        &mut self,
        ix: usize,
        event: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(row) = self.rows.get(ix).cloned() else {
            return;
        };
        self.selected = Some(row.key.clone());
        window.focus(&self.focus_handle, cx);
        if row.is_group() {
            if event.click_count() == 1 {
                self.toggle(&row.key, cx);
            }
            return;
        }
        if event.click_count() >= 2 {
            ops::activate(&self.repo, &row, window, cx);
        } else {
            ops::click(&self.repo, &row, cx);
        }
        cx.notify();
    }

    fn step(&mut self, delta: isize, cx: &mut Context<Self>) {
        let Some(key) = tree::step_selection(&self.rows, self.selected.as_deref(), delta) else {
            return;
        };
        if let Some(ix) = self.row_index(&key) {
            self.scroll.scroll_to_item(ix, ScrollStrategy::Center);
            let row = self.rows[ix].clone();
            if !row.is_group() {
                ops::click(&self.repo, &row, cx);
            }
        }
        self.selected = Some(key);
        cx.notify();
    }

    fn confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ix) = self.selected.as_deref().and_then(|k| self.row_index(k)) else {
            return;
        };
        let row = self.rows[ix].clone();
        if row.is_group() {
            self.toggle(&row.key, cx);
        } else {
            ops::activate(&self.repo, &row, window, cx);
        }
    }

    fn render_row(&self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let row = &self.rows[ix];
        let theme = cx.theme();
        let selected = self.selected.as_deref() == Some(row.key.as_str());
        let muted = theme.muted_foreground;
        let (glyph, glyph_color): (&str, Hsla) = match &row.kind {
            RowKind::Section { expanded, .. }
            | RowKind::Folder { expanded, .. }
            | RowKind::Remote { expanded, .. } => (if *expanded { "▾" } else { "▸" }, muted),
            RowKind::Branch { is_head: true, .. } => ("✓", theme::added(cx)),
            RowKind::Branch { .. } | RowKind::RemoteBranch { .. } => ("⑂", muted),
            RowKind::Tag { .. } => ("◆", muted),
            RowKind::Stash { .. } => ("≡", muted),
            RowKind::Worktree {
                is_current: true, ..
            } => ("●", theme::added(cx)),
            RowKind::Worktree { .. } => ("▢", muted),
            RowKind::Submodule { .. } => ("⧉", muted),
        };

        let mut label = div()
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .whitespace_nowrap()
            .text_ellipsis()
            .child(row.label.clone());
        let mut badges: Vec<AnyElement> = Vec::new();
        let badge = |text: String, color: Hsla| {
            div()
                .text_xs()
                .text_color(color)
                .child(text)
                .into_any_element()
        };
        match &row.kind {
            RowKind::Section { count, .. } => {
                label = label
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(muted);
                badges.push(badge(count.to_string(), muted));
            }
            RowKind::Folder { count, .. } | RowKind::Remote { count, .. } => {
                badges.push(badge(count.to_string(), muted))
            }
            RowKind::Branch {
                is_head,
                ahead,
                behind,
                upstream_gone,
                ..
            } => {
                if *is_head {
                    label = label.font_weight(FontWeight::BOLD);
                }
                if *ahead > 0 {
                    badges.push(badge(format!("↑{ahead}"), theme::ahead(cx)));
                }
                if *behind > 0 {
                    badges.push(badge(format!("↓{behind}"), theme::behind(cx)));
                }
                if *upstream_gone {
                    badges.push(badge("gone".into(), muted));
                }
            }
            RowKind::Tag {
                annotated: true, ..
            } => badges.push(badge("annotated".into(), muted)),
            RowKind::Stash { index, .. } => badges.push(badge(format!("@{{{index}}}"), muted)),
            RowKind::Worktree {
                branch,
                changed,
                locked,
                prunable,
                ..
            } => {
                if branch.is_none() {
                    badges.push(badge("detached".into(), muted));
                }
                if let Some(n) = changed.filter(|n| *n > 0) {
                    badges.push(badge(format!("{n} changed"), theme::modified(cx)));
                }
                if *locked {
                    badges.push(badge("locked".into(), muted));
                }
                if *prunable {
                    badges.push(badge("missing".into(), theme::conflict(cx)));
                }
            }
            RowKind::Submodule {
                initialized: false, ..
            } => badges.push(badge("not initialized".into(), muted)),
            _ => {}
        }

        let repo = self.repo.clone();
        let menu_row = row.clone();
        let tooltip_text: Option<SharedString> = match &row.kind {
            RowKind::Worktree { path, .. } => Some(path.display().to_string().into()),
            RowKind::Stash { message, .. } => Some(message.clone().into()),
            _ => None,
        };
        let hover = theme.list_hover;
        let active = theme.list_active;
        let dnd = row_drag(row);
        // While a branch is dragged, mark every row it could go to.
        let candidate = match (&dnd, drag::active(cx)) {
            (Some((_, target)), Some(dragged)) => drag::is_valid_target(&dragged, target),
            _ => false,
        };
        let (drop_bg, ring) = (theme.drop_target, theme.ring);
        h_flex()
            .id(SharedString::from(row.key.clone()))
            .h(px(ROW_HEIGHT))
            .w_full()
            .gap_1()
            .pl(px(8. + row.depth as f32 * INDENT))
            .pr_2()
            .text_sm()
            .when(selected, |d| d.bg(active))
            .when(!selected, |d| d.hover(move |s| s.bg(hover)))
            .when(candidate, |d| d.border_1().border_color(ring.opacity(0.5)))
            .when_some(dnd, |d, (value, target)| {
                d.on_drag(value, drag::drag_chip)
                    .drag_over::<BranchDrag>(move |style, _, _, _| {
                        style.bg(drop_bg).border_1().border_color(ring)
                    })
                    .on_drop(cx.listener(move |this, dragged: &BranchDrag, window, cx| {
                        drag::drop_on(
                            this.repo.clone(),
                            dragged.clone(),
                            target.clone(),
                            |this: &mut Self| &mut this.drop_menu,
                            window,
                            cx,
                        )
                    }))
            })
            .when_some(tooltip_text, |d, t| {
                d.tooltip(move |window, cx| {
                    gpui_kit::component::tooltip::Tooltip::new(t.clone()).build(window, cx)
                })
            })
            .child(
                div()
                    .w(px(12.))
                    .flex_none()
                    .text_xs()
                    .text_color(glyph_color)
                    .child(glyph),
            )
            .child(label)
            .children(badges)
            .on_click(cx.listener(move |this, ev: &ClickEvent, window, cx| {
                this.click_row(ix, ev, window, cx)
            }))
            .context_menu(move |menu, _, cx| ops::context_menu(&repo, &menu_row, menu, cx))
            .into_any_element()
    }
}

impl Render for Sidebar {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let empty = self.rows.is_empty();
        v_flex()
            .key_context("Sidebar")
            .track_focus(&self.focus_handle)
            .size_full()
            .bg(theme.sidebar)
            .text_color(theme.sidebar_foreground)
            .on_action(cx.listener(|this, _: &SelectPrevious, _, cx| this.step(-1, cx)))
            .on_action(cx.listener(|this, _: &SelectNext, _, cx| this.step(1, cx)))
            .on_action(cx.listener(|this, _: &Confirm, window, cx| this.confirm(window, cx)))
            .children(drag::render_drop_menu(&self.drop_menu))
            .child(
                div()
                    .p_2()
                    .child(Input::new(&self.filter).small().cleanable(true)),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .when(empty && !self.filter_text.is_empty(), |d| {
                        d.p_3()
                            .text_sm()
                            .text_color(theme.muted_foreground)
                            .child("No matches")
                    })
                    .when(!empty, |d| {
                        d.child(
                            uniform_list(
                                "sidebar-rows",
                                self.rows.len(),
                                cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                                    range.map(|ix| this.render_row(ix, cx)).collect::<Vec<_>>()
                                }),
                            )
                            .size_full()
                            .track_scroll(&self.scroll),
                        )
                    }),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use git_core::Oid;

    #[test]
    fn branch_rows_drag_and_take_drops() {
        let oid = Oid("b".repeat(40));
        let branch = Row {
            key: "branch:feature".into(),
            depth: 1,
            label: "feature".into(),
            kind: RowKind::Branch {
                name: "feature".into(),
                oid: oid.clone(),
                is_head: false,
                upstream: None,
                upstream_gone: false,
                ahead: 0,
                behind: 0,
            },
        };
        let (d, t) = row_drag(&branch).unwrap();
        assert_eq!(d, BranchDrag::local("feature", Some(oid.clone())));
        assert_eq!(
            t,
            DropTarget::Branch {
                name: "feature".into(),
                remote: false
            }
        );
        let remote = Row {
            key: "rbranch:origin/feature".into(),
            depth: 2,
            label: "feature".into(),
            kind: RowKind::RemoteBranch {
                remote: "origin".into(),
                branch: "feature".into(),
                short_name: "origin/feature".into(),
                oid: oid.clone(),
            },
        };
        let (d, _) = row_drag(&remote).unwrap();
        assert_eq!(d, BranchDrag::remote("origin/feature", Some(oid.clone())));
        let tag = Row {
            key: "tag:v1".into(),
            depth: 1,
            label: "v1".into(),
            kind: RowKind::Tag {
                name: "v1".into(),
                oid,
                annotated: false,
            },
        };
        assert!(row_drag(&tag).is_none());
    }

    #[test]
    fn remembers_only_section_keys() {
        let mut p = crate::state::UiPrefs::default();
        p.set_section_collapsed(&tree::Section::Tags.key(), true);
        p.set_section_collapsed("folder:branches:feature", true);
        let set = remembered_sections(&p);
        assert_eq!(set.len(), 1);
        assert!(set.contains(&tree::Section::Tags.key()));
    }
}
