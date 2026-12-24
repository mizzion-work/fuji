//! The main toolbar of a repository tab, rendered by `RepoView` above the
//! sidebar / centre / right panes.
//!
//! Left to right: repository and branch pickers (`pickers.rs`), sync (Fetch,
//! Pull ↓N with its options menu, Push ↑N), branch (New Branch, Stash, Pop
//! with the stash count), Undo / Redo; the centre-mode switch (Graph / Files / Pull Requests)
//! in the middle; panel toggles, command palette, Light/Dark and Settings on
//! the right.
//!
//! When the window is too narrow for the left group, it sheds labels a step
//! at a time ([`ToolbarFit`]) rather than running under the mode switch:
//! names stay in the tooltips.
//!
//! Every button dispatches the same action as its menu item / shortcut
//! (focus moves to the repository tab first when it is elsewhere), so the
//! behaviour stays in one place. "Pop" pops `stash@{0}` through
//! [`RepoView::run_git_op_outcome`], like the sidebar's stash menu.
//!
//! What is enabled and the counts come from the plain [`ToolbarState`]
//! (unit tested); [`render`] only lays it out.

use std::cell::RefCell;
use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Selectable as _, Sizable as _, h_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    Action, App, ClickEvent, Context, FocusHandle, Focusable as _, IntoElement, ParentElement as _,
    SharedString, StatefulInteractiveElement as _, Styled as _, Window, div, px,
    TestSupportExt as _,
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

/// How far the left group has been compacted to fit beside the mode switch.
///
/// Each level keeps everything the one before it hid:
/// 1. Branch, Stash and Pop lose their labels;
/// 2. Fetch, Pull and Push lose theirs (the ↑/↓ counts stay);
/// 3. the mode switch shows icons only;
/// 4. the repository and branch pickers get narrower;
/// 5. Undo / Redo hide (they stay in the Edit menu and on ⌘Z / ⇧⌘Z);
/// 6. the mode switch leaves the middle and sits right after the group.
///
/// Past that the group is clipped at its edge, still never under the
/// switch.
#[derive(Debug, Clone, Default)]
pub struct ToolbarFit {
    level: usize,
    /// The left group's natural width last seen at each level.
    widths: [Option<f32>; ToolbarFit::LEVELS],
    /// The mode switch's width last seen at each level.
    centers: [Option<f32>; ToolbarFit::LEVELS],
}

impl ToolbarFit {
    pub const MAX: usize = 6;
    const LEVELS: usize = Self::MAX + 1;
    /// Room to spare before stepping back to a roomier level, so a window
    /// at the edge doesn't flicker between two.
    const SLACK: f32 = 12.0;

    #[cfg(test)]
    pub fn level(&self) -> usize {
        self.level
    }

    pub fn labels_branch(&self) -> bool {
        self.level < 1
    }
    pub fn labels_sync(&self) -> bool {
        self.level < 2
    }
    pub fn labels_mode(&self) -> bool {
        self.level < 3
    }
    pub fn wide_pickers(&self) -> bool {
        self.level < 4
    }
    pub fn shows_history(&self) -> bool {
        self.level < 5
    }
    pub fn centered(&self) -> bool {
        self.level < 6
    }

    /// Takes this frame's measurements: the left group's natural width,
    /// the room half the toolbar gives it beside a centred switch, and the
    /// mode switch's width. Returns
    /// whether the level changed (the toolbar needs another render).
    pub fn update(&mut self, natural: f32, room: f32, center: f32) -> bool {
        // The names (repository, branch) and counts change the width at
        // every level alike: carry the change over to the other levels.
        if let Some(old) = self.widths[self.level] {
            let delta = natural - old;
            if delta.abs() > 0.5 {
                for (i, w) in self.widths.iter_mut().enumerate() {
                    if i != self.level {
                        if let Some(w) = w {
                            *w += delta;
                        }
                    }
                }
            }
        }
        self.widths[self.level] = Some(natural);
        self.centers[self.level] = Some(center);

        if natural > room + 0.5 && self.level < Self::MAX {
            self.level += 1;
            return true;
        }
        if self.level > 0 {
            let k = self.level - 1;
            if let Some(w) = self.widths[k] {
                // Left and right halves share what the switch leaves.
                let room_k = room + (center - self.centers[k].unwrap_or(center)) / 2.0;
                if w + Self::SLACK <= room_k {
                    self.level = k;
                    return true;
                }
            }
        }
        false
    }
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
/// Without `show_label` only the icon (the tooltip still names it).
fn labelled(
    id: &'static str,
    name: IconName,
    label: &'static str,
    show_label: bool,
    enabled: bool,
    cx: &App,
) -> Button {
    Button::new(id)
        .ghost()
        .small()
        .icon(icon(name, enabled, cx))
        .when(show_label, |b| b.label(label))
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
fn mode_switch(
    current: CenterMode,
    show_labels: bool,
    focus: &FocusHandle,
    cx: &App,
) -> impl IntoElement {
    crate::ui::shell_segment_track("center-mode", cx).children(CenterMode::ALL.into_iter().map(
        |mode| {
            let (name, label) = match mode {
                CenterMode::Graph => (IconName::GitGraph, "Graph"),
                CenterMode::Files => (IconName::Files, "Files"),
                CenterMode::PullRequests => (IconName::GitPullRequest, "Pull Requests"),
                CenterMode::Worktrees => (IconName::Layers, "Worktrees"),
                CenterMode::Containers => (IconName::Container, "Containers"),
                CenterMode::Ci => (IconName::Workflow, "CI"),
            };
            let action: Box<dyn Action> = match mode {
                CenterMode::Graph => Box::new(ShowGraph),
                CenterMode::Files => Box::new(ShowFiles),
                CenterMode::PullRequests => Box::new(ShowPullRequests),
                CenterMode::Worktrees => Box::new(ShowWorktrees),
                CenterMode::Containers => Box::new(ShowContainers),
                CenterMode::Ci => Box::new(ShowCi),
            };
            let tip_action = action.boxed_clone();
            let focus = focus.clone();
            let shown = if show_labels { label } else { "" };
            crate::ui::shell_segment(label, name, shown, mode == current, cx)
                .aria_label(mode.label())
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
                .test_support()
        },
    ))
}

/// The Light/Dark switch: shows where a press takes you (a moon in light
/// mode, a sun in dark mode).
fn appearance_button(focus: &FocusHandle, cx: &App) -> Button {
    let (name, tip) = if theme::is_dark(cx) {
        (IconName::Sun, "Switch to Light Appearance")
    } else {
        (IconName::Moon, "Switch to Dark Appearance")
    };
    icon_button("tb-appearance", name, tip, &SwitchAppearance, true, cx)
        .on_click(dispatch(focus, SwitchAppearance))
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
    let fit = view.toolbar_fit.borrow().clone();

    let sync = h_flex()
        .gap_0p5()
        .items_center()
        .child(
            labelled(
                "tb-fetch",
                IconName::CloudDownload,
                "Fetch",
                fit.labels_sync(),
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
                fit.labels_sync(),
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
                fit.labels_sync(),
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
            labelled(
                "tb-branch",
                IconName::GitBranchPlus,
                "Branch",
                fit.labels_branch(),
                s.loaded,
                cx,
            )
            .tooltip_with_action("New branch at the selection", &NewBranch, Some("RepoView"))
            .on_click(dispatch(&focus, NewBranch)),
        )
        .child(
            labelled(
                "tb-stash",
                IconName::Archive,
                "Stash",
                fit.labels_branch(),
                s.loaded && !s.busy,
                cx,
            )
            .tooltip_with_action("Stash all changes", &Stash, Some("RepoView"))
            .on_click(dispatch(&focus, Stash)),
        )
        .child(
            labelled(
                "tb-pop",
                IconName::ArchiveRestore,
                "Pop",
                fit.labels_branch(),
                s.can_pop(),
                cx,
            )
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
        .child(crate::run::toolbar_button(view, fit.labels_sync(), cx))
        .child(divider(cx))
        .child(panel_toggle(
            "tb-sidebar",
            IconName::PanelLeft,
            view.panel_shown(crate::responsive::Side::Left),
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
            view.panel_shown(crate::responsive::Side::Right),
            ("Hide Details", "Show Details"),
            &ToggleDetails,
            &focus,
            cx,
        ))
        .child(divider(cx))
        .child(crate::tour::anchored(
            crate::tour::Anchor::Palette,
            icon_button(
                "tb-palette",
                IconName::Search,
                "Command Palette",
                &CommandPalette,
                true,
                cx,
            )
            .on_click(dispatch(&focus, CommandPalette)),
        ))
        .child(appearance_button(&focus, cx))
        .child(crate::tour::anchored(
            crate::tour::Anchor::Settings,
            icon_button(
                "tb-settings",
                IconName::Settings,
                "Settings",
                &OpenSettings,
                true,
                cx,
            )
            .on_click(dispatch(&focus, OpenSettings)),
        ));

    // Left and right take equal room so the mode switch sits in the middle.
    // The left group keeps its natural width inside its half; after layout
    // the two are compared and the group compacts or relaxes a step.
    let measured = Rc::new(RefCell::new(0.0_f32));
    let weak = cx.entity().downgrade();
    let fit_cell = view.toolbar_fit.clone();
    let row = h_flex()
        .h(TOOLBAR_H)
        .flex_none()
        .w_full()
        .px(theme::PAD_X)
        .items_center()
        .on_children_prepainted({
            let measured = measured.clone();
            move |bounds, _, cx| {
                let (Some(left), Some(center), Some(right)) =
                    (bounds.first(), bounds.get(1), bounds.get(2))
                else {
                    return;
                };
                let natural = *measured.borrow();
                let center_w = f32::from(center.size.width);
                let total = f32::from(left.size.width) + center_w + f32::from(right.size.width);
                let changed =
                    fit_cell
                        .borrow_mut()
                        .update(natural, (total - center_w) / 2.0, center_w);
                if changed {
                    let weak = weak.clone();
                    cx.defer(move |cx| {
                        weak.update(cx, |_, cx| cx.notify()).ok();
                    });
                }
            }
        })
        .child(
            h_flex()
                .when(fit.centered(), |d| d.flex_1().flex_basis(px(0.)))
                .min_w_0()
                .items_center()
                .overflow_hidden()
                .on_children_prepainted(move |bounds, _, _| {
                    if let Some(b) = bounds.first() {
                        *measured.borrow_mut() = f32::from(b.size.width);
                    }
                })
                .child(
                    h_flex()
                        .relative()
                        .flex_none()
                        .gap_1()
                        .items_center()
                        .child(crate::tour::anchor(crate::tour::Anchor::Actions))
                        .child(crate::pickers::repo_picker(
                            view,
                            &focus,
                            fit.wide_pickers(),
                            cx,
                        ))
                        .child(crate::pickers::branch_picker(
                            view,
                            &focus,
                            s.busy,
                            fit.wide_pickers(),
                            cx,
                        ))
                        .child(divider(cx))
                        .child(sync)
                        .child(divider(cx))
                        .child(branch)
                        .when(fit.shows_history(), |row| {
                            row.child(divider(cx)).child(history)
                        }),
                ),
        )
        .child(
            div()
                .flex_none()
                .px_3()
                .child(crate::tour::anchored(
                    crate::tour::Anchor::Views,
                    mode_switch(center, fit.labels_mode(), &focus, cx),
                )),
        )
        .child(
            h_flex()
                // Once the switch has left the middle, the panel toggles and
                // Settings keep their room: the left group is the one clipped.
                .map(|d| {
                    if fit.centered() {
                        d.flex_1().flex_basis(px(0.)).min_w_0()
                    } else {
                        d.flex_grow(1.).flex_shrink_0()
                    }
                })
                .justify_end()
                .items_center()
                .overflow_hidden()
                .child(right),
        );
    crate::pane_style::toolbar(row, cx)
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
    fn fit_compacts_until_it_fits_and_relaxes_with_room() {
        let mut f = ToolbarFit::default();
        // Natural widths per level: labels drop, then the switch shrinks.
        let natural = [700.0, 640.0, 560.0, 560.0, 500.0, 440.0];
        let center = [300.0, 300.0, 300.0, 120.0, 120.0, 120.0];
        let total = 1300.0; // left room = (total - center) / 2
        let step = |f: &mut ToolbarFit| {
            let l = f.level();
            f.update(natural[l], (total - center[l]) / 2.0, center[l])
        };
        while step(&mut f) {}
        // 500 room at level 0..2, 590 at 3+: 560 fits at level 3.
        assert_eq!(f.level(), 3);
        assert!(!f.labels_mode() && f.shows_history());
        // Stays put (no flicker).
        assert!(!step(&mut f));

        // Wider window: room for level 2's 560 + slack in (1500 - 300) / 2.
        let mut f2 = f.clone();
        let total = 1500.0;
        let step = |f: &mut ToolbarFit| {
            let l = f.level();
            f.update(natural[l], (total - center[l]) / 2.0, center[l])
        };
        while step(&mut f2) {}
        // 600 room at levels 0..2: level 2's 560 fits, level 1's 640 doesn't.
        assert_eq!(f2.level(), 2);
    }

    #[test]
    fn fit_never_passes_the_last_level() {
        let mut f = ToolbarFit::default();
        for _ in 0..20 {
            f.update(900.0, 100.0, 100.0);
        }
        assert_eq!(f.level(), ToolbarFit::MAX);
        assert!(!f.shows_history() && !f.wide_pickers());
    }

    #[test]
    fn fit_follows_a_name_getting_shorter() {
        let mut f = ToolbarFit::default();
        f.update(700.0, 600.0, 200.0); // 0 -> 1
        f.update(650.0, 600.0, 200.0); // 1 -> 2
        f.update(580.0, 600.0, 200.0); // fits at 2
        assert_eq!(f.level(), 2);
        // A shorter branch name: 100px narrower at every level.
        assert!(f.update(480.0, 600.0, 200.0));
        assert_eq!(f.level(), 1, "level 1 is now 550");
        // Level 0 is now 600: fits exactly, but not with the slack.
        assert!(!f.update(550.0, 600.0, 200.0));
        assert_eq!(f.level(), 1);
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
