//! CONTRACT: `TerminalPanel` is created once per repository tab by `RepoView::new`
//! (`TerminalPanel::new(repo_view, window, cx)`) and rendered by `RepoView`.
//! Extra key bindings go in [`key_bindings`] and palette entries in
//! [`commands`]; `actions.rs` calls both. Define this module's own
//! actions here with `gpui_kit::actions!`.
//!
//! Built-in terminal and agent terminals.
//!
//! * [`session`]: a PTY child (`portable-pty`) parsed by `alacritty_terminal`
//!   on a background thread; killed (SIGHUP, then SIGKILL) on drop.
//! * [`view`]: one tab: keys ([`keys`]), mouse selection, ⌘C/⌘V, scrollback,
//!   ⌘K; paints styled runs from [`cells`]. Text input (IME preedit, dead
//!   keys, press-and-hold, Thai) goes through GPUI's input handler; which
//!   keys bypass it is the rule at the top of [`ime`].
//! * [`panel`]: tabs with status ([`status`]), "+", "Agent…", Agents overview.
//! * [`agent_dialog`]: profile + worktree (or a new one through
//!   `RepoView::run_git_op`), profiles from [`profiles`]
//!   (`<config>/fuji/terminal.json`, live in a global that Settings edits).
//! * [`agent_events`]: what an agent says about itself (Claude Code hooks,
//!   OSC 9 notifications) for the "needs you" / "done" status and alerts.
//!
//! Other panes open terminals with [`open_terminal`] (an `Entity<RepoView>`)
//! or [`open_terminal_in`] (inside a `RepoView` update). `RepoView` forwards
//! palette actions through [`repo_view_actions`].

mod agent_dialog;
mod agent_events;
mod cells;
mod ime;
mod keys;
mod panel;
mod profiles;
mod session;
mod status;
mod view;

use std::path::PathBuf;

use gpui_kit::{Context, Div, Entity, InteractiveElement as _, KeyBinding, Window};

use crate::actions::CommandEntry;
use crate::repo_view::RepoView;

pub use panel::TerminalPanel;
pub use profiles::{
    CursorStylePref, FONT_SIZES, SCROLLBACK_CHOICES, TerminalConfigStore, init_terminal_config,
    terminal_config, update_terminal_config,
};

gpui_kit::actions!(
    terminal,
    [
        NewTerminal,
        NewAgent,
        CloseTerminalTab,
        ClearTerminal,
        TerminalCopy,
        TerminalPaste,
        NextTerminalTab,
        PreviousTerminalTab,
        ShowAgents,
    ]
);

/// Key bindings owned by this module. `Terminal` is the focused terminal
/// view, `TerminalPanel` the whole bottom panel (both deeper than
/// `RepoView`/`Workspace`, so ⌘W closes the terminal tab, not the repo tab,
/// and ⌘K clears instead of opening the palette).
pub fn key_bindings() -> Vec<KeyBinding> {
    vec![
        KeyBinding::new("cmd-w", CloseTerminalTab, Some("TerminalPanel")),
        KeyBinding::new("cmd-t", NewTerminal, Some("TerminalPanel")),
        KeyBinding::new("cmd-shift-]", NextTerminalTab, Some("TerminalPanel")),
        KeyBinding::new("cmd-shift-[", PreviousTerminalTab, Some("TerminalPanel")),
        KeyBinding::new("cmd-k", ClearTerminal, Some("Terminal")),
        KeyBinding::new("cmd-c", TerminalCopy, Some("Terminal")),
        KeyBinding::new("cmd-v", TerminalPaste, Some("Terminal")),
        KeyBinding::new("ctrl-shift-`", NewTerminal, Some("RepoView")),
    ]
}

/// Palette entries owned by this module.
pub fn commands() -> Vec<CommandEntry> {
    vec![
        CommandEntry {
            category: "Terminal",
            name: "New Terminal",
            action: || Box::new(NewTerminal),
        },
        CommandEntry {
            category: "Terminal",
            name: "New Agent…",
            action: || Box::new(NewAgent),
        },
        CommandEntry {
            category: "Terminal",
            name: "Close Terminal Tab",
            action: || Box::new(CloseTerminalTab),
        },
        CommandEntry {
            category: "Terminal",
            name: "Clear Terminal",
            action: || Box::new(ClearTerminal),
        },
        CommandEntry {
            category: "Terminal",
            name: "Show Agents Overview",
            action: || Box::new(ShowAgents),
        },
    ]
}

/// Opens a terminal tab in `cwd` (login shell, or `command` run by it) and
/// shows the panel. For code that holds an `Entity<RepoView>`.
#[allow(dead_code)] // shared API for other panes
pub fn open_terminal(
    repo_view: &Entity<RepoView>,
    cwd: PathBuf,
    command: Option<String>,
    window: &mut Window,
    cx: &mut gpui_kit::App,
) {
    repo_view.update(cx, |rv, cx| open_terminal_in(rv, cwd, command, window, cx));
}

/// [`open_terminal`] from inside a `RepoView` update (context menus,
/// `run_git_op_then` callbacks).
pub fn open_terminal_in(
    rv: &mut RepoView,
    cwd: PathBuf,
    command: Option<String>,
    window: &mut Window,
    cx: &mut Context<RepoView>,
) {
    open_terminal_named(rv, cwd, command, None, window, cx);
}

fn open_terminal_named(
    rv: &mut RepoView,
    cwd: PathBuf,
    command: Option<String>,
    name: Option<String>,
    window: &mut Window,
    cx: &mut Context<RepoView>,
) {
    rv.set_terminal_visible(true, cx);
    let panel = rv.terminal_panel().clone();
    panel.update(cx, |p, cx| {
        p.open(cwd, command, name, window, cx);
    });
}

/// Opens the New Agent dialog with the worktree containing `cwd` selected.
pub fn start_agent_dialog(
    rv: &mut RepoView,
    cwd: Option<PathBuf>,
    window: &mut Window,
    cx: &mut Context<RepoView>,
) {
    agent_dialog::open(rv, cwd, window, cx);
}

/// Handlers `RepoView` attaches to its root so palette commands (which
/// dispatch on the repository tab) reach the terminal panel.
pub fn repo_view_actions(el: Div, cx: &mut Context<RepoView>) -> Div {
    el.on_action(cx.listener(|rv, _: &NewTerminal, window, cx| {
        let cwd = rv.repo().workdir.clone();
        open_terminal_in(rv, cwd, None, window, cx);
    }))
    .on_action(cx.listener(|rv, _: &NewAgent, window, cx| {
        start_agent_dialog(rv, None, window, cx);
    }))
    .on_action(cx.listener(|rv, _: &CloseTerminalTab, window, cx| {
        let panel = rv.terminal_panel().clone();
        panel.update(cx, |p, cx| p.close_active(window, cx));
    }))
    .on_action(cx.listener(|rv, _: &ClearTerminal, _, cx| {
        let panel = rv.terminal_panel().clone();
        panel.update(cx, |p, cx| p.clear_active(cx));
    }))
    .on_action(cx.listener(|rv, _: &ShowAgents, _, cx| {
        rv.set_terminal_visible(true, cx);
        let panel = rv.terminal_panel().clone();
        panel.update(cx, |p, cx| p.toggle_agents(cx));
    }))
}
