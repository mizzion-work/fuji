//! Left sidebar: branches (as a folder tree), remotes, tags, stashes,
//! worktrees and submodules, with a filter box.
//!
//! * click: select / reveal the commit in the graph (`RepoView::reveal`);
//! * double-click or Enter: checkout / open the worktree in a new tab;
//! * right-click: context menu (see `ops.rs`);
//! * ↑/↓ move the selection, Enter activates;
//! * "+" on a section header (on hover, or while selected) and ⌘N create in
//!   that section: branch, remote, tag, stash, worktree, submodule;
//! * drag a branch / remote branch row onto another one (or onto a graph
//!   pill or commit row): drag-to-merge / rebase / push menu at the drop
//!   point (`branch_ops::drag`).
//!
//! Collapsed sections are remembered in `state::ui_prefs` (`UiPrefs::sidebar`).
//!
//! The row list is built by the pure `tree::build_rows`, so all filtering and
//! tree logic is unit tested without a window.

mod ops;
mod visibility;
pub mod tree;

use std::collections::HashSet;

use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::ContextMenuExt as _;
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, AppContext as _, ClickEvent, Context, Entity, FocusHandle, Focusable,
    FontWeight, Hsla, InteractiveElement as _, IntoElement, MouseButton, MouseDownEvent,
    ParentElement as _, Render, ScrollStrategy, SharedString, StatefulInteractiveElement as _,
    Styled as _, Subscription, UniformListScrollHandle, Window, div, px, uniform_list,
    TestSupportExt as _,
};

use crate::actions::{Confirm, NewInSection, SelectNext, SelectPrevious};
use crate::branch_ops::drag::{self, BranchDrag, DropMenu, DropTarget};
use crate::icons::IconName;
use crate::repo_view::{GitOp, RefreshScope, RepoEvent, RepoView};
use crate::theme;
use tree::{Row, RowKind, Section};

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
    /// True while one of this pane's text fields holds input-method
    /// composition (preedit) text, so a key handler around it leaves Esc alone.
    pub(crate) fn composing(&self, cx: &gpui_kit::App) -> bool {
        self.filter.read(cx).is_composing()
    }

    /// `repo` may still be under construction: nothing is read here; the
    /// rows arrive with the first `RepoEvent::ModelChanged`.
    pub fn new(repo: Entity<RepoView>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder("Filter branches, tags…"));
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
        if Section::from_key(key).is_some() {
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

    /// ⌘N: the create flow of the selected row's section (Branches when
    /// nothing is selected).
    fn new_in_section(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let section = self
            .selected
            .as_deref()
            .and_then(|k| self.row_index(k))
            .and_then(|ix| tree::section_of(&self.rows, ix))
            .unwrap_or(Section::Branches);
        self.create(section, window, cx);
    }

    fn create(&mut self, section: Section, window: &mut Window, cx: &mut Context<Self>) {
        self.repo
            .update(cx, |rv, cx| ops::create_in(section, rv, window, cx));
    }

    /// The "+" at the end of a section header: shown on hover and while the
    /// header is selected; runs that section's create flow (also ⌘N).
    fn add_button(
        &self,
        section: Section,
        selected: bool,
        group: SharedString,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        let tip: SharedString = section.create_label().into();
        div()
            .id(SharedString::from(format!("add-{}", section.key())))
            .flex_none()
            .size(px(18.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(theme::CHIP_RADIUS)
            .hover(|s| s.bg(cx.theme().list_active))
            .when(!selected, |d| {
                d.invisible().group_hover(group, |s| s.visible())
            })
            .child(Icon::new(IconName::Plus).size(px(13.)).text_color(muted))
            .tooltip(move |window, cx| {
                gpui_kit::component::tooltip::Tooltip::new(tip.clone())
                    .action(&NewInSection, Some("Sidebar"))
                    .build(window, cx)
            })
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                cx.stop_propagation();
                this.selected = Some(section.key());
                window.focus(&this.focus_handle, cx);
                this.create(section, window, cx);
            }))
            .into_any_element()
    }

    /// The eye button at the end of a branch / folder / remote row: shown on
    /// hover, and always (crossed out) while the row is hidden from the graph.
    fn eye_button(
        &self,
        v: visibility::Visibility,
        group: SharedString,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        let hidden = v.is_hidden();
        let tip: SharedString = visibility::eye_tooltip(&v).into();
        // Showing an inherited row lifts the parent's pattern.
        let (pattern, hide) = match &v.inherited {
            Some(parent) => (parent.clone(), false),
            None => (v.pattern.clone(), !v.hidden),
        };
        div()
            .id(SharedString::from(format!("eye-{}", v.pattern)))
            .flex_none()
            .size(px(18.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(theme::CHIP_RADIUS)
            .hover(|s| s.bg(cx.theme().list_active))
            .when(!hidden, |d| {
                d.invisible()
                    .group_hover(group, |s| s.visible())
            })
            .child(
                Icon::new(if hidden {
                    IconName::EyeOff
                } else {
                    IconName::Eye
                })
                .size(px(13.))
                .text_color(muted),
            )
            .tooltip(move |window, cx| {
                gpui_kit::component::tooltip::Tooltip::new(tip.clone()).build(window, cx)
            })
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                cx.stop_propagation();
                this.set_hidden(pattern.clone(), hide, window, cx);
            }))
            .into_any_element()
    }

    /// Adds or removes a `fuji.hiddenRef` pattern, then reloads refs and graph.
    fn set_hidden(
        &mut self,
        pattern: String,
        hide: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let label = if hide { "Hide from graph" } else { "Show in graph" };
        let scope = RefreshScope {
            refs: true,
            commits: true,
            ..RefreshScope::NONE
        };
        self.repo.update(cx, |rv, cx| {
            rv.run_git_op(
                GitOp::new(label).refresh(scope),
                move |ctx| Ok(git_core::hidden::set_hidden(&ctx.repo, &pattern, hide)?),
                window,
                cx,
            )
            .detach();
        });
    }

    fn render_row(&self, ix: usize, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let row = &self.rows[ix];
        let selected = self.selected.as_deref() == Some(row.key.as_str());
        let fade = {
            let (active, hover) = (cx.theme().list_active, cx.theme().list_hover);
            crate::motion::fade(
                SharedString::from(format!("sb-bg-{}", row.key)),
                selected.then_some(active),
                (!selected).then_some(hover),
                window,
                cx,
            )
        };
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let fg = theme.sidebar_foreground;
        let accent = theme::accent(cx);
        let visual = row_visual(&row.kind);
        let model = self.repo.read(cx).model();
        let vis = visibility::visibility(row, &model.hidden_refs);
        let host = match &row.kind {
            RowKind::Remote { name, .. } => model
                .refs
                .as_ref()
                .and_then(|r| r.remotes.iter().find(|r| &r.name == name))
                .and_then(|r| r.host()),
            _ => None,
        };

        let mut label = div()
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .whitespace_nowrap()
            .text_ellipsis()
            .child(row.label.clone());
        let mut badges: Vec<AnyElement> = Vec::new();
        let plain = |text: String| {
            div()
                .flex_none()
                .text_xs()
                .text_color(muted)
                .child(text)
                .into_any_element()
        };
        match &row.kind {
            RowKind::Section { count, .. } => {
                label = label
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(muted);
                badges.push(crate::ui::chip(count.to_string(), cx).into_any_element());
            }
            RowKind::Folder { count, .. } => badges.push(plain(count.to_string())),
            RowKind::Remote { count, .. } => {
                // The remote's host (`github.com`), like a URL hint.
                if let Some(host) = host {
                    badges.push(
                        div()
                            .flex_none()
                            .text_xs()
                            .font_family(cx.theme().mono_font_family.clone())
                            .text_color(muted)
                            .child(host)
                            .into_any_element(),
                    );
                }
                badges.push(plain(count.to_string()))
            }
            RowKind::Branch {
                is_head,
                ahead,
                behind,
                upstream_gone,
                ..
            } => {
                if *is_head {
                    label = label.font_weight(FontWeight::SEMIBOLD);
                }
                if *ahead > 0 {
                    badges.push(tint_chip(format!("↑{ahead}"), theme::ahead(cx), cx));
                }
                if *behind > 0 {
                    badges.push(tint_chip(format!("↓{behind}"), theme::behind(cx), cx));
                }
                if *upstream_gone {
                    badges.push(crate::ui::chip("gone", cx).into_any_element());
                }
            }
            RowKind::Tag {
                annotated: true, ..
            } => badges.push(plain("annotated".into())),
            RowKind::Stash { index, .. } => badges.push(
                div()
                    .flex_none()
                    .text_xs()
                    .font_family(cx.theme().mono_font_family.clone())
                    .text_color(muted)
                    .child(format!("@{{{index}}}"))
                    .into_any_element(),
            ),
            RowKind::Worktree {
                branch,
                changed,
                locked,
                prunable,
                is_current,
                ..
            } => {
                if *is_current {
                    label = label.font_weight(FontWeight::SEMIBOLD);
                }
                if branch.is_none() {
                    badges.push(crate::ui::chip("detached", cx).into_any_element());
                }
                if let Some(n) = changed.filter(|n| *n > 0) {
                    badges.push(tint_chip(format!("{n} changed"), theme::modified(cx), cx));
                }
                if *locked {
                    badges.push(crate::ui::chip("locked", cx).into_any_element());
                }
                if *prunable {
                    badges.push(tint_chip("missing".into(), theme::conflict(cx), cx));
                }
            }
            RowKind::Submodule {
                initialized: false, ..
            } => badges.push(plain("not initialized".into())),
            _ => {}
        }

        let icon_color = if visual.accent { accent } else { muted };
        let chevron = div()
            .w(px(14.))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .when_some(visual.chevron, |d, open| {
                d.child(
                    Icon::new(if open {
                        IconName::ChevronDown
                    } else {
                        IconName::ChevronRight
                    })
                    .size(px(12.))
                    .text_color(muted),
                )
            });
        let icon = visual.icon.map(|name| {
            div()
                .w(px(16.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .child(Icon::new(name).size(px(14.)).text_color(icon_color))
        });

        let repo = self.repo.clone();
        let menu_row = row.clone();
        let tooltip_text: Option<SharedString> = match &row.kind {
            RowKind::Worktree { path, .. } => Some(path.display().to_string().into()),
            RowKind::Stash { message, .. } => Some(message.clone().into()),
            RowKind::Branch {
                is_head: true,
                upstream,
                ..
            } => Some(match upstream {
                Some(up) => format!("Current branch · tracks {up}").into(),
                None => "Current branch".into(),
            }),
            _ => None,
        };
        let dnd = row_drag(row);
        // While a branch is dragged, mark every row it could go to.
        let candidate = match (&dnd, drag::active(cx)) {
            (Some((_, target)), Some(dragged)) => drag::is_valid_target(&dragged, target),
            _ => false,
        };
        let (drop_bg, ring) = (theme.drop_target, theme.ring);
        let is_section = matches!(row.kind, RowKind::Section { .. });
        let hidden = vis.as_ref().is_some_and(|v| v.is_hidden());
        if hidden {
            // Hidden from the graph: dimmed label plus a crossed-out eye.
            label = label.text_color(muted).line_through();
        }
        let group = SharedString::from(format!("sb-{}", row.key));
        let eye = vis.map(|v| self.eye_button(v, group.clone(), cx));
        let add = match &row.kind {
            RowKind::Section { section, .. } => {
                Some(self.add_button(*section, selected, group.clone(), cx))
            }
            _ => None,
        };
        let base = h_flex()
            .id(SharedString::from(row.key.clone()))
            .role(gpui_kit::Role::TreeItem)
            .aria_label(row.a11y_label())
            .aria_level(row.depth + 1)
            .aria_selected(selected)
            .when_some(row.expanded(), |d, open| d.aria_expanded(open))
            .group(group);
        fade.apply(base)
            .relative()
            .h(theme::ROW_H)
            .w_full()
            .gap_1()
            .pl(px(6. + row.depth as f32 * INDENT))
            .pr(theme::PAD_X)
            .text_sm()
            .text_color(fg)
            .when(is_section && ix > 0, |d| {
                d.border_t_1()
                    .border_color(theme::hairline(cx).opacity(0.6))
            })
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
            .child(chevron)
            .children(icon)
            .child(label)
            .child(h_flex().flex_none().gap_1().children(badges))
            .children(eye)
            .children(add)
            .on_click(cx.listener(move |this, ev: &ClickEvent, window, cx| {
                this.click_row(ix, ev, window, cx)
            }))
            // Mark the row a context menu is about (without revealing it).
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, _: &MouseDownEvent, _, cx| {
                    if let Some(row) = this.rows.get(ix) {
                        this.selected = Some(row.key.clone());
                        cx.notify();
                    }
                }),
            )
            .test_support()
            .context_menu(move |menu, _, cx| ops::context_menu(&repo, &menu_row, menu, cx))
            .into_any_element()
    }
}

/// How a row is drawn: an optional expand chevron (`Some(open)`), its icon
/// and whether the icon uses the accent (current branch / worktree).
struct RowVisual {
    chevron: Option<bool>,
    icon: Option<IconName>,
    accent: bool,
}

fn row_visual(kind: &RowKind) -> RowVisual {
    let (chevron, icon, accent) = match kind {
        RowKind::Section {
            section, expanded, ..
        } => (Some(*expanded), Some(section_icon(*section)), false),
        RowKind::Folder { expanded, .. } => (
            Some(*expanded),
            Some(if *expanded {
                IconName::FolderOpen
            } else {
                IconName::Folder
            }),
            false,
        ),
        RowKind::Remote { expanded, .. } => (Some(*expanded), Some(IconName::Cloud), false),
        // The current branch: a check mark (not only a colour) plus semibold.
        RowKind::Branch { is_head: true, .. } => (None, Some(IconName::Check), true),
        RowKind::Branch { .. } | RowKind::RemoteBranch { .. } => {
            (None, Some(IconName::GitBranch), false)
        }
        RowKind::Tag { .. } => (None, Some(IconName::Tag), false),
        RowKind::Stash { .. } => (None, Some(IconName::Archive), false),
        RowKind::Worktree { is_current, .. } => (None, Some(IconName::FolderGit2), *is_current),
        RowKind::Submodule { .. } => (None, Some(IconName::Package), false),
    };
    RowVisual {
        chevron,
        icon,
        accent,
    }
}

fn section_icon(section: tree::Section) -> IconName {
    match section {
        tree::Section::Branches => IconName::GitBranch,
        tree::Section::Remotes => IconName::Cloud,
        tree::Section::Tags => IconName::Tag,
        tree::Section::Stashes => IconName::Archive,
        tree::Section::Worktrees => IconName::FolderGit2,
        tree::Section::Submodules => IconName::Package,
    }
}

/// A small chip tinted with a state colour; the text always carries the
/// meaning too (`↑2`, `↓1`, `3 changed`).
fn tint_chip(text: String, color: Hsla, cx: &App) -> AnyElement {
    div()
        .flex_none()
        .px_1p5()
        .rounded(theme::CHIP_RADIUS)
        .bg(color.opacity(if theme::is_dark(cx) { 0.18 } else { 0.12 }))
        .text_xs()
        .font_weight(FontWeight::MEDIUM)
        .text_color(color)
        .child(text)
        .into_any_element()
}

impl Render for Sidebar {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let empty = self.rows.is_empty();
        v_flex()
            .key_context("Sidebar")
            .track_focus(&self.focus_handle)
            .size_full()
            .bg(theme::surface_side(cx))
            .text_color(theme.sidebar_foreground)
            .on_action(cx.listener(|this, _: &SelectPrevious, _, cx| this.step(-1, cx)))
            .on_action(cx.listener(|this, _: &SelectNext, _, cx| this.step(1, cx)))
            .on_action(cx.listener(|this, _: &Confirm, window, cx| this.confirm(window, cx)))
            .on_action(
                cx.listener(|this, _: &NewInSection, window, cx| this.new_in_section(window, cx)),
            )
            .children(drag::render_drop_menu(&self.drop_menu))
            .child(
                h_flex()
                    .flex_none()
                    .h(theme::HEADER_H)
                    .px_2()
                    .border_b_1()
                    .border_color(theme::hairline(cx))
                    .child(
                        Input::new(&self.filter).aria_label("Filter branches and tags").small().cleanable(true).prefix(
                            Icon::new(IconName::Search)
                                .size(px(14.))
                                .text_color(theme.muted_foreground),
                        ),
                    ),
            )
            .child(
                div()
                    .id("sidebar-list")
                    .role(gpui_kit::Role::Tree)
                    .aria_label("Branches, tags and worktrees")
                    .flex_1()
                    .min_h_0()
                    .when(empty && !self.filter_text.is_empty(), |d| {
                        d.child(crate::ui::empty_state(
                            IconName::Search,
                            "No matches",
                            Some(
                                format!("Nothing in the sidebar matches “{}”.", self.filter_text)
                                    .into(),
                            ),
                            cx,
                        ))
                    })
                    .when(!empty, |d| {
                        d.child(
                            uniform_list(
                                "sidebar-rows",
                                self.rows.len(),
                                cx.processor(|this, range: std::ops::Range<usize>, window, cx| {
                                    range.map(|ix| this.render_row(ix, window, cx)).collect::<Vec<_>>()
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
