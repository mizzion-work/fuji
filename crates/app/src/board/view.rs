//! Rendering of the worktree board: the list (grouped dense rows) or the
//! board (columns of cards), the side panel, the full-width review and the
//! land dialog. State lives in `mod.rs`.
//!
//! Status is never colour alone: every state has a glyph, and colours come
//! from the theme's blue / orange / gold / teal / magenta roles (no red /
//! green pairs).

use std::cell::Cell;
use std::rc::Rc;

use git_core::board::LandMethod;
use git_core::board_store::{self, Actor, LineComment, Priority, Status, Verdict};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::menu::DropdownMenu as _;
use gpui_kit::component::input::{Input, Textarea};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Selectable as _, Sizable as _, WindowExt as _,
    h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, ClickEvent, Context, FontWeight, Hsla, InteractiveElement as _, IntoElement,
    KeyDownEvent, ParentElement as _, Render, SharedString, StatefulInteractiveElement as _,
    Styled as _, Window, div, px,
};

use super::logic::{self, Ci, Row, ViewSel};
use super::{Layout, Tab, WorktreeBoard};
use crate::diff_view::lines::LineRef;
use crate::icons::IconName;
use crate::theme;

const ROW_H: f32 = 34.;
const PANEL_W: f32 = 440.;
const COMMENTS_W: f32 = 360.;
const CARD_W: f32 = 280.;

pub fn status_color(s: Status, cx: &App) -> Hsla {
    match s {
        Status::NeedsInput => theme::modified(cx),
        Status::Approved => theme::added(cx),
        Status::InReview => theme::accent(cx),
        Status::ChangesRequested => theme::removed(cx),
        Status::InProgress => theme::renamed(cx),
        Status::NoChanges | Status::Todo => theme::neutral(cx),
        Status::Landed => theme::conflict(cx),
    }
}

fn ci_color(ci: Ci, cx: &App) -> Hsla {
    match ci {
        Ci::Passing => theme::added(cx),
        Ci::Failing => theme::removed(cx),
        Ci::Pending => theme::modified(cx),
        _ => cx.theme().muted_foreground,
    }
}

/// Signal bars, Linear style: filled bars by level, a "!" box for urgent,
/// a dash for none. Shape, not colour, carries the level.
fn priority_icon(p: Priority, cx: &App) -> AnyElement {
    let muted = cx.theme().muted_foreground;
    let fg = cx.theme().foreground;
    match p {
        Priority::Urgent => div()
            .flex_none()
            .size(px(14.))
            .rounded(px(3.))
            .bg(theme::removed(cx))
            .flex()
            .items_center()
            .justify_center()
            .text_xs()
            .font_weight(FontWeight::BOLD)
            .text_color(cx.theme().background)
            .child("!")
            .into_any_element(),
        Priority::None => div()
            .flex_none()
            .w(px(14.))
            .text_xs()
            .text_color(muted.opacity(0.6))
            .child("–")
            .into_any_element(),
        _ => {
            let level = match p {
                Priority::High => 3,
                Priority::Medium => 2,
                _ => 1,
            };
            h_flex()
                .flex_none()
                .w(px(14.))
                .h(px(12.))
                .gap(px(2.))
                .items_end()
                .children((1..=3).map(|i| {
                    div()
                        .w(px(3.))
                        .h(px(3. + 3. * i as f32))
                        .rounded(px(1.))
                        .bg(if i <= level { fg } else { muted.opacity(0.35) })
                }))
                .into_any_element()
        }
    }
}

fn label_chip(text: &str, cx: &App) -> AnyElement {
    h_flex()
        .flex_none()
        .gap_1()
        .items_center()
        .px_1p5()
        .rounded_full()
        .border_1()
        .border_color(theme::hairline(cx))
        .text_xs()
        .text_color(cx.theme().muted_foreground)
        .child(div().size(px(6.)).rounded_full().bg(theme::accent(cx)))
        .child(text.to_string())
        .into_any_element()
}

fn mono(text: impl Into<SharedString>, cx: &App) -> gpui_kit::Div {
    div()
        .font_family(cx.theme().mono_font_family.clone())
        .text_xs()
        .child(text.into())
}

/// An assignee's initials: a circle for a person, a rounded square for an
/// agent (shape, not colour, tells them apart).
fn avatar(name: &str, agent: bool, cx: &App) -> AnyElement {
    div()
        .id(SharedString::from(format!("bav-{name}")))
        .flex_none()
        .size(px(18.))
        .when(agent, |d| d.rounded(px(4.)))
        .when(!agent, |d| d.rounded_full())
        .border_1()
        .border_color(theme::hairline(cx))
        .bg(theme::surface_raised(cx))
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(9.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(cx.theme().foreground)
        .child(logic::initials(name))
        .tooltip({
            let tip = if agent {
                format!("{name} (agent)")
            } else {
                name.to_string()
            };
            move |window, cx| gpui_kit::component::tooltip::Tooltip::new(tip.clone()).build(window, cx)
        })
        .into_any_element()
}

/// Empty slot the width of an avatar, so columns line up.
fn no_avatar() -> AnyElement {
    div().flex_none().w(px(18.)).into_any_element()
}

/// The estimate in a small box ("3"), or nothing.
fn estimate_box(e: Option<u8>, cx: &App) -> AnyElement {
    div()
        .flex_none()
        .w(px(20.))
        .h(px(16.))
        .when_some(e, |d, e| {
            d.rounded(px(3.))
                .border_1()
                .border_color(theme::hairline(cx))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(10.))
                .text_color(cx.theme().muted_foreground)
                .child(e.to_string())
        })
        .into_any_element()
}

fn who(a: Actor) -> &'static str {
    match a {
        Actor::You => "You",
        Actor::Agent => "Agent",
    }
}

impl Render for WorktreeBoard {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.loaded && !self.loading {
            self.reload(cx);
        }
        if self.panel && !self.review {
            self.sync_note(window, cx);
        }
        let body = if self.review && self.selected_row().is_some_and(|r| r.entry.is_some()) {
            self.render_review(cx)
        } else {
            self.render_main(cx)
        };
        v_flex()
            .id("worktree-board")
            .key_context("WorktreeBoard")
            .track_focus(&self.focus_handle)
            .on_key_down(
                cx.listener(|this, ev: &KeyDownEvent, window, cx| this.on_key(ev, window, cx)),
            )
            .size_full()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(self.render_top(cx))
            .when(!self.marked.is_empty() && !self.review, |d| {
                d.child(self.render_bulk(cx))
            })
            .child(div().flex_1().min_h_0().child(body))
            .child(self.render_hints(cx))
    }
}

impl WorktreeBoard {
    fn assignee_avatar(&self, row: &Row, cx: &App) -> AnyElement {
        match &row.assignee {
            Some(a) => {
                let agent = self
                    .data
                    .member(a)
                    .is_some_and(|m| m.kind == board_store::MemberKind::Agent);
                avatar(a, agent, cx)
            }
            None => no_avatar(),
        }
    }

    /// Cycle name, dates, progress and its buttons, on the tab row.
    fn render_cycle_bar(&self, rows: &[Row], cx: &mut Context<Self>) -> AnyElement {
        let t = cx.theme().clone();
        let now = board_store::now();
        let Some(c) = self.data.current_cycle(now).cloned() else {
            let next = self.data.next_cycle(now).cloned();
            return h_flex()
                .flex_none()
                .gap_2()
                .items_center()
                .text_xs()
                .text_color(t.muted_foreground)
                .when_some(next, |d, n| {
                    d.child(format!("{} {}", n.name, logic::cycle_dates(&n, now)))
                })
                .child(
                    Button::new("bv-cycle-start")
                        .xsmall()
                        .ghost()
                        .icon(IconName::Plus)
                        .label("Start cycle…")
                        .tooltip("Time-box the work, like a sprint")
                        .on_click(
                            cx.listener(|this, _, window, cx| this.open_start_cycle(window, cx)),
                        ),
                )
                .into_any_element();
        };
        let stats = logic::cycle_stats(rows, c.id);
        let (done, total) = stats.progress();
        let frac = stats.fraction();
        h_flex()
            .flex_none()
            .gap_2()
            .items_center()
            .text_xs()
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(c.name.clone()),
            )
            .child(
                div()
                    .text_color(t.muted_foreground)
                    .child(logic::cycle_dates(&c, now)),
            )
            .child(
                div()
                    .w(px(72.))
                    .h(px(6.))
                    .rounded_full()
                    .bg(theme::hairline(cx))
                    .child(
                        div()
                            .h_full()
                            .rounded_full()
                            .bg(theme::added(cx))
                            .w(px(72. * frac.clamp(0., 1.))),
                    ),
            )
            .child(
                div()
                    .text_color(t.muted_foreground)
                    .child(format!("{done} / {total} {} landed", stats.unit())),
            )
            .child(
                Button::new("bv-cycle-next")
                    .xsmall()
                    .ghost()
                    .icon(IconName::Plus)
                    .tooltip("Plan the next cycle")
                    .on_click(cx.listener(|this, _, window, cx| this.open_start_cycle(window, cx))),
            )
            .child(
                Button::new("bv-cycle-end")
                    .xsmall()
                    .ghost()
                    .label("End")
                    .tooltip("End this cycle now; unfinished work moves to the next")
                    .on_click(cx.listener(|this, _, _, cx| this.end_cycle(cx))),
            )
            .into_any_element()
    }

    // ------------------------------------------------------------- top

    fn render_top(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.theme().clone();
        let rows = self.rows();
        let live = rows.iter().filter(|r| r.entry.is_some()).count();
        let inbox = rows
            .iter()
            .filter(|r| r.entry.is_some() && r.unread)
            .count();
        let ready = rows.iter().filter(|r| r.status == Status::Approved).count();
        let ctx = self.ctx();
        let mine = rows
            .iter()
            .filter(|r| {
                r.entry.is_some()
                    && r.assignee
                        .as_deref()
                        .is_some_and(|a| a.eq_ignore_ascii_case(&ctx.me))
            })
            .count();
        let cycle_tab = self
            .data
            .current_cycle(board_store::now())
            .map(|c| (c.name.clone(), rows.iter().filter(|r| r.entry.is_some() && r.cycle == Some(c.id)).count()));
        let tab = |id: SharedString,
                   label: String,
                   count: Option<usize>,
                   sel: ViewSel,
                   cx: &mut Context<Self>| {
            let on = self.view == sel;
            h_flex()
                .id(id)
                .flex_none()
                .h(px(24.))
                .px_2()
                .gap_1()
                .items_center()
                .rounded(px(5.))
                .text_xs()
                .cursor_pointer()
                .when(on, |d| {
                    d.bg(theme::surface_raised(cx))
                        .border_1()
                        .border_color(theme::hairline(cx))
                        .text_color(t.foreground)
                })
                .when(!on, |d| {
                    d.text_color(t.muted_foreground)
                        .hover(|d| d.bg(t.list_hover))
                })
                .child(label)
                .when_some(count.filter(|c| *c > 0), |d, c| {
                    d.child(div().text_color(t.muted_foreground).child(c.to_string()))
                })
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    window.focus(&this.focus_handle, cx);
                    this.set_view(sel, cx)
                }))
        };
        let mut tabs: Vec<AnyElement> = vec![
            tab("bv-all".into(), "All".into(), Some(live), ViewSel::All, cx).into_any_element(),
            tab(
                "bv-inbox".into(),
                "Inbox".into(),
                Some(inbox),
                ViewSel::Inbox,
                cx,
            )
            .into_any_element(),
            tab(
                "bv-ready".into(),
                "Ready to land".into(),
                Some(ready),
                ViewSel::Ready,
                cx,
            )
            .into_any_element(),
            tab(
                "bv-mine".into(),
                "My work".into(),
                Some(mine),
                ViewSel::Mine,
                cx,
            )
            .into_any_element(),
        ];
        if let Some((name, n)) = cycle_tab {
            tabs.push(tab("bv-cycle".into(), name, Some(n), ViewSel::Cycle, cx).into_any_element());
        }
        for (i, v) in self.data.views.iter().enumerate() {
            let el = tab(
                format!("bv-saved-{i}").into(),
                v.name.clone(),
                None,
                ViewSel::Saved(i),
                cx,
            );
            let el = el.when(self.view == ViewSel::Saved(i), |d| {
                d.child(
                    div()
                        .id(("bv-del", i))
                        .px_0p5()
                        .text_color(t.muted_foreground)
                        .hover(|d| d.text_color(t.foreground))
                        .child("×")
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            cx.stop_propagation();
                            this.delete_view(i, cx)
                        })),
                )
            });
            tabs.push(el.into_any_element());
        }
        let layout_icon = match self.layout {
            Layout::List => IconName::Columns2,
            Layout::Board => IconName::List,
        };
        v_flex()
            .flex_none()
            .border_b_1()
            .border_color(theme::hairline(cx))
            .bg(theme::surface_chrome(cx))
            .child(
                h_flex()
                    .h(theme::HEADER_H)
                    .px(theme::PAD_X)
                    .gap_2()
                    .items_center()
                    .child(
                        Icon::new(IconName::Layers)
                            .size(px(15.))
                            .text_color(t.muted_foreground),
                    )
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Worktrees"),
                    )
                    .child(
                        Button::new("bv-base")
                            .xsmall()
                            .ghost()
                            .label(format!("vs {}", self.base_name()))
                            .tooltip("Branch the worktrees are compared with and land on")
                            .on_click(
                                cx.listener(|this, _, window, cx| this.open_base(window, cx)),
                            ),
                    )
                    .when_some(self.busy.clone(), |d, b| {
                        d.child(div().text_xs().text_color(t.muted_foreground).child(b))
                    })
                    .child(div().flex_1())
                    .child(
                        div().w(px(240.)).child(
                            Input::new(&self.inputs.search)
                                .aria_label("Filter worktrees")
                                .small()
                                .cleanable(true)
                                .prefix(
                                    Icon::new(IconName::Search)
                                        .size(px(13.))
                                        .text_color(t.muted_foreground),
                                ),
                        ),
                    )
                    .child(
                        Button::new("bv-start-agent")
                            .xsmall()
                            .primary()
                            .icon(IconName::Plus)
                            .label("Start agent")
                            .tooltip("New worktree + branch per agent, run it, connect MCP (N)")
                            .on_click(
                                cx.listener(|this, _, window, cx| {
                                    this.open_start_agent(window, cx)
                                }),
                            ),
                    )
                    .child(
                        Button::new("bv-add-issues")
                            .xsmall()
                            .ghost()
                            .icon(IconName::CircleDot)
                            .label("Issues")
                            .tooltip("Put GitHub or Linear issues on the board, then start agents on them")
                            .on_click(
                                cx.listener(|this, _, window, cx| this.open_add_issues(window, cx)),
                            ),
                    )
                    .child(
                        Button::new("bv-cleanup")
                            .xsmall()
                            .ghost()
                            .icon(IconName::Trash)
                            .label("Clean up…")
                            .tooltip("Remove merged, idle or large worktrees with their branches")
                            .on_click(
                                cx.listener(|this, _, window, cx| this.open_cleanup(window, cx)),
                            ),
                    )
                    .child(
                        Button::new("bv-save-view")
                            .xsmall()
                            .ghost()
                            .icon(IconName::Plus)
                            .tooltip("Save this filter as a view")
                            .on_click(
                                cx.listener(|this, _, window, cx| this.open_save_view(window, cx)),
                            ),
                    )
                    .child(
                        Button::new("bv-layout")
                            .xsmall()
                            .ghost()
                            .icon(layout_icon)
                            .tooltip(match self.layout {
                                Layout::List => "Show as board (V)",
                                Layout::Board => "Show as list (V)",
                            })
                            .on_click(cx.listener(|this, _, _, cx| this.toggle_layout(cx))),
                    )
                    .child(
                        Button::new("bv-mcp")
                            .xsmall()
                            .ghost()
                            .icon(IconName::Bot)
                            .tooltip("Copy the command that connects agents (fuji mcp)")
                            .on_click(cx.listener(|this, _, _, cx| this.copy_mcp(cx))),
                    )
                    .child(
                        Button::new("bv-refresh")
                            .xsmall()
                            .ghost()
                            .icon(IconName::RefreshCw)
                            .loading(self.loading)
                            .disabled(self.loading)
                            .tooltip("Refresh")
                            .on_click(cx.listener(|this, _, _, cx| this.reload(cx))),
                    ),
            )
            .child(
                h_flex()
                    .h(px(32.))
                    .px(theme::PAD_X)
                    .gap_1()
                    .items_center()
                    .child(
                        h_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_1()
                            .items_center()
                            .overflow_hidden()
                            .children(tabs),
                    )
                    .child(self.render_cycle_bar(&rows, cx)),
            )
            .into_any_element()
    }

    fn render_bulk(&self, cx: &mut Context<Self>) -> AnyElement {
        let n = self.marked.len();
        h_flex()
            .flex_none()
            .h(px(34.))
            .px(theme::PAD_X)
            .gap_2()
            .items_center()
            .border_b_1()
            .border_color(theme::hairline(cx))
            .bg(theme::surface_raised(cx))
            .text_xs()
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(format!("{n} selected")),
            )
            .child(
                Button::new("bulk-approve")
                    .xsmall()
                    .outline()
                    .label("Approve")
                    .on_click(
                        cx.listener(|this, _, _, cx| this.set_verdict(Verdict::Approved, cx)),
                    ),
            )
            .child(
                Button::new("bulk-changes")
                    .xsmall()
                    .outline()
                    .label("Request changes")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.set_verdict(Verdict::ChangesRequested, cx)
                    })),
            )
            .child(
                Button::new("bulk-labels")
                    .xsmall()
                    .outline()
                    .label("Labels…")
                    .on_click(cx.listener(|this, _, window, cx| this.open_labels(window, cx))),
            )
            .child(
                Button::new("bulk-assign")
                    .xsmall()
                    .outline()
                    .label("Assign…")
                    .on_click(cx.listener(|this, _, window, cx| this.open_assign(window, cx))),
            )
            .child(
                Button::new("bulk-estimate")
                    .xsmall()
                    .outline()
                    .label("Estimate")
                    .tooltip("Next estimate (P)")
                    .on_click(cx.listener(|this, _, _, cx| this.cycle_estimate(cx))),
            )
            .child(
                Button::new("bulk-cycle")
                    .xsmall()
                    .outline()
                    .label("Cycle")
                    .tooltip("Add to or remove from the current cycle (Y)")
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_cycle(cx))),
            )
            .child(
                Button::new("bulk-read")
                    .xsmall()
                    .outline()
                    .label("Mark read / unread")
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_read(cx))),
            )
            .when(n == 2, |d| {
                d.child(
                    Button::new("bulk-compare")
                        .xsmall()
                        .outline()
                        .icon(IconName::GitCompare)
                        .label("Compare")
                        .tooltip("Diff the two branches (=)")
                        .on_click(cx.listener(|this, _, _, cx| this.compare(cx))),
                )
            })
            .child(
                Button::new("bulk-land")
                    .xsmall()
                    .outline()
                    .label("Land…")
                    .on_click(cx.listener(|this, _, window, cx| this.open_land(window, cx))),
            )
            .child(
                Button::new("bulk-remove")
                    .xsmall()
                    .outline()
                    .label("Remove…")
                    .on_click(cx.listener(|this, _, window, cx| this.open_remove(window, cx))),
            )
            .child(div().flex_1())
            .child(
                Button::new("bulk-clear")
                    .xsmall()
                    .ghost()
                    .label("Clear")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.marked.clear();
                        cx.notify()
                    })),
            )
            .into_any_element()
    }

    fn render_hints(&self, cx: &App) -> AnyElement {
        let t = cx.theme();
        let on_issue = !self.review
            && self
                .selected
                .as_deref()
                .is_some_and(|k| self.data.issue_card(k).is_some());
        let pairs: &[(&str, &str)] = if on_issue {
            &[
                ("j k", "move"),
                ("↩", "start agent"),
                ("Space", "details"),
                ("o", "open"),
                ("d", "remove card"),
                ("/", "filter"),
            ]
        } else if self.review {
            &[
                ("Esc", "back"),
                ("a", "approve"),
                ("r", "request changes"),
                ("m", "land"),
                ("c", "copy for agent"),
            ]
        } else {
            &[
                ("j k", "move"),
                ("↩", "review"),
                ("Space", "details"),
                ("x", "select"),
                ("a / r", "approve / changes"),
                ("0-4", "priority"),
                ("w", "assign"),
                ("p", "estimate"),
                ("y", "cycle"),
                ("l", "labels"),
                ("m", "land"),
                ("d", "remove"),
                ("/", "filter"),
            ]
        };
        h_flex()
            .flex_none()
            .h(px(24.))
            .px(theme::PAD_X)
            .gap_3()
            .items_center()
            .border_t_1()
            .border_color(theme::hairline(cx))
            .text_xs()
            .text_color(t.muted_foreground)
            .overflow_hidden()
            .children(pairs.iter().map(|(k, what)| {
                h_flex()
                    .flex_none()
                    .gap_1()
                    .items_center()
                    .child(crate::ui::kbd(*k, cx))
                    .child(*what)
            }))
            .into_any_element()
    }

    // ------------------------------------------------------------- main

    fn render_main(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let rows = self.rows();
        let groups = logic::group(&rows, &self.filter(cx));
        let content: AnyElement = if let Some(e) = &self.error
            && self.entries.is_empty()
        {
            crate::ui::empty_state(
                IconName::TriangleAlert,
                "Couldn't read the worktrees",
                Some(e.clone()),
                cx,
            )
            .into_any_element()
        } else if !self.loaded {
            crate::ui::empty_state(IconName::Layers, "Loading worktrees…", None, cx)
                .into_any_element()
        } else if rows.is_empty() {
            crate::ui::empty_state(
                IconName::FolderGit2,
                "No worktrees besides this one",
                Some(
                    "Each coding agent works in its own git worktree; they show up here. \
                     Press N (Start agent) to give a task to one or more agents, put GitHub \
                     or Linear issues here with Issues, or create a worktree with \
                     `git worktree add ../name -b name`."
                        .into(),
                ),
                cx,
            )
            .into_any_element()
        } else if groups.is_empty() {
            crate::ui::empty_state(
                IconName::Search,
                if self.view == ViewSel::Inbox {
                    "Inbox zero"
                } else if self.view == ViewSel::Cycle {
                    "Nothing planned in this cycle"
                } else {
                    "Nothing matches"
                },
                Some(
                    if self.view == ViewSel::Inbox {
                        "Nothing changed since you last looked."
                    } else {
                        "Filter words also take label:ui, p:urgent, is:approved, is:unread, @me, cycle:current."
                    }
                    .into(),
                ),
                cx,
            )
            .into_any_element()
        } else {
            match self.layout {
                Layout::List => self.render_list(&rows, &groups, cx),
                Layout::Board => self.render_columns(&rows, &groups, cx),
            }
        };
        let panel = if self.panel {
            self.selected_row().map(|r| self.render_panel(&r, cx))
        } else {
            None
        };
        h_flex()
            .size_full()
            .child(div().flex_1().min_w_0().h_full().child(content))
            .when_some(panel, |d, p| d.child(p))
            .into_any_element()
    }

    fn render_list(
        &self,
        rows: &[Row],
        groups: &[(Status, Vec<usize>)],
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = cx.theme().clone();
        let mut children: Vec<AnyElement> = Vec::new();
        for (status, idx) in groups {
            children.push(
                h_flex()
                    .h(px(30.))
                    .px(theme::PAD_X)
                    .gap_2()
                    .items_center()
                    .bg(theme::surface_side(cx))
                    .border_b_1()
                    .border_color(theme::hairline(cx))
                    .text_xs()
                    .child(
                        div()
                            .text_color(status_color(*status, cx))
                            .child(status.glyph()),
                    )
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(status.label()),
                    )
                    .child(
                        div()
                            .text_color(t.muted_foreground)
                            .child(idx.len().to_string()),
                    )
                    .when(logic::points(rows, idx) > 0, |d| {
                        d.child(
                            div()
                                .text_color(t.muted_foreground)
                                .child(format!("· {} pts", logic::points(rows, idx))),
                        )
                    })
                    .into_any_element(),
            );
            for &i in idx {
                children.push(self.render_row(&rows[i], cx));
            }
        }
        div()
            .id("board-rows")
            .size_full()
            .overflow_y_scrollbar()
            .child(v_flex().children(children))
            .into_any_element()
    }

    fn render_row(&self, row: &Row, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.theme().clone();
        let muted = t.muted_foreground;
        let selected = self.selected.as_deref() == Some(row.key.as_str());
        let marked = self.marked.contains(&row.key);
        let key = row.key.clone();
        let key2 = row.key.clone();
        let key3 = row.key.clone();
        let now = board_store::now();
        let ci = self.ci_of(row);
        let e = row.entry.as_ref();
        let conflicts = e.and_then(|e| e.conflicts.as_ref()).map_or(0, |c| c.len());
        let dirty = e.map_or(0, |e| e.dirty());
        h_flex()
            .id(SharedString::from(format!("brow-{}", row.key)))
            .relative()
            .h(px(ROW_H))
            .px(theme::PAD_X)
            .gap_2()
            .items_center()
            .text_sm()
            .border_b_1()
            .border_color(theme::hairline(cx).opacity(0.5))
            .cursor_pointer()
            .when(selected, |d| {
                d.bg(t.list_active)
                    .child(crate::ui::graph_selection_bar(cx))
            })
            .when(!selected, |d| d.hover(|d| d.bg(t.list_hover)))
            .on_click(cx.listener(move |this, ev: &ClickEvent, window, cx| {
                window.focus(&this.focus_handle, cx);
                if ev.click_count() >= 2 {
                    this.select(key.clone(), cx);
                    this.open_review(cx);
                } else {
                    this.open_panel(key.clone(), cx);
                }
            }))
            // Mark box.
            .child(
                div()
                    .id(SharedString::from(format!("bmark-{}", row.key)))
                    .flex_none()
                    .w(px(14.))
                    .text_xs()
                    .text_color(if marked {
                        theme::accent(cx)
                    } else {
                        muted.opacity(0.6)
                    })
                    .child(if row.landed.is_some() || row.status == Status::Todo {
                        " "
                    } else if marked {
                        "■"
                    } else {
                        "□"
                    })
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        cx.stop_propagation();
                        this.toggle_mark(key2.clone(), cx)
                    })),
            )
            .child(priority_icon(row.priority, cx))
            .child(
                div()
                    .flex_none()
                    .w(px(14.))
                    .text_color(status_color(row.status, cx))
                    .child(row.status.glyph()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(140.))
                    .truncate()
                    .when(row.unread, |d| d.font_weight(FontWeight::SEMIBOLD))
                    .child(row.title.clone()),
            )
            .children(self.agent_chip(row, cx))
            .children(row.labels.iter().take(2).map(|l| label_chip(l, cx)))
            .child(
                mono(
                    match (&row.landed, &row.issue) {
                        (Some(l), _) => l.branch.clone(),
                        (None, Some(i)) if row.status == Status::Todo => {
                            i.source.label().to_string()
                        }
                        _ => row.key.clone(),
                    },
                    cx,
                )
                .flex_shrink(1.)
                .min_w(px(40.))
                .max_w(px(180.))
                .truncate()
                .text_color(muted),
            )
            .when(conflicts > 0, |d| {
                d.child(
                    div()
                        .flex_none()
                        .text_xs()
                        .text_color(theme::conflict(cx))
                        .child(format!("⚠ {conflicts}")),
                )
            })
            .when(dirty > 0, |d| {
                d.child(
                    div()
                        .flex_none()
                        .text_xs()
                        .text_color(theme::modified(cx))
                        .child(format!("✎ {dirty}")),
                )
            })
            .when(row.open_comments > 0, |d| {
                d.child(
                    h_flex()
                        .flex_none()
                        .gap_0p5()
                        .items_center()
                        .text_xs()
                        .text_color(muted)
                        .child(Icon::new(IconName::MessageSquare).size(px(12.)))
                        .child(row.open_comments.to_string()),
                )
            })
            .when(!ci.glyph().is_empty() && ci != Ci::NotPushed, |d| {
                d.child(
                    div()
                        .flex_none()
                        .text_xs()
                        .text_color(ci_color(ci, cx))
                        .child(ci.glyph())
                        .id(SharedString::from(format!("bci-{key3}")))
                        .cursor_pointer()
                        .tooltip(move |window, cx| {
                            gpui_kit::component::tooltip::Tooltip::new(format!(
                                "{}: show the runs",
                                ci.label()
                            ))
                            .build(window, cx)
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            let branch = key3.clone();
                            this.repo_view
                                .update(cx, |rv, cx| rv.show_ci(Some(branch), cx));
                        })),
                )
            })
            .when_some(e, |d, e| {
                d.child(
                    mono(format!("+{} −{}", e.stat.insertions, e.stat.deletions), cx)
                        .flex_none()
                        .w(px(84.))
                        .text_color(muted),
                )
                .child(
                    mono(format!("↑{} ↓{}", e.ahead(), e.behind()), cx)
                        .flex_none()
                        .w(px(64.))
                        .text_color(muted),
                )
            })
            .child(estimate_box(row.estimate, cx))
            .child(self.assignee_avatar(row, cx))
            .child(
                div()
                    .flex_none()
                    .w(px(30.))
                    .text_xs()
                    .text_color(muted)
                    .child(logic::age(row.updated, now)),
            )
            .child(
                div()
                    .flex_none()
                    .size(px(6.))
                    .rounded_full()
                    .when(row.unread, |d| d.bg(theme::accent(cx))),
            )
            .into_any_element()
    }

    fn render_columns(
        &self,
        rows: &[Row],
        groups: &[(Status, Vec<usize>)],
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = cx.theme().clone();
        let cols = groups.iter().map(|(status, idx)| {
            v_flex()
                .flex_none()
                .w(px(CARD_W))
                .h_full()
                .gap_2()
                .child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .text_xs()
                        .child(
                            div()
                                .text_color(status_color(*status, cx))
                                .child(status.glyph()),
                        )
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(status.label()),
                        )
                        .child(
                            div()
                                .text_color(t.muted_foreground)
                                .child(idx.len().to_string()),
                        )
                        .when(logic::points(rows, idx) > 0, |d| {
                            d.child(
                                div()
                                    .text_color(t.muted_foreground)
                                    .child(format!("· {} pts", logic::points(rows, idx))),
                            )
                        }),
                )
                .children(idx.iter().map(|&i| self.render_card(&rows[i], cx)))
        });
        div()
            .id("board-columns")
            .size_full()
            .overflow_x_scrollbar()
            .child(
                h_flex()
                    .id("board-columns-inner")
                    .h_full()
                    .p_3()
                    .gap_3()
                    .items_start()
                    .overflow_y_scrollbar()
                    .children(cols),
            )
            .into_any_element()
    }

    /// "? needs you" / "✓ done" for an agent working in the row's
    /// worktree (in a Fuji terminal or the agent chat); clicking shows it.
    fn agent_chip(&self, row: &Row, cx: &mut Context<Self>) -> Option<AnyElement> {
        let path = &row.entry.as_ref()?.worktree.path;
        let rv = self.repo_view.read(cx);
        let all = rv.agent_attention();
        if all.is_empty() {
            return None;
        }
        let worktrees: Vec<&std::path::Path> =
            rv.model().worktrees.iter().map(|w| w.path.as_path()).collect();
        let found = crate::agent_alerts::for_worktree(all, path, &worktrees)?;
        let (kind, target) = (found.kind, found.target);
        let color = match kind {
            crate::agent_alerts::AlertKind::NeedsYou => theme::modified(cx),
            crate::agent_alerts::AlertKind::Finished => theme::accent(cx),
        };
        Some(
            div()
                .id(SharedString::from(format!("bagent-{}", row.key)))
                .flex_none()
                .px_1()
                .rounded(px(3.))
                .border_1()
                .border_color(color.opacity(0.6))
                .text_xs()
                .text_color(color)
                .child(format!("{} {}", kind.glyph(), kind.word()))
                .tooltip(|window, cx| {
                    gpui_kit::component::tooltip::Tooltip::new("Show this agent").build(window, cx)
                })
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    cx.stop_propagation();
                    this.repo_view
                        .update(cx, |rv, cx| rv.show_agent(target, window, cx));
                }))
                .into_any_element(),
        )
    }

    fn render_card(&self, row: &Row, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.theme().clone();
        let selected = self.selected.as_deref() == Some(row.key.as_str());
        let key = row.key.clone();
        let ci = self.ci_of(row);
        let now = board_store::now();
        v_flex()
            .id(SharedString::from(format!("bcard-{}", row.key)))
            .p_2()
            .gap_1()
            .rounded(px(6.))
            .border_1()
            .border_color(if selected {
                theme::accent(cx)
            } else {
                theme::hairline(cx)
            })
            .bg(theme::surface_raised(cx))
            .cursor_pointer()
            .on_click(cx.listener(move |this, ev: &ClickEvent, window, cx| {
                window.focus(&this.focus_handle, cx);
                if ev.click_count() >= 2 {
                    this.select(key.clone(), cx);
                    this.open_review(cx);
                } else {
                    this.open_panel(key.clone(), cx);
                }
            }))
            .child(
                h_flex()
                    .gap_1p5()
                    .items_center()
                    .text_xs()
                    .text_color(t.muted_foreground)
                    .child(
                        mono(
                            match &row.issue {
                                Some(i) if row.status == Status::Todo => {
                                    i.source.label().to_string()
                                }
                                _ => row.key.clone(),
                            },
                            cx,
                        )
                        .flex_1()
                        .min_w_0()
                        .truncate(),
                    )
                    .children(self.agent_chip(row, cx))
                    .child(estimate_box(row.estimate, cx))
                    .child(priority_icon(row.priority, cx))
                    .when(row.assignee.is_some(), |d| d.child(self.assignee_avatar(row, cx)))
                    .when(row.unread, |d| {
                        d.child(div().size(px(6.)).rounded_full().bg(theme::accent(cx)))
                    }),
            )
            .child(
                div()
                    .text_sm()
                    .when(row.unread, |d| d.font_weight(FontWeight::SEMIBOLD))
                    .line_clamp(2)
                    .child(row.title.clone()),
            )
            .when(!row.labels.is_empty(), |d| {
                d.child(
                    h_flex()
                        .gap_1()
                        .flex_wrap()
                        .children(row.labels.iter().map(|l| label_chip(l, cx))),
                )
            })
            .child(
                h_flex()
                    .flex_wrap()
                    .gap_x_2()
                    .items_center()
                    .text_xs()
                    .text_color(t.muted_foreground)
                    .when_some(row.entry.as_ref(), |d, e| {
                        d.child(mono(
                            format!("+{} −{}", e.stat.insertions, e.stat.deletions),
                            cx,
                        ))
                        .child(mono(format!("↑{} ↓{}", e.ahead(), e.behind()), cx))
                        .when(e.has_conflicts(), |d| {
                            d.child(div().text_color(theme::conflict(cx)).child("⚠ conflicts"))
                        })
                    })
                    .when(!ci.glyph().is_empty() && ci != Ci::NotPushed, |d| {
                        d.child(div().text_color(ci_color(ci, cx)).child(format!(
                            "{} {}",
                            ci.glyph(),
                            ci.label()
                        )))
                    })
                    .child(div().flex_1())
                    .child(logic::age(row.updated, now)),
            )
            .into_any_element()
    }

    // ------------------------------------------------------------ panel

    fn render_panel(&self, row: &Row, cx: &mut Context<Self>) -> AnyElement {
        if row.status == Status::Todo
            && let Some(issue) = &row.issue
        {
            return self.render_issue_panel(issue, cx);
        }
        let t = cx.theme().clone();
        let muted = t.muted_foreground;
        let meta = self.data.item(&row.key);
        let now = board_store::now();
        let live = row.entry.is_some();
        let prop = |label: &'static str, value: AnyElement| {
            h_flex()
                .min_h(px(24.))
                .gap_2()
                .items_center()
                .text_xs()
                .child(div().flex_none().w(px(96.)).text_color(muted).child(label))
                .child(div().flex_1().min_w_0().child(value))
                .into_any_element()
        };
        let header = h_flex()
            .h(theme::HEADER_H)
            .flex_none()
            .px(theme::PAD_X)
            .gap_2()
            .items_center()
            .border_b_1()
            .border_color(theme::hairline(cx))
            .child(
                div()
                    .text_color(status_color(row.status, cx))
                    .child(row.status.glyph()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(row.title.clone()),
            )
            .child(
                Button::new("bp-close")
                    .xsmall()
                    .ghost()
                    .icon(IconName::X)
                    .tooltip("Close (Esc)")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.panel = false;
                        cx.notify()
                    })),
            );

        let mut body = v_flex().p(theme::PAD_X).gap_3();

        if live {
            let approved = matches!(row.status, Status::Approved);
            let changes = matches!(row.status, Status::ChangesRequested);
            body = body.child(
                h_flex()
                    .gap_1()
                    .flex_wrap()
                    .child(
                        Button::new("bp-review")
                            .small()
                            .primary()
                            .icon(IconName::Columns2)
                            .label("Review diff")
                            .tooltip("Enter")
                            .on_click(cx.listener(|this, _, _, cx| this.open_review(cx))),
                    )
                    .child(
                        Button::new("bp-approve")
                            .small()
                            .outline()
                            .label(if approved { "✓ Approved" } else { "Approve" })
                            .selected(approved)
                            .tooltip("A")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.set_verdict(Verdict::Approved, cx)
                            })),
                    )
                    .child(
                        Button::new("bp-changes")
                            .small()
                            .outline()
                            .label(if changes {
                                "↺ Changes requested"
                            } else {
                                "Request changes"
                            })
                            .selected(changes)
                            .tooltip("R")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.set_verdict(Verdict::ChangesRequested, cx)
                            })),
                    )
                    .child(
                        Button::new("bp-land")
                            .small()
                            .outline()
                            .icon(IconName::GitMerge)
                            .label(format!("Land on {}…", self.base_name()))
                            .tooltip("M")
                            .on_click(
                                cx.listener(|this, _, window, cx| this.open_land(window, cx)),
                            ),
                    ),
            );
            body =
                body.child(
                    h_flex()
                        .gap_1()
                        .flex_wrap()
                        .child(
                            Button::new("bp-send")
                                .xsmall()
                                .ghost()
                                .icon(IconName::Send)
                                .label("Send review to agent")
                                .tooltip("S: to the agent running in this worktree")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.send_review(window, cx)
                                })),
                        )
                        .child(
                            Button::new("bp-copy")
                                .xsmall()
                                .ghost()
                                .icon(IconName::Bot)
                                .label("Copy review for agent")
                                .tooltip("C")
                                .on_click(cx.listener(|this, _, _, cx| this.copy_review(cx))),
                        )
                        .child(
                            Button::new("bp-tab")
                                .xsmall()
                                .ghost()
                                .icon(IconName::FolderGit2)
                                .label("Open")
                                .tooltip("Open in a new tab (O)")
                                .on_click(cx.listener(|this, _, _, cx| this.open_in_tab(cx))),
                        )
                        .child(
                            Button::new("bp-editor")
                                .xsmall()
                                .ghost()
                                .icon(IconName::Pencil)
                                .label("Editor")
                                .tooltip("E")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.open_in_editor(window, cx)
                                })),
                        )
                        .child(
                            Button::new("bp-term")
                                .xsmall()
                                .ghost()
                                .icon(IconName::Terminal)
                                .label("Terminal")
                                .tooltip("T")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.open_in_terminal(window, cx)
                                })),
                        )
                        .child(
                            Button::new("bp-live")
                                .xsmall()
                                .ghost()
                                .icon(IconName::Columns2)
                                .label("Live diff")
                                .tooltip("Its terminal beside a diff that updates as files change")
                                .on_click(
                                    cx.listener(|this, _, window, cx| this.watch_live(window, cx)),
                                ),
                        )
                        .when_some(self.selected_path(), |row, path| {
                            let rv = self.repo_view.downgrade();
                            row.child(
                                Button::new("bp-run")
                                    .xsmall()
                                    .ghost()
                                    .icon(IconName::Play)
                                    .label("Run")
                                    .tooltip("Run, set up or open this worktree's dev server")
                                    .dropdown_menu(move |m, _, cx| {
                                        crate::run::menu(m, rv.clone(), path.clone(), cx)
                                    }),
                            )
                        })
                        .child(
                            Button::new("bp-remove")
                                .xsmall()
                                .ghost()
                                .icon(IconName::Trash)
                                .label("Remove…")
                                .tooltip("D")
                                .on_click(
                                    cx.listener(|this, _, window, cx| this.open_remove(window, cx)),
                                ),
                        ),
                );
        }

        // Agent report.
        if let Some(a) = meta.and_then(|m| m.agent.as_ref()) {
            let blocked = a.state == board_store::AgentState::Blocked;
            body = body.child(
                v_flex()
                    .gap_1()
                    .p_2()
                    .rounded(px(6.))
                    .border_1()
                    .border_color(if blocked {
                        theme::modified(cx)
                    } else {
                        theme::hairline(cx)
                    })
                    .bg(theme::surface_raised(cx))
                    .child(
                        h_flex()
                            .gap_1p5()
                            .items_center()
                            .text_xs()
                            .child(Icon::new(IconName::Bot).size(px(13.)))
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(if a.agent.is_empty() {
                                        logic::agent_line(a.state).to_string()
                                    } else {
                                        format!(
                                            "{} · {}",
                                            a.agent,
                                            logic::agent_line(a.state)
                                        )
                                    }),
                            )
                            .child(div().flex_1())
                            .child(div().text_color(muted).child(logic::age(a.at, now))),
                    )
                    .when(!a.summary.is_empty(), |d| {
                        d.child(div().text_sm().child(a.summary.clone()))
                    }),
            );
        }

        // Properties.
        let mut props: Vec<AnyElement> = vec![prop(
            "Status",
            h_flex()
                .gap_1()
                .child(
                    div()
                        .text_color(status_color(row.status, cx))
                        .child(row.status.glyph()),
                )
                .child(row.status.label())
                .into_any_element(),
        )];
        if live {
            let current = row.priority;
            props.push(prop(
                "Priority",
                h_flex()
                    .gap_0p5()
                    .children(Priority::ALL.into_iter().map(|p| {
                        Button::new(SharedString::from(format!("bp-prio-{}", p.label())))
                            .xsmall()
                            .ghost()
                            .label(p.label())
                            .selected(p == current)
                            .tooltip(format!("Key {}", p.rank()))
                            .on_click(cx.listener(move |this, _, _, cx| this.set_priority(p, cx)))
                    }))
                    .flex_wrap()
                    .into_any_element(),
            ));
            props.push(prop(
                "Labels",
                h_flex()
                    .gap_1()
                    .flex_wrap()
                    .items_center()
                    .children(row.labels.iter().map(|l| label_chip(l, cx)))
                    .child(
                        Button::new("bp-labels")
                            .xsmall()
                            .ghost()
                            .label(if row.labels.is_empty() {
                                "Add…"
                            } else {
                                "Edit…"
                            })
                            .tooltip("L")
                            .on_click(
                                cx.listener(|this, _, window, cx| this.open_labels(window, cx)),
                            ),
                    )
                    .into_any_element(),
            ));
            let me = self.me.clone();
            let mine = row
                .assignee
                .as_deref()
                .is_some_and(|a| a.eq_ignore_ascii_case(&me));
            props.push(prop(
                "Assignee",
                h_flex()
                    .gap_1()
                    .flex_wrap()
                    .items_center()
                    .when_some(row.assignee.clone(), |d, a| {
                        d.child(self.assignee_avatar(row, cx)).child(a)
                    })
                    .when(row.assignee.is_none(), |d| {
                        d.child(div().text_color(muted).child("No one"))
                    })
                    .when(!mine, |d| {
                        d.child(
                            Button::new("bp-assign-me")
                                .xsmall()
                                .ghost()
                                .label("Me")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.set_assignee(Some(me.clone()), cx)
                                })),
                        )
                    })
                    .child(
                        Button::new("bp-assign")
                            .xsmall()
                            .ghost()
                            .label("Assign…")
                            .tooltip("W")
                            .on_click(
                                cx.listener(|this, _, window, cx| this.open_assign(window, cx)),
                            ),
                    )
                    .when(row.assignee.is_some(), |d| {
                        d.child(
                            Button::new("bp-unassign")
                                .xsmall()
                                .ghost()
                                .label("Unassign")
                                .on_click(
                                    cx.listener(|this, _, _, cx| this.set_assignee(None, cx)),
                                ),
                        )
                    })
                    .into_any_element(),
            ));
            let est = row.estimate;
            props.push(prop(
                "Estimate",
                h_flex()
                    .gap_0p5()
                    .flex_wrap()
                    .child(
                        Button::new("bp-est-none")
                            .xsmall()
                            .ghost()
                            .label("–")
                            .selected(est.is_none())
                            .on_click(cx.listener(|this, _, _, cx| this.set_estimate(None, cx))),
                    )
                    .children(board_store::ESTIMATES.into_iter().map(|e| {
                        Button::new(SharedString::from(format!("bp-est-{e}")))
                            .xsmall()
                            .ghost()
                            .label(e.to_string())
                            .selected(est == Some(e))
                            .tooltip("P steps through")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.set_estimate(Some(e), cx)
                            }))
                    }))
                    .into_any_element(),
            ));
            let now = board_store::now();
            let mut choices: Vec<(Option<u32>, String)> = vec![(None, "None".into())];
            if let Some(c) = self.data.current_cycle(now) {
                choices.push((Some(c.id), format!("{} (now)", c.name)));
            }
            if let Some(c) = self.data.next_cycle(now) {
                choices.push((Some(c.id), format!("{} (next)", c.name)));
            }
            if let Some(c) = row
                .cycle
                .filter(|id| !choices.iter().any(|(k, _)| *k == Some(*id)))
                .and_then(|id| self.data.cycle(id))
            {
                choices.push((Some(c.id), c.name.clone()));
            }
            let cur = row.cycle;
            let has_cycles = !self.data.cycles.is_empty();
            props.push(prop(
                "Cycle",
                h_flex()
                    .gap_0p5()
                    .flex_wrap()
                    .items_center()
                    .when(has_cycles, |d| {
                        d.children(choices.into_iter().map(|(id, label)| {
                            Button::new(SharedString::from(format!(
                                "bp-cycle-{}",
                                id.unwrap_or(0)
                            )))
                            .xsmall()
                            .ghost()
                            .label(label)
                            .selected(cur == id)
                            .on_click(cx.listener(move |this, _, _, cx| this.set_cycle(id, cx)))
                        }))
                    })
                    .when(!has_cycles, |d| {
                        d.child(
                            Button::new("bp-cycle-start")
                                .xsmall()
                                .ghost()
                                .label("Start a cycle…")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.open_start_cycle(window, cx)
                                })),
                        )
                    })
                    .into_any_element(),
            ));
        }
        if let Some(e) = &row.entry {
            let ci = self.ci_of(row);
            props.push(prop("Branch", mono(row.key.clone(), cx).into_any_element()));
            props.push(prop(
                "Folder",
                mono(e.worktree.path.display().to_string(), cx)
                    .truncate()
                    .into_any_element(),
            ));
            props.push(prop(
                "Against base",
                div()
                    .child(format!(
                        "{} ahead, {} behind {} · {} file{}, +{} −{}",
                        e.ahead(),
                        e.behind(),
                        self.base_name(),
                        e.stat.files,
                        if e.stat.files == 1 { "" } else { "s" },
                        e.stat.insertions,
                        e.stat.deletions
                    ))
                    .into_any_element(),
            ));
            if e.dirty() > 0 {
                props.push(prop(
                    "Uncommitted",
                    div()
                        .text_color(theme::modified(cx))
                        .child(format!(
                            "✎ {} changed file{}",
                            e.dirty(),
                            if e.dirty() == 1 { "" } else { "s" }
                        ))
                        .into_any_element(),
                ));
            }
            if let Some(op) = e.operation {
                props.push(prop(
                    "In progress",
                    div()
                        .text_color(theme::conflict(cx))
                        .child(format!("⚠ {op} stopped in this worktree"))
                        .into_any_element(),
                ));
            }
            props.push(prop(
                "Merge check",
                match &e.conflicts {
                    Some(c) if !c.is_empty() => div()
                        .text_color(theme::conflict(cx))
                        .child(format!(
                            "⚠ conflicts with {} in {}",
                            self.base_name(),
                            c.join(", ")
                        ))
                        .into_any_element(),
                    Some(_) => div()
                        .child(format!("✓ merges cleanly into {}", self.base_name()))
                        .into_any_element(),
                    None => div().text_color(muted).child("unknown").into_any_element(),
                },
            ));
            let ci_branch = row.key.clone();
            props.push(prop(
                "CI",
                div()
                    .id("board-panel-ci")
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let branch = ci_branch.clone();
                        this.repo_view
                            .update(cx, |rv, cx| rv.show_ci(Some(branch), cx));
                    }))
                    .text_color(ci_color(ci, cx))
                    .child(if ci == Ci::Unknown {
                        "–".to_string()
                    } else {
                        format!("{} {}", ci.glyph(), ci.label()).trim().to_string()
                    })
                    .into_any_element(),
            ));
        }
        if let Some(l) = &row.landed {
            let short: String = l.tip.chars().take(8).collect();
            props.push(prop(
                "Landed",
                div()
                    .child(format!(
                        "{} commit{} by {} on {} at {short}, {} ago",
                        l.commits,
                        if l.commits == 1 { "" } else { "s" },
                        l.method.to_lowercase(),
                        l.base,
                        logic::age(l.at, now)
                    ))
                    .into_any_element(),
            ));
            if let Some(a) = &l.assignee {
                props.push(prop("Assignee", div().child(a.clone()).into_any_element()));
            }
            if let Some(e) = l.estimate {
                props.push(prop("Estimate", div().child(format!("{e} pts")).into_any_element()));
            }
            if let Some(c) = l.cycle.and_then(|id| self.data.cycle(id)) {
                props.push(prop("Cycle", div().child(c.name.clone()).into_any_element()));
            }
        }
        if let Some(i) = &row.issue {
            props.push(prop("Issue", super::issues::issue_link(i, cx)));
        }
        body = body.child(v_flex().gap_0p5().children(props));

        // Note.
        if live {
            body = body.child(
                v_flex()
                    .gap_1()
                    .child(div().text_xs().text_color(muted).child("Notes"))
                    .child(Textarea::new(&self.inputs.note).aria_label("Notes").small())
                    .child(
                        h_flex().justify_end().child(
                            Button::new("bp-note-save")
                                .xsmall()
                                .outline()
                                .label("Save note")
                                .on_click(cx.listener(|this, _, _, cx| this.save_note(cx))),
                        ),
                    ),
            );
        }

        // Tabs: overview (commits) / activity.
        let tab_btn = |id: &'static str, label: &'static str, tab: Tab, cx: &mut Context<Self>| {
            Button::new(id)
                .xsmall()
                .ghost()
                .label(label)
                .selected(self.tab == tab)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.tab = tab;
                    cx.notify()
                }))
        };
        body = body.child(
            h_flex()
                .gap_1()
                .border_b_1()
                .border_color(theme::hairline(cx))
                .pb_1()
                .child(tab_btn("bp-tab-commits", "Commits", Tab::Overview, cx))
                .child(tab_btn("bp-tab-activity", "Activity", Tab::Activity, cx)),
        );
        match self.tab {
            Tab::Overview => {
                let commits: Vec<AnyElement> = row
                    .entry
                    .as_ref()
                    .map(|e| {
                        e.commits
                            .iter()
                            .take(30)
                            .map(|c| {
                                h_flex()
                                    .gap_2()
                                    .text_xs()
                                    .child(mono(c.oid.short().to_string(), cx).text_color(muted))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .truncate()
                                            .child(c.subject.clone()),
                                    )
                                    .child(
                                        div()
                                            .flex_none()
                                            .text_color(muted)
                                            .child(logic::age(c.time, now)),
                                    )
                                    .into_any_element()
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                body = body.child(if commits.is_empty() {
                    div()
                        .text_xs()
                        .text_color(muted)
                        .child(format!("No commits beyond {}.", self.base_name()))
                        .into_any_element()
                } else {
                    v_flex().gap_1().children(commits).into_any_element()
                });
            }
            Tab::Activity => {
                let items: Vec<AnyElement> = meta
                    .map(|m| {
                        m.activity
                            .iter()
                            .rev()
                            .take(40)
                            .map(|a| {
                                h_flex()
                                    .gap_2()
                                    .text_xs()
                                    .child(
                                        div()
                                            .flex_none()
                                            .w(px(44.))
                                            .text_color(muted)
                                            .child(who(a.actor)),
                                    )
                                    .child(div().flex_1().min_w_0().child(a.text.clone()))
                                    .child(
                                        div()
                                            .flex_none()
                                            .text_color(muted)
                                            .child(logic::age(a.at, now)),
                                    )
                                    .into_any_element()
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                body = body.child(if items.is_empty() {
                    div()
                        .text_xs()
                        .text_color(muted)
                        .child("Nothing yet. Reviews, labels and agent reports show up here.")
                        .into_any_element()
                } else {
                    v_flex().gap_1().children(items).into_any_element()
                });
            }
        }

        v_flex()
            .flex_none()
            .w(px(PANEL_W))
            .h_full()
            .border_l_1()
            .border_color(theme::hairline(cx))
            .bg(theme::surface_side(cx))
            .child(header)
            .child(
                div()
                    .id("board-panel-body")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scrollbar()
                    .child(body),
            )
            .into_any_element()
    }

    // ----------------------------------------------------------- review

    fn render_review(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.theme().clone();
        let muted = t.muted_foreground;
        let row = self.selected_row().expect("selected");
        let e = row.entry.clone().expect("live");
        let approved = matches!(row.status, Status::Approved);
        let changes = matches!(row.status, Status::ChangesRequested);
        let bar = h_flex()
            .h(theme::HEADER_H)
            .flex_none()
            .px(theme::PAD_X)
            .gap_2()
            .items_center()
            .border_b_1()
            .border_color(theme::hairline(cx))
            .child(
                Button::new("br-back")
                    .xsmall()
                    .ghost()
                    .icon(IconName::ArrowLeft)
                    .label("Board")
                    .tooltip("Esc")
                    .on_click(cx.listener(|this, _, window, cx| {
                        window.focus(&this.focus_handle, cx);
                        this.review = false;
                        cx.notify()
                    })),
            )
            .child(
                div()
                    .text_color(status_color(row.status, cx))
                    .child(row.status.glyph()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(row.title.clone()),
            )
            .child(
                mono(
                    format!(
                        "{} → {} · +{} −{} · {} file{}",
                        row.key,
                        self.base_name(),
                        e.stat.insertions,
                        e.stat.deletions,
                        e.stat.files,
                        if e.stat.files == 1 { "" } else { "s" }
                    ),
                    cx,
                )
                .flex_none()
                .text_color(muted),
            )
            .child(
                Button::new("br-approve")
                    .xsmall()
                    .outline()
                    .label(if approved { "✓ Approved" } else { "Approve" })
                    .selected(approved)
                    .on_click(
                        cx.listener(|this, _, _, cx| this.set_verdict(Verdict::Approved, cx)),
                    ),
            )
            .child(
                Button::new("br-changes")
                    .xsmall()
                    .outline()
                    .label(if changes {
                        "↺ Changes requested"
                    } else {
                        "Request changes"
                    })
                    .selected(changes)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.set_verdict(Verdict::ChangesRequested, cx)
                    })),
            )
            .child(
                Button::new("br-copy")
                    .xsmall()
                    .ghost()
                    .icon(IconName::Bot)
                    .tooltip("Copy review for agent (C)")
                    .on_click(cx.listener(|this, _, _, cx| this.copy_review(cx))),
            )
            .child(
                Button::new("br-send")
                    .xsmall()
                    .ghost()
                    .icon(IconName::Send)
                    .tooltip("Send review to the agent (S)")
                    .on_click(cx.listener(|this, _, window, cx| this.send_review(window, cx))),
            )
            .child(
                Button::new("br-land")
                    .xsmall()
                    .primary()
                    .icon(IconName::GitMerge)
                    .label("Land…")
                    .on_click(cx.listener(|this, _, window, cx| this.open_land(window, cx))),
            );
        let body: AnyElement = if e.ahead() == 0 {
            crate::ui::empty_state(
                IconName::GitMerge,
                format!("No commits beyond {}", self.base_name()),
                (e.dirty() > 0).then(|| {
                    SharedString::from(format!(
                        "{} uncommitted change{} in the worktree are not part of the review.",
                        e.dirty(),
                        if e.dirty() == 1 { "" } else { "s" }
                    ))
                }),
                cx,
            )
            .into_any_element()
        } else {
            h_flex()
                .size_full()
                .child(div().flex_1().min_w_0().h_full().child(self.diff.clone()))
                .child(self.render_comments(&row, cx))
                .into_any_element()
        };
        v_flex()
            .size_full()
            .child(bar)
            .when(e.dirty() > 0 && e.ahead() > 0, |d| {
                d.child(
                    div()
                        .px(theme::PAD_X)
                        .py_1()
                        .text_xs()
                        .text_color(theme::modified(cx))
                        .border_b_1()
                        .border_color(theme::hairline(cx))
                        .child(format!(
                            "✎ {} uncommitted change{} in the worktree are not shown; only commits land.",
                            e.dirty(),
                            if e.dirty() == 1 { "" } else { "s" }
                        )),
                )
            })
            .child(div().flex_1().min_h_0().child(body))
            .into_any_element()
    }

    fn render_comments(&self, row: &Row, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.theme().clone();
        let muted = t.muted_foreground;
        let head = row.head().unwrap_or("").to_string();
        let target = self.diff.read(cx).selected_line();
        let comments: Vec<LineComment> = self
            .data
            .item(&row.key)
            .map(|m| m.comments.clone())
            .unwrap_or_default();
        let resolved_n = comments.iter().filter(|c| c.resolved).count();
        let now = board_store::now();
        let composer = v_flex()
            .gap_1()
            .p(theme::PAD_X)
            .border_b_1()
            .border_color(theme::hairline(cx))
            .child(div().text_xs().text_color(muted).child(match &target {
                Some(r) => format!(
                    "Comment on {}",
                    logic::location(&r.path, logic::to_store_side(r.side), r.line)
                ),
                None => "Click a line in the diff to comment on it.".to_string(),
            }))
            .when(target.is_some(), |d| {
                d.child(
                    Textarea::new(&self.inputs.comment)
                        .aria_label("Comment on line")
                        .small(),
                )
                .child(
                    h_flex().justify_end().child(
                        Button::new("br-comment")
                            .xsmall()
                            .primary()
                            .label("Comment")
                            .on_click(
                                cx.listener(|this, _, window, cx| this.add_comment(window, cx)),
                            ),
                    ),
                )
            });
        let list: Vec<AnyElement> = comments
            .iter()
            .filter(|c| self.show_resolved || !c.resolved)
            .map(|c| self.render_comment(c, &head, now, cx))
            .collect();
        v_flex()
            .flex_none()
            .w(px(COMMENTS_W))
            .h_full()
            .border_l_1()
            .border_color(theme::hairline(cx))
            .bg(theme::surface_side(cx))
            .child(
                h_flex()
                    .h(px(30.))
                    .flex_none()
                    .px(theme::PAD_X)
                    .gap_2()
                    .items_center()
                    .border_b_1()
                    .border_color(theme::hairline(cx))
                    .text_xs()
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(format!("Comments {}", comments.len() - resolved_n)),
                    )
                    .child(div().flex_1())
                    .when(resolved_n > 0, |d| {
                        d.child(
                            Checkbox::new("br-show-resolved")
                                .label(format!("Resolved ({resolved_n})"))
                                .checked(self.show_resolved)
                                .on_click(cx.listener(|this, v: &bool, _, cx| {
                                    this.show_resolved = *v;
                                    cx.notify()
                                })),
                        )
                    }),
            )
            .child(composer)
            .child(
                div()
                    .id("br-comments")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scrollbar()
                    .child(v_flex().children(list)),
            )
            .into_any_element()
    }

    fn render_comment(
        &self,
        c: &LineComment,
        head: &str,
        now: i64,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = cx.theme().clone();
        let muted = t.muted_foreground;
        let id = c.id;
        let outdated = !c.head.is_empty() && c.head != head;
        let r = LineRef {
            path: c.path.clone(),
            side: logic::from_store_side(c.side),
            line: c.line,
        };
        let replying = self.replying_to == Some(id);
        v_flex()
            .id(("br-c", id as usize))
            .gap_1()
            .p(theme::PAD_X)
            .border_b_1()
            .border_color(theme::hairline(cx).opacity(0.6))
            .when(c.resolved, |d| d.opacity(0.7))
            .child(
                h_flex()
                    .id(("br-c-loc", id as usize))
                    .gap_1()
                    .items_center()
                    .text_xs()
                    .cursor_pointer()
                    .child(
                        mono(logic::location(&c.path, c.side, c.line), cx)
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(theme::accent(cx)),
                    )
                    .when(outdated, |d| {
                        d.child(div().text_color(muted).child("◷ older commit"))
                    })
                    .when(c.resolved, |d| {
                        d.child(div().text_color(muted).child("✓ resolved"))
                    })
                    .on_click(
                        cx.listener(move |this, _: &ClickEvent, _, cx| this.reveal(r.clone(), cx)),
                    ),
            )
            .when(!c.code.trim().is_empty(), |d| {
                d.child(
                    mono(c.code.trim().to_string(), cx)
                        .px_1()
                        .rounded(px(3.))
                        .bg(theme::surface_raised(cx))
                        .text_color(muted)
                        .truncate(),
                )
            })
            .child(
                h_flex()
                    .gap_1()
                    .text_xs()
                    .text_color(muted)
                    .child(who(c.author))
                    .child("·")
                    .child(logic::age(c.at, now)),
            )
            .child(div().text_sm().child(c.body.clone()))
            .children(c.replies.iter().map(|rp| {
                v_flex()
                    .ml_3()
                    .pl_2()
                    .border_l_2()
                    .border_color(theme::hairline(cx))
                    .child(
                        h_flex()
                            .gap_1()
                            .text_xs()
                            .text_color(muted)
                            .child(who(rp.author))
                            .child("·")
                            .child(logic::age(rp.at, now)),
                    )
                    .child(div().text_sm().child(rp.body.clone()))
            }))
            .when(replying, |d| {
                d.child(
                    Textarea::new(&self.inputs.reply)
                        .aria_label("Reply")
                        .small(),
                )
                .child(
                    h_flex()
                        .gap_1()
                        .justify_end()
                        .child(
                            Button::new(("br-reply-cancel", id as usize))
                                .xsmall()
                                .ghost()
                                .label("Cancel")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.replying_to = None;
                                    cx.notify()
                                })),
                        )
                        .child(
                            Button::new(("br-reply-send", id as usize))
                                .xsmall()
                                .primary()
                                .label("Reply")
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.send_reply(id, window, cx)
                                })),
                        ),
                )
            })
            .when(!replying, |d| {
                let resolved = c.resolved;
                d.child(
                    h_flex()
                        .gap_1()
                        .child(
                            Button::new(("br-reply", id as usize))
                                .xsmall()
                                .ghost()
                                .label("Reply")
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.replying_to = Some(id);
                                    this.inputs.reply.update(cx, |s, cx| s.focus(window, cx));
                                    cx.notify()
                                })),
                        )
                        .child(
                            Button::new(("br-resolve", id as usize))
                                .xsmall()
                                .ghost()
                                .label(if resolved { "Reopen" } else { "Resolve" })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.set_resolved(id, !resolved, cx)
                                })),
                        )
                        .child(
                            Button::new(("br-delete", id as usize))
                                .xsmall()
                                .ghost()
                                .label("Delete")
                                .on_click(
                                    cx.listener(move |this, _, _, cx| this.delete_comment(id, cx)),
                                ),
                        ),
                )
            })
            .into_any_element()
    }
}

// ------------------------------------------------------------- dialog

pub(super) struct LandDialog {
    pub title: SharedString,
    pub base: String,
    pub lines: Vec<String>,
    pub blocked: Vec<String>,
    pub in_tab: bool,
    pub method: Rc<Cell<LandMethod>>,
    pub cleanup: Rc<Cell<bool>>,
    pub done: Rc<Cell<bool>>,
    /// Issues the work is for ("#12 on GitHub").
    pub issues: Vec<String>,
    /// Close them after landing.
    pub close_issues: Rc<Cell<bool>>,
    #[allow(clippy::type_complexity)]
    pub on_ok: Rc<dyn Fn(LandMethod, bool, &mut Window, &mut App)>,
}

/// Asks how to land and whether to clean up. Nothing happens until Land is
/// pressed (Enter presses it too).
pub(super) fn land_dialog(window: &mut Window, cx: &mut App, d: LandDialog) {
    let LandDialog {
        title,
        base,
        lines,
        blocked,
        in_tab,
        method,
        cleanup,
        done,
        issues,
        close_issues,
        on_ok,
    } = d;
    window.open_dialog(cx, move |dialog, _window, cx| {
        let muted = cx.theme().muted_foreground;
        let current = method.get();
        let accept = {
            let (method, cleanup, done, on_ok) =
                (method.clone(), cleanup.clone(), done.clone(), on_ok.clone());
            Rc::new(move |window: &mut Window, cx: &mut App| {
                if done.replace(true) {
                    return;
                }
                window.close_dialog(cx);
                on_ok(method.get(), cleanup.get(), window, cx);
            })
        };
        let accept_key = accept.clone();
        let methods = h_flex().gap_1().children(LandMethod::ALL.into_iter().map(|m| {
            let cell = method.clone();
            Button::new(SharedString::from(format!("land-method-{m:?}")))
                .small()
                .label(m.label())
                .selected(m == current)
                .on_click(move |_, window, _| {
                    cell.set(m);
                    window.refresh();
                })
        }));
        let explain = match current {
            LandMethod::Rebase => format!(
                "Rebases the branch onto {base} and fast-forwards {base}. This rewrites the \
                 agent's branch: stop the agent first."
            ),
            LandMethod::Merge => format!("Adds a merge commit on {base}. The branch is unchanged."),
            LandMethod::Squash => {
                format!("Adds one commit on {base} with all the changes. The branch is unchanged.")
            }
        };
        let cleanup_cell = cleanup.clone();
        let warn = theme::modified(cx);
        dialog
            .title(title.clone())
            .w(px(580.))
            .child(
                v_flex()
                    .gap_3()
                    .text_sm()
                    .child(
                        v_flex()
                            .gap_1()
                            .children(lines.iter().map(|l| div().child(format!("• {l}")))),
                    )
                    .when(!blocked.is_empty(), |d| {
                        d.child(
                            v_flex().gap_1().text_color(warn).children(
                                blocked
                                    .iter()
                                    .map(|l| div().child(format!("Skipped: {l}"))),
                            ),
                        )
                    })
                    .child(div().text_color(muted).child("Method"))
                    .child(methods)
                    .child(div().text_xs().text_color(muted).child(explain))
                    .child(
                        Checkbox::new("land-cleanup")
                            .label(if in_tab {
                                "Remove the worktrees and delete their branches afterwards (not the one open in this tab)".to_string()
                            } else {
                                "Remove the worktree and delete its branch afterwards".to_string()
                            })
                            .checked(cleanup.get())
                            .on_click(move |v: &bool, window, _| {
                                cleanup_cell.set(*v);
                                window.refresh();
                            }),
                    )
                    .when(!issues.is_empty(), |d| {
                        let cell = close_issues.clone();
                        d.child(
                            Checkbox::new("land-close-issues")
                                .label(format!("Close {} after landing", issues.join(", ")))
                                .checked(close_issues.get())
                                .on_click(move |v: &bool, window, _| {
                                    cell.set(*v);
                                    window.refresh();
                                }),
                        )
                    })
                    .child(
                        div()
                            .text_xs()
                            .text_color(muted)
                            .child(format!(
                                "{base} is changed locally only; push it yourself when you're ready."
                            )),
                    ),
            )
            .on_ok(move |_, window, cx| {
                accept_key(window, cx);
                false
            })
            .footer({
                let accept = accept.clone();
                h_flex()
                    .justify_end()
                    .gap_2()
                    .child(
                        Button::new("land-cancel")
                            .label("Cancel")
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(
                        Button::new("land-ok")
                            .primary()
                            .label(format!("{} into {base}", current.label()))
                            .on_click(move |_, window, cx| accept(window, cx)),
                    )
            })
    });
}
