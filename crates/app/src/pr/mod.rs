//! CONTRACT: `PullRequestsPane` is created once per repository tab by `RepoView::new`
//! (`PullRequestsPane::new(repo_view, window, cx)`) and rendered by `RepoView`.
//! Extra key bindings go in [`key_bindings`] and palette entries in
//! [`commands`]; `actions.rs` calls both. Define this module's own
//! actions here with `gpui_kit::actions!`.
//!
//! Placeholder until the M5 agent fills it in.

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::{
    App, Context, Entity, FocusHandle, Focusable, IntoElement, KeyBinding, ParentElement as _,
    Render, Styled as _, Window, div,
};

use forge as _; // used once the PR pane is built

use crate::actions::CommandEntry;
use crate::repo_view::RepoView;

pub struct PullRequestsPane {
    #[allow(dead_code)]
    repo_view: Entity<RepoView>,
    focus_handle: FocusHandle,
}

impl PullRequestsPane {
    pub fn new(repo_view: Entity<RepoView>, _window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self {
            repo_view,
            focus_handle: cx.focus_handle(),
        }
    }
}

impl Focusable for PullRequestsPane {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for PullRequestsPane {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .text_sm()
            .text_color(cx.theme().muted_foreground)
            .child("Pull requests (coming in M5)")
    }
}

/// Key bindings owned by this module.
pub fn key_bindings() -> Vec<KeyBinding> {
    Vec::new()
}

/// Palette entries owned by this module.
pub fn commands() -> Vec<CommandEntry> {
    Vec::new()
}
