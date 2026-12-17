//! The main toolbar of a repository tab, rendered by `RepoView` above the
//! sidebar / centre / right panes.
//!
//! Left to right: repository and branch pickers (`pickers.rs`), sync (Fetch,
//! Pull ↓N with its options menu, Push ↑N), branch (New Branch, Stash, Pop
//! with the stash count), Undo / Redo; the centre-mode switch (Graph / Files / Pull Requests)
//! in the middle; Terminal, command palette and Settings on the right.
//!
//! Every button dispatches the same action as its menu item / shortcut
//! (focus moves to the repository tab first when it is elsewhere), so the
//! behaviour stays in one place. "Pop" pops `stash@{0}` through
//! [`RepoView::run_git_op_outcome`], like the sidebar's stash menu.
//!
//! What is enabled and the counts come from the plain [`ToolbarState`]
//! (unit tested); [`render`] only lays it out.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Selectable as _, Sizable as _, h_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    Action, App, ClickEvent, Context, FocusHandle, Focusable as _, IntoElement, ParentElement as _,
    SharedString, StatefulInteractiveElement as _, Styled as _, Window, div, px,
};

use crate::actions::*;
use crate::icons::IconName;
use crate::repo_view::{CenterMode, GitOp, RepoView};
use crate::theme;

/// Height of the toolbar strip.
pub const TOOLBAR_H: gpui_kit::Pixels = px(44.);

/// Everything the toolbar shows, computed from the repository tab.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ToolbarState {
    /// Checked-out branch (`None` when detached / loading).
    pub branch: Option<String>,
    /// Commits to push (`↑N`).
    pub ahead: u32,
    /// Commits to pull (`↓N`).
    pub behind: u32,
    /// Whether the branch has an upstream (ahead/behind known).
    pub tracking: bool,
    /// Number of stashes.
    pub stashes: usize,
    /// "Undo <label>" when something can be undone.
    pub undo_label: Option<String>,
    pub redo_label: Option<String>,
    /// A fetch (manual or background) is running.
    pub fetching: bool,
    pub pulling: bool,
    pub pushing: bool,
    /// Any git operation is running.
    pub busy: bool,
    /// The repository has loaded at least once.
    pub loaded: bool,
}

impl ToolbarState {
    /// Builds the state from plain parts (see [`ToolbarState::of`]).
    /// `running` are the labels of the operations in flight
    /// ([`crate::repo_view::RunningOp::label`]).
    #[allow(clippy::too_many_arguments)]
    pub fn from_parts(
        loaded: bool,
        branch: Option<&str>,
        ahead_behind: Option<(u32, u32)>,
        stashes: usize,
        undo_label: Option<&str>,
        redo_label: Option<&str>,
        running: &[&str],
        background_fetch: bool,
    ) -> Self {
        let is = |name: &str| {
            running
                .iter()
                .any(|l| *l == name || l.starts_with(&format!("{name} ")))
        };
        Self {
            branch: branch.map(str::to_string),
            ahead: ahead_behind.map_or(0, |ab| ab.0),
            behind: ahead_behind.map_or(0, |ab| ab.1),
            tracking: ahead_behind.is_some(),
            stashes,
            undo_label: undo_label.map(str::to_string),
            redo_label: redo_label.map(str::to_string),
            fetching: is("Fetch") || background_fetch,
            pulling: is("Pull"),
            pushing: is("Push"),
            busy: !running.is_empty(),
            loaded,
        }
    }

    /// The state of a repository tab.
    pub fn of(view: &RepoView) -> Self {
        let model = view.model();
        let refs = model.refs.as_ref();
        let ab = refs
            .and_then(|r| r.head_branch())
            .and_then(|b| b.ahead_behind)
            .map(|ab| (ab.ahead, ab.behind));
        let labels: Vec<&str> = view
            .running_ops()
            .iter()
            .map(|r| r.label.as_ref())
            .collect();
        Self::from_parts(
            refs.is_some(),
            model.current_branch(),
            ab,
            refs.map_or(0, |r| r.stashes.len()),
            model.undo.undo_label.as_deref(),
            model.undo.redo_label.as_deref(),
            &labels,
            view.background_fetch.running,
        )
    }

    pub fn can_fetch(&self) -> bool {
        self.loaded && !self.fetching
    }

    /// Pull needs a checked-out branch.
    pub fn can_pull(&self) -> bool {
        self.loaded && self.branch.is_some() && !self.pulling && !self.pushing
    }

    /// Push needs a checked-out branch (it sets the upstream when missing).
    pub fn can_push(&self) -> bool {
        self.loaded && self.branch.is_some() && !self.pushing && !self.pulling
    }

    pub fn can_pop(&self) -> bool {
        self.loaded && self.stashes > 0 && !self.busy
    }

    pub fn can_undo(&self) -> bool {
        self.undo_label.is_some() && !self.busy
    }

    pub fn can_redo(&self) -> bool {
        self.redo_label.is_some() && !self.busy
    }

    /// Tooltip of the Undo button.
    pub fn undo_tooltip(&self) -> String {
        match &self.undo_label {
            Some(l) => format!("Undo “{l}”"),
            None => "Nothing to undo".into(),
        }
    }

    pub fn redo_tooltip(&self) -> String {
        match &self.redo_label {
            Some(l) => format!("Redo “{l}”"),
            None => "Nothing to redo".into(),
        }
    }

    /// Tooltip of the Pull button.
    pub fn pull_tooltip(&self) -> String {
        match (&self.branch, self.tracking, self.behind) {
            (None, _, _) => "Pull (check out a branch first)".into(),
            (Some(b), true, 0) => format!("Pull {b} (up to date)"),
            (Some(b), true, n) => format!("Pull {n} commit{} into {b}", plural(n)),
            (Some(b), false, _) => format!("Pull {b}"),
        }
    }

    /// Tooltip of the Push button.
    pub fn push_tooltip(&self) -> String {
        match (&self.branch, self.tracking, self.ahead) {
            (None, _, _) => "Push (check out a branch first)".into(),
            (Some(b), false, _) => format!("Push {b} and set its upstream"),
            (Some(b), true, 0) => format!("Push {b}"),
            (Some(b), true, n) => format!("Push {n} commit{} from {b}", plural(n)),
        }
    }

    /// Tooltip of the Pop button.
    pub fn pop_tooltip(&self) -> String {
        match self.stashes {
            0 => "No stashes to pop".into(),
            1 => "Pop the stash".into(),
            n => format!("Pop the latest of {n} stashes"),
        }
    }
}

fn plural(n: u32) -> &'static str {
    if n == 1 { "" } else { "s" }
}

/// Pops `stash@{0}` (the toolbar's Pop button).
pub fn pop_latest_stash(view: &mut RepoView, window: &mut Window, cx: &mut Context<RepoView>) {
    view.run_git_op_outcome(
        GitOp::undoable("Pop stash@{0}"),
        |ctx| Ok(git_core::stash::pop(&ctx.repo, 0)?),
        window,
        cx,
    )
    .detach();
}

/// A click handler that dispatches `action` to the repository tab.
fn dispatch<A: Action + Clone>(
    focus: &FocusHandle,
    action: A,
) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
    let focus = focus.clone();
    move |_, window, cx| {
        if !focus.contains_focused(window, cx) {
            window.focus(&focus, cx);
        }
        window.dispatch_action(action.boxed_clone(), cx);
    }
}

/// A show/hide toggle for one of the window's panels: accent-coloured and
/// selected while the panel is shown, so the same button closes it again.
fn panel_toggle<A: Action + Clone>(
    id: &'static str,
    icon_name: IconName,
    open: bool,
    (hide, show): (&'static str, &'static str),
    action: &A,
    focus: &FocusHandle,
    cx: &App,
) -> Button {
    Button::new(id)
        .ghost()
        .small()
        .icon(Icon::new(icon_name).text_color(if open {
            theme::accent(cx)
        } else {
            cx.theme().muted_foreground
        }))
        .selected(open)
        .tooltip_with_action(if open { hide } else { show }, action, Some("RepoView"))
        .on_click(dispatch(focus, action.clone()))
}

/// A thin vertical divider between toolbar groups.
fn divider(cx: &App) -> impl IntoElement {
    div().w(px(1.)).h(px(18.)).mx_1().bg(theme::hairline(cx))
}

/// A muted Lucide icon for a toolbar button.
/// Dimmed further when the button is disabled.
fn icon(name: IconName, enabled: bool, cx: &App) -> Icon {
    let muted = cx.theme().muted_foreground;
    Icon::new(name).text_color(if enabled { muted } else { muted.opacity(0.45) })
}

/// A labelled toolbar button: icon + short label (+ optional count).
fn labelled(
    id: &'static str,
    name: IconName,
    label: &'static str,
    enabled: bool,
    cx: &App,
) -> Button {
    Button::new(id)
        .ghost()
        .small()
        .icon(icon(name, enabled, cx))
        .label(label)
        .disabled(!enabled)
}

/// An icon-only toolbar button with a tooltip naming it and its shortcut.
fn icon_button(
    id: &'static str,
    name: IconName,
    tooltip: impl Into<SharedString>,
    action: &dyn Action,
    enabled: bool,
    cx: &App,
) -> Button {
    Button::new(id)
        .ghost()
        .small()
        .icon(icon(name, enabled, cx))
        .disabled(!enabled)
        .tooltip_with_action(tooltip, action, Some("RepoView"))
}

/// `↑2` / `↓3`: coloured, and always with its arrow (colour-blind safe).
fn count_badge(text: String, color: gpui_kit::Hsla) -> impl IntoElement {
    div()
        .px_1()
        .rounded(theme::CHIP_RADIUS)
        .bg(color.opacity(0.14))
        .text_xs()
        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
        .text_color(color)
        .child(text)
}

/// The centre-mode switch (Graph / Files / Pull Requests): a segmented
/// control, the selected segment raised on a recessed track.
fn mode_switch(current: CenterMode, focus: &FocusHandle, cx: &App) -> impl IntoElement {
    crate::ui::shell_segment_track("center-mode", cx).children(CenterMode::ALL.into_iter().map(
        |mode| {
            let (name, label) = match mode {
                CenterMode::Graph => (IconName::GitGraph, "Graph"),
                CenterMode::Files => (IconName::Files, "Files"),
                CenterMode::PullRequests => (IconName::GitPullRequest, "Pull Requests"),
            };
            let action: Box<dyn Action> = match mode {
                CenterMode::Graph => Box::new(ShowGraph),
                CenterMode::Files => Box::new(ShowFiles),
                CenterMode::PullRequests => Box::new(ShowPullRequests),
            };
            let tip_action = action.boxed_clone();
            let focus = focus.clone();
            crate::ui::shell_segment(label, name, label, mode == current, cx)
                .tooltip(move |window, cx| {
                    Tooltip::new(mode.label())
                        .action(&*tip_action, Some("RepoView"))
                        .build(window, cx)
                })
                .on_click(move |_, window, cx| {
                    if !focus.contains_focused(window, cx) {
                        window.focus(&focus, cx);
                    }
                    window.dispatch_action(action.boxed_clone(), cx);
                })
        },
    ))
}

/// Renders the toolbar of `view`.
pub fn render(
    view: &RepoView,
    _window: &mut Window,
    cx: &mut Context<RepoView>,
) -> impl IntoElement {
    let s = ToolbarState::of(view);
    let focus = view.focus_handle(cx);
    let center = view.center_mode();
    let terminal_open = view.terminal_visible();

    let sync = h_flex()
        .gap_0p5()
        .items_center()
        .child(
            labelled(
                "tb-fetch",
                IconName::CloudDownload,
                "Fetch",
                s.can_fetch(),
                cx,
            )
            .loading(s.fetching)
            .tooltip_with_action("Fetch all remotes", &Fetch, Some("RepoView"))
            .on_click(dispatch(&focus, Fetch)),
        )
        .child(
            labelled(
                "tb-pull",
                IconName::ArrowDownToLine,
                "Pull",
                s.can_pull(),
                cx,
            )
            .loading(s.pulling)
            .when(s.behind > 0, |b| {
                b.child(count_badge(format!("↓{}", s.behind), theme::behind(cx)))
            })
            .tooltip_with_action(s.pull_tooltip(), &Pull, Some("RepoView"))
            .on_click(dispatch(&focus, Pull)),
        )
        .child(crate::pickers::pull_menu(
            &focus,
            s.can_fetch(),
            s.can_pull(),
            cx,
        ))
        .child(
            labelled(
                "tb-push",
                IconName::ArrowUpFromLine,
                "Push",
                s.can_push(),
                cx,
            )
            .loading(s.pushing)
            .when(s.ahead > 0, |b| {
                b.child(count_badge(format!("↑{}", s.ahead), theme::ahead(cx)))
            })
            .tooltip_with_action(s.push_tooltip(), &Push, Some("RepoView"))
            .on_click(dispatch(&focus, Push)),
        );

    let branch = h_flex()
        .gap_0p5()
        .items_center()
        .child(
            labelled("tb-branch", IconName::GitBranchPlus, "Branch", s.loaded, cx)
                .tooltip_with_action("New branch at the selection", &NewBranch, Some("RepoView"))
                .on_click(dispatch(&focus, NewBranch)),
        )
        .child(
            labelled(
                "tb-stash",
                IconName::Archive,
                "Stash",
                s.loaded && !s.busy,
                cx,
            )
            .tooltip_with_action("Stash all changes", &Stash, Some("RepoView"))
            .on_click(dispatch(&focus, Stash)),
        )
        .child(
            labelled("tb-pop", IconName::ArchiveRestore, "Pop", s.can_pop(), cx)
                // How many stashes there are (neutral: not a warning).
                .when(s.stashes > 0, |b| {
                    b.child(count_badge(
                        s.stashes.to_string(),
                        cx.theme().muted_foreground,
                    ))
                })
                .tooltip(s.pop_tooltip())
                .on_click(cx.listener(|this, _, window, cx| pop_latest_stash(this, window, cx))),
        );

    let history = h_flex()
        .gap_0p5()
        .items_center()
        .child(
            icon_button(
                "tb-undo",
                IconName::Undo2,
                s.undo_tooltip(),
                &Undo,
                s.can_undo(),
                cx,
            )
            .on_click(dispatch(&focus, Undo)),
        )
        .child(
            icon_button(
                "tb-redo",
                IconName::Redo2,
                s.redo_tooltip(),
                &Redo,
                s.can_redo(),
                cx,
            )
            .on_click(dispatch(&focus, Redo)),
        );

    let right = h_flex()
        .gap_0p5()
        .items_center()
        .child(panel_toggle(
            "tb-sidebar",
            IconName::PanelLeft,
            view.sidebar_visible(),
            ("Hide Sidebar", "Show Sidebar"),
            &ToggleSidebar,
            &focus,
            cx,
        ))
        .child(panel_toggle(
            "tb-terminal",
            IconName::PanelBottom,
            terminal_open,
            ("Hide Terminal", "Show Terminal"),
            &ToggleTerminal,
            &focus,
            cx,
        ))
        .child(panel_toggle(
            "tb-details",
            IconName::PanelRight,
            view.detail_visible(),
            ("Hide Details", "Show Details"),
            &ToggleDetails,
            &focus,
            cx,
        ))
        .child(divider(cx))
        .child(
            icon_button(
                "tb-palette",
                IconName::Search,
                "Command Palette",
                &CommandPalette,
                true,
                cx,
            )
            .on_click(dispatch(&focus, CommandPalette)),
        )
        .child(
            icon_button(
                "tb-settings",
                IconName::Settings,
                "Settings",
                &OpenSettings,
                true,
                cx,
            )
            .on_click(dispatch(&focus, OpenSettings)),
        );

    // Left and right take equal room so the mode switch sits in the middle.
    h_flex()
        .h(TOOLBAR_H)
        .flex_none()
        .w_full()
        .px(theme::PAD_X)
        .items_center()
        .bg(theme::surface_chrome(cx))
        .border_b_1()
        .border_color(theme::hairline(cx))
        .child(
            h_flex()
                .flex_1()
                .flex_basis(px(0.))
                .min_w_0()
                .gap_1()
                .items_center()
                .overflow_hidden()
                .child(crate::pickers::repo_picker(view, &focus, cx))
                .child(crate::pickers::branch_picker(view, &focus, s.busy, cx))
                .child(divider(cx))
                .child(sync)
                .child(divider(cx))
                .child(branch)
                .child(divider(cx))
                .child(history),
        )
        .child(
            div()
                .flex_none()
                .px_3()
                .child(mode_switch(center, &focus, cx)),
        )
        .child(
            h_flex()
                .flex_1()
                .flex_basis(px(0.))
                .min_w_0()
                .justify_end()
                .items_center()
                .child(right),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(running: &[&str]) -> ToolbarState {
        ToolbarState::from_parts(
            true,
            Some("main"),
            Some((2, 3)),
            1,
            Some("Commit"),
            None,
            running,
            false,
        )
    }

    #[test]
    fn counts_and_flags() {
        let s = state(&[]);
        assert_eq!((s.ahead, s.behind), (2, 3));
        assert!(s.tracking);
        assert!(s.can_fetch() && s.can_pull() && s.can_push());
        assert!(s.can_pop());
        assert!(s.can_undo());
        assert!(!s.can_redo());
        assert_eq!(s.undo_tooltip(), "Undo “Commit”");
        assert_eq!(s.redo_tooltip(), "Nothing to redo");
        assert_eq!(s.pull_tooltip(), "Pull 3 commits into main");
        assert_eq!(s.push_tooltip(), "Push 2 commits from main");
        assert_eq!(s.pop_tooltip(), "Pop the stash");
    }

    #[test]
    fn running_operations_disable_buttons() {
        let s = state(&["Fetch"]);
        assert!(s.fetching && !s.can_fetch());
        assert!(s.can_pull(), "fetch doesn't block pull");
        assert!(!s.can_pop() && !s.can_undo(), "busy");

        let s = state(&["Pull main"]);
        assert!(s.pulling && !s.can_pull() && !s.can_push());
        let s = state(&["Push main"]);
        assert!(s.pushing && !s.can_push());
        // A label that only starts with the word isn't that operation.
        let s = state(&["Pushover"]);
        assert!(!s.pushing && s.busy);

        let bg = ToolbarState::from_parts(true, Some("main"), None, 0, None, None, &[], true);
        assert!(bg.fetching && !bg.busy);
    }

    #[test]
    fn detached_and_untracked() {
        let s = ToolbarState::from_parts(true, None, None, 0, None, None, &[], false);
        assert!(!s.can_pull() && !s.can_push() && !s.can_pop() && !s.can_undo());
        assert_eq!(s.pull_tooltip(), "Pull (check out a branch first)");

        let s = ToolbarState::from_parts(true, Some("topic"), None, 3, None, None, &[], false);
        assert!(!s.tracking && s.can_push());
        assert_eq!(s.push_tooltip(), "Push topic and set its upstream");
        assert_eq!(s.pop_tooltip(), "Pop the latest of 3 stashes");

        let s = ToolbarState::from_parts(false, None, None, 0, None, None, &[], false);
        assert!(!s.can_fetch(), "nothing loaded yet");
    }
}
