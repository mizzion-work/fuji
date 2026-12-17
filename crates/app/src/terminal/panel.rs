//! `TerminalPanel`: the bottom panel of a repository tab. Terminal tabs (one
//! [`TerminalView`] each), a "+" for a new shell, "Agent…" for the New Agent
//! dialog and an Agents overview listing every tab's status.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use git_core::Worktree;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::{ActiveTheme as _, Icon, Selectable as _, Sizable as _};
use gpui_kit::component::{WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Entity, FocusHandle, Focusable, Hsla,
    InteractiveElement as _, IntoElement, ParentElement as _, Render, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, Task, Window, div, font, px,
};

use super::profiles::TerminalConfig;
use super::session::{SessionSpec, TerminalSession};
use super::status::{TabStatus, ago};
use super::view::{TerminalView, TerminalViewEvent, wake_channel};
use super::{
    ClearTerminal, CloseTerminalTab, NewAgent, NewTerminal, NextTerminalTab, PreviousTerminalTab,
    ShowAgents,
};
use crate::actions::ToggleTerminal;
use crate::icons::IconName;
use crate::repo_view::{RepoEvent, RepoView};

/// Label for the worktree that contains `cwd`: its branch, `detached
/// <short>` or its folder name; the folder name of `cwd` when no worktree
/// contains it.
pub fn worktree_label(worktrees: &[Worktree], cwd: &Path) -> String {
    let best = worktrees
        .iter()
        .filter(|w| cwd.starts_with(&w.path))
        .max_by_key(|w| w.path.components().count());
    match best {
        Some(w) => match &w.branch {
            Some(b) => b.clone(),
            None if w.is_detached => format!("detached {}", w.short_head()),
            None => w.display_name(),
        },
        None => cwd
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| cwd.display().to_string()),
    }
}

/// Colour hint for a status (always shown with its glyph and word).
fn status_color(status: &TabStatus, cx: &App) -> Hsla {
    match status {
        TabStatus::Running => crate::theme::added(cx),
        TabStatus::Idle => cx.theme().muted_foreground,
        TabStatus::Bell => crate::theme::modified(cx),
        TabStatus::Exited(e) if e.success() => cx.theme().muted_foreground,
        TabStatus::Exited(_) => crate::theme::removed(cx),
    }
}

struct Tab {
    id: u64,
    /// Profile or program name ("Shell", "Claude Code").
    name: String,
    is_agent: bool,
    view: Entity<TerminalView>,
    _sub: Subscription,
}

pub struct TerminalPanel {
    focus_handle: FocusHandle,
    config: TerminalConfig,
    tabs: Vec<Tab>,
    active: usize,
    show_agents: bool,
    next_id: u64,
    repo_root: Option<PathBuf>,
    worktrees: Vec<Worktree>,
    auto_opened: bool,
    was_visible: bool,
    pending_focus: bool,
    last_statuses: Vec<TabStatus>,
    _subs: Vec<Subscription>,
    _tick: Task<()>,
}

impl TerminalPanel {
    pub fn new(repo_view: Entity<RepoView>, _window: &mut Window, cx: &mut Context<Self>) -> Self {
        let subs = vec![
            cx.subscribe(&repo_view, |this, rv, ev: &RepoEvent, cx| {
                if matches!(ev, RepoEvent::ModelChanged) {
                    let (worktrees, root) = {
                        let rv = rv.read(cx);
                        (rv.model().worktrees.clone(), rv.repo().workdir.clone())
                    };
                    this.worktrees = worktrees;
                    this.repo_root = Some(root);
                    cx.notify();
                }
            }),
            cx.observe(&repo_view, |this, rv, cx| {
                let (visible, root) = {
                    let rv = rv.read(cx);
                    (rv.terminal_visible(), rv.repo().workdir.clone())
                };
                if this.repo_root.is_none() {
                    this.repo_root = Some(root);
                }
                if visible && !this.was_visible {
                    this.pending_focus = true;
                    cx.notify();
                }
                this.was_visible = visible;
            }),
        ];
        let tick = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(500))
                    .await;
                if this.update(cx, |p, cx| p.tick(cx)).is_err() {
                    break;
                }
            }
        });
        Self {
            focus_handle: cx.focus_handle(),
            config: TerminalConfig::load(),
            tabs: Vec::new(),
            active: 0,
            show_agents: false,
            next_id: 1,
            repo_root: None,
            worktrees: Vec::new(),
            auto_opened: false,
            was_visible: false,
            pending_focus: false,
            last_statuses: Vec::new(),
            _subs: subs,
            _tick: tick,
        }
    }

    pub fn config(&self) -> &TerminalConfig {
        &self.config
    }

    /// Number of open terminal tabs.
    #[allow(dead_code)] // shared API for other panes
    pub fn tab_count(&self) -> usize {
        self.tabs.len()
    }

    fn statuses(&self, cx: &App) -> Vec<TabStatus> {
        self.tabs.iter().map(|t| t.view.read(cx).status()).collect()
    }

    fn tick(&mut self, cx: &mut Context<Self>) {
        if self.tabs.is_empty() {
            return;
        }
        let statuses = self.statuses(cx);
        if statuses != self.last_statuses || self.show_agents {
            self.last_statuses = statuses;
            cx.notify();
        }
    }

    /// Opens a terminal tab in `cwd` running the login shell, or `command`
    /// in it. `name` defaults to the matching profile's name.
    pub fn open(
        &mut self,
        cwd: PathBuf,
        command: Option<String>,
        name: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Entity<TerminalView>> {
        let mut spec = SessionSpec::shell(cwd, command.clone());
        spec.scrollback = self.config.scrollback;
        let (wake, rx) = wake_channel();
        let session = match TerminalSession::spawn(spec, super::cells::Palette::dark(), wake) {
            Ok(s) => s,
            Err(e) => {
                window.push_notification(
                    Notification::error(format!("{e:#}")).title("Could not start the terminal"),
                    cx,
                );
                return None;
            }
        };
        let theme = cx.theme();
        let family: SharedString = if self.config.font_family.trim().is_empty() {
            theme.mono_font_family.clone()
        } else {
            self.config.font_family.clone().into()
        };
        let size = if self.config.font_size > 0.0 {
            px(self.config.font_size)
        } else {
            theme.mono_font_size
        };
        let option_as_meta = self.config.option_as_meta;
        let view =
            cx.new(|cx| TerminalView::new(session, rx, font(family), size, option_as_meta, cx));
        let sub = cx.subscribe(&view, |this, _, _: &TerminalViewEvent, cx| {
            this.last_statuses = this.statuses(cx);
            cx.notify();
        });
        let name = name.unwrap_or_else(|| self.config.name_for(command.as_deref()));
        let id = self.next_id;
        self.next_id += 1;
        self.tabs.push(Tab {
            id,
            name,
            is_agent: command.is_some(),
            view: view.clone(),
            _sub: sub,
        });
        self.active = self.tabs.len() - 1;
        self.show_agents = false;
        self.auto_opened = true;
        self.pending_focus = true;
        cx.notify();
        Some(view)
    }

    fn index_of(&self, id: u64) -> Option<usize> {
        self.tabs.iter().position(|t| t.id == id)
    }

    /// Shows tab `index` and focuses it.
    pub fn activate(&mut self, index: usize, cx: &mut Context<Self>) {
        if index >= self.tabs.len() {
            return;
        }
        self.active = index;
        self.show_agents = false;
        self.tabs[index].view.update(cx, |v, cx| v.acknowledge(cx));
        self.pending_focus = true;
        cx.notify();
    }

    /// Closes a tab; its processes get hung up when the session drops.
    pub fn close(&mut self, index: usize, cx: &mut Context<Self>) {
        if index >= self.tabs.len() {
            return;
        }
        self.tabs.remove(index);
        if self.active >= self.tabs.len() {
            self.active = self.tabs.len().saturating_sub(1);
        } else if self.active > index {
            self.active -= 1;
        }
        self.last_statuses = self.statuses(cx);
        self.pending_focus = true;
        cx.notify();
    }

    pub fn close_active(&mut self, cx: &mut Context<Self>) {
        if !self.tabs.is_empty() {
            self.close(self.active, cx);
        }
    }

    pub fn clear_active(&mut self, cx: &mut Context<Self>) {
        if let Some(tab) = self.tabs.get(self.active) {
            tab.view.update(cx, |v, cx| v.clear(cx));
        }
    }

    pub fn toggle_agents(&mut self, cx: &mut Context<Self>) {
        self.show_agents = !self.show_agents;
        if !self.show_agents {
            self.pending_focus = true;
        }
        cx.notify();
    }

    fn cycle(&mut self, delta: isize, cx: &mut Context<Self>) {
        let n = self.tabs.len() as isize;
        if n == 0 {
            return;
        }
        let next = (self.active as isize + delta).rem_euclid(n) as usize;
        self.activate(next, cx);
    }

    fn label(&self, tab: &Tab, cx: &App) -> String {
        let cwd = tab.view.read(cx).session().cwd().to_path_buf();
        format!("{} · {}", tab.name, worktree_label(&self.worktrees, &cwd))
    }

    fn render_tab(&self, index: usize, status: &TabStatus, cx: &mut Context<Self>) -> AnyElement {
        let tab = &self.tabs[index];
        let id = tab.id;
        let selected = index == self.active && !self.show_agents;
        let theme = cx.theme();
        let color = status_color(status, cx);
        let label = self.label(tab, cx);
        let accent = crate::theme::accent(cx);
        let muted = theme.muted_foreground;
        let close_hover = theme.secondary_hover;
        let hover = theme.list_hover;
        div()
            .id(("terminal-tab", id))
            .relative()
            .flex()
            .flex_none()
            .h_full()
            .max_w(px(320.))
            .items_center()
            .gap_1p5()
            .pl(crate::theme::PAD_X)
            .pr_1p5()
            .border_r_1()
            .border_color(crate::theme::hairline(cx))
            .text_xs()
            .cursor_pointer()
            .when(selected, |d| {
                d.bg(theme.background).text_color(theme.foreground).child(
                    div()
                        .absolute()
                        .left_0()
                        .right_0()
                        .top_0()
                        .h(px(2.))
                        .bg(accent),
                )
            })
            .when(!selected, |d| {
                d.text_color(muted).hover(move |s| s.bg(hover))
            })
            .on_click(cx.listener(move |this, _, _, cx| {
                if let Some(i) = this.index_of(id) {
                    this.activate(i, cx);
                }
            }))
            .child(
                Icon::new(if tab.is_agent {
                    IconName::Bot
                } else {
                    IconName::SquareTerminal
                })
                .size(px(14.))
                .text_color(if selected { accent } else { muted }),
            )
            .child(
                div()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .when(selected, |d| d.font_weight(gpui_kit::FontWeight::MEDIUM))
                    .child(label),
            )
            // The status glyph always pairs with its word.
            .child(
                h_flex()
                    .flex_none()
                    .gap_1()
                    .text_color(color)
                    .child(status.glyph())
                    .child(status.word()),
            )
            .child(
                div()
                    .id(("terminal-tab-close", id))
                    .size(px(18.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_sm()
                    .hover(move |s| s.bg(close_hover))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        if let Some(i) = this.index_of(id) {
                            this.close(i, cx);
                        }
                    }))
                    .child(Icon::new(IconName::Close).size(px(12.)).text_color(muted)),
            )
            .into_any_element()
    }

    fn render_overview(&self, statuses: &[TabStatus], cx: &mut Context<Self>) -> AnyElement {
        let now = Instant::now();
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let border = theme.border;
        let mut rows = Vec::new();
        for (i, tab) in self.tabs.iter().enumerate() {
            let status = &statuses[i];
            let color = status_color(status, cx);
            let view = tab.view.read(cx);
            let session = view.session();
            let cwd = session.cwd().to_path_buf();
            let worktree = worktree_label(&self.worktrees, &cwd);
            let title = session.title().unwrap_or_default();
            let last = ago(now, session.last_output());
            let id = tab.id;
            rows.push(
                h_flex()
                    .id(("agent-row", id))
                    .gap_3()
                    .px_3()
                    .py_1()
                    .border_b_1()
                    .border_color(border)
                    .text_xs()
                    .cursor_pointer()
                    .hover(|s| s.bg(cx.theme().muted))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(i) = this.index_of(id) {
                            this.activate(i, cx);
                        }
                    }))
                    .child(
                        div()
                            .w(px(110.))
                            .flex_none()
                            .text_color(color)
                            .child(status.label()),
                    )
                    .child(
                        div()
                            .w(px(140.))
                            .flex_none()
                            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                            .child(if tab.is_agent {
                                format!("{} (agent)", tab.name)
                            } else {
                                tab.name.clone()
                            }),
                    )
                    .child(
                        div()
                            .w(px(180.))
                            .flex_none()
                            .overflow_hidden()
                            .child(worktree),
                    )
                    .child(div().w(px(90.)).flex_none().text_color(muted).child(last))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .text_color(muted)
                            .child(title),
                    )
                    .into_any_element(),
            );
        }
        v_flex()
            .id("agents-overview")
            .size_full()
            .overflow_y_scroll()
            .child(
                h_flex()
                    .gap_3()
                    .px_3()
                    .py_1()
                    .text_xs()
                    .text_color(muted)
                    .border_b_1()
                    .border_color(border)
                    .child(div().w(px(110.)).flex_none().child("STATUS"))
                    .child(div().w(px(140.)).flex_none().child("TAB"))
                    .child(div().w(px(180.)).flex_none().child("WORKTREE"))
                    .child(div().w(px(90.)).flex_none().child("LAST OUTPUT"))
                    .child(div().flex_1().child("TITLE")),
            )
            .children(rows)
            .when(self.tabs.is_empty(), |d| {
                d.child(
                    div()
                        .p_3()
                        .text_sm()
                        .text_color(muted)
                        .child("No terminals yet. Start one with + or Agent…"),
                )
            })
            .into_any_element()
    }
}

impl Focusable for TerminalPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for TerminalPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // The first time the panel shows: one shell in the repository root.
        if self.tabs.is_empty()
            && !self.auto_opened
            && let Some(root) = self.repo_root.clone()
        {
            self.auto_opened = true;
            self.open(root, None, None, window, cx);
        }
        if self.pending_focus {
            self.pending_focus = false;
            let handle = match self.tabs.get(self.active) {
                Some(tab) if !self.show_agents => tab.view.focus_handle(cx),
                _ => self.focus_handle.clone(),
            };
            window.defer(cx, move |window, cx| window.focus(&handle, cx));
        }

        let statuses = self.statuses(cx);
        let agents_label = format!("Agents ({})", self.tabs.len());
        let tabs: Vec<AnyElement> = (0..self.tabs.len())
            .map(|i| self.render_tab(i, &statuses[i], cx))
            .collect();
        let header = h_flex()
            .flex_none()
            .h(px(32.))
            .pr_1p5()
            .gap_1()
            .bg(crate::theme::surface_chrome(cx))
            .border_b_1()
            .border_color(crate::theme::hairline(cx))
            .child(
                h_flex()
                    .id("terminal-tabs")
                    .h_full()
                    .flex_1()
                    .min_w_0()
                    .overflow_x_scroll()
                    .children(tabs),
            )
            .child(
                Button::new("terminal-new")
                    .ghost()
                    .xsmall()
                    .icon(Icon::new(IconName::Plus))
                    .tooltip("New Terminal")
                    .on_click(cx.listener(|this, _, window, cx| {
                        if let Some(root) = this.repo_root.clone() {
                            this.open(root, None, None, window, cx);
                        }
                    })),
            )
            .child(
                Button::new("terminal-agent")
                    .ghost()
                    .xsmall()
                    .icon(Icon::new(IconName::Bot))
                    .label("Agent…")
                    .tooltip("Start a coding agent in a terminal")
                    .on_click(|_, window, cx| {
                        window.dispatch_action(Box::new(NewAgent), cx);
                    }),
            )
            .child(
                Button::new("terminal-agents")
                    .ghost()
                    .xsmall()
                    .icon(Icon::new(IconName::Terminal))
                    .label(agents_label)
                    .selected(self.show_agents)
                    .tooltip("Overview of every terminal and agent")
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_agents(cx))),
            )
            .child(
                Button::new("terminal-hide")
                    .ghost()
                    .xsmall()
                    .icon(Icon::new(IconName::PanelBottomClose))
                    .tooltip_with_action("Hide Terminal", &ToggleTerminal, Some("RepoView"))
                    .on_click(|_, window, cx| {
                        window.dispatch_action(Box::new(ToggleTerminal), cx);
                    }),
            );

        let body = if self.show_agents {
            self.render_overview(&statuses, cx)
        } else if let Some(tab) = self.tabs.get(self.active) {
            tab.view.clone().into_any_element()
        } else {
            crate::ui::empty_state(
                IconName::SquareTerminal,
                "No terminal open",
                Some("Press + for a shell, or Agent… to start an agent.".into()),
                cx,
            )
            .into_any_element()
        };

        v_flex()
            .key_context("TerminalPanel")
            .track_focus(&self.focus_handle)
            .size_full()
            .bg(cx.theme().background)
            .on_action(cx.listener(|this, _: &CloseTerminalTab, _, cx| this.close_active(cx)))
            .on_action(cx.listener(|this, _: &ClearTerminal, _, cx| this.clear_active(cx)))
            .on_action(cx.listener(|this, _: &NextTerminalTab, _, cx| this.cycle(1, cx)))
            .on_action(cx.listener(|this, _: &PreviousTerminalTab, _, cx| this.cycle(-1, cx)))
            .on_action(cx.listener(|this, _: &ShowAgents, _, cx| this.toggle_agents(cx)))
            .on_action(cx.listener(|this, _: &NewTerminal, window, cx| {
                if let Some(root) = this.repo_root.clone() {
                    this.open(root, None, None, window, cx);
                }
            }))
            .child(header)
            .child(div().flex_1().min_h_0().child(body))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wt(path: &str, branch: Option<&str>, detached: bool) -> Worktree {
        Worktree {
            path: PathBuf::from(path),
            head: Some("0123456789abcdef".into()),
            branch: branch.map(Into::into),
            is_main: false,
            is_bare: false,
            is_detached: detached,
            locked: None,
            prunable: None,
            changed_files: None,
            ahead_behind: None,
        }
    }

    #[test]
    fn labels_come_from_the_containing_worktree() {
        let wts = vec![
            wt("/src/fuji", Some("main"), false),
            wt("/src/fuji/nested-wt", Some("feature/x"), false),
            wt("/src/fuji-agent", None, true),
        ];
        assert_eq!(worktree_label(&wts, Path::new("/src/fuji")), "main");
        assert_eq!(
            worktree_label(&wts, Path::new("/src/fuji/crates/app")),
            "main"
        );
        assert_eq!(
            worktree_label(&wts, Path::new("/src/fuji/nested-wt/src")),
            "feature/x"
        );
        assert_eq!(
            worktree_label(&wts, Path::new("/src/fuji-agent")),
            "detached 01234567"
        );
        // Prefix matching is per path component, not per character.
        assert_eq!(
            worktree_label(&wts, Path::new("/src/fuji-other")),
            "fuji-other"
        );
        assert_eq!(worktree_label(&[], Path::new("/tmp/x")), "x");
    }
}
