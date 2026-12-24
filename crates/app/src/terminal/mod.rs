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
//! * [`mirror`]: the same terminal on a paired phone (`crate::mobile`).
//!
//! Other panes open terminals with [`open_terminal`] (an `Entity<RepoView>`)
//! or [`open_terminal_in`] (inside a `RepoView` update). `RepoView` forwards
//! palette actions through [`repo_view_actions`].

mod agent_dialog;
mod agent_events;
mod cells;
mod ime;
mod keys;
mod mirror;
mod panel;
mod procinfo;
mod profiles;
mod session;
mod status;
mod view;

use std::path::PathBuf;

use gpui_kit::{Context, Div, Entity, InteractiveElement as _, KeyBinding, Window};

use crate::actions::CommandEntry;
use crate::repo_view::RepoView;

pub use panel::{PanelEvent, TabExtras, TerminalPanel, worktree_label, worktree_root};
pub use procinfo::agent_label;
pub use status::TabStatus;
pub use profiles::{
    AgentProfile, CursorStylePref, FONT_SIZES, SCROLLBACK_CHOICES, TerminalConfigStore,
    init_terminal_config, terminal_config, update_terminal_config,
};
pub use session::{login_shell, phone_shell, shell_argv};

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
        ToggleAgentSplit,
        ToggleAgentChat,
    ]
);

/// Key bindings owned by this module. `Terminal` is the focused terminal
/// view, `TerminalPanel` the whole bottom panel (both deeper than
/// `RepoView`/`Workspace`, so ⌘W closes the terminal tab, not the repo tab,
/// and ⌘K clears instead of opening the palette).
///
/// Off macOS the shell owns Ctrl+letter, so the terminal's own shortcuts
/// use Ctrl+Shift (as GNOME Terminal and Windows Terminal do) and every
/// other Ctrl+letter shortcut is switched off inside the terminal.
pub fn key_bindings() -> Vec<KeyBinding> {
    let mac = cfg!(target_os = "macos");
    let k = |mac_key: &'static str, other: &'static str| if mac { mac_key } else { other };
    let mut bindings = vec![
        KeyBinding::new(k("cmd-w", "ctrl-shift-w"), CloseTerminalTab, Some("TerminalPanel")),
        KeyBinding::new(k("cmd-t", "ctrl-shift-t"), NewTerminal, Some("TerminalPanel")),
        KeyBinding::new(
            k("cmd-shift-]", "ctrl-pagedown"),
            NextTerminalTab,
            Some("TerminalPanel"),
        ),
        KeyBinding::new(
            k("cmd-shift-[", "ctrl-pageup"),
            PreviousTerminalTab,
            Some("TerminalPanel"),
        ),
        KeyBinding::new(k("cmd-k", "ctrl-shift-k"), ClearTerminal, Some("Terminal")),
        KeyBinding::new(k("cmd-c", "ctrl-shift-c"), TerminalCopy, Some("Terminal")),
        KeyBinding::new(k("cmd-v", "ctrl-shift-v"), TerminalPaste, Some("Terminal")),
        KeyBinding::new("ctrl-shift-`", NewTerminal, Some("RepoView")),
        KeyBinding::new(
            crate::ui::sk("secondary-shift-d"),
            ToggleAgentSplit,
            Some("RepoView"),
        ),
        KeyBinding::new(
            crate::ui::sk("secondary-shift-j"),
            ToggleAgentChat,
            Some("RepoView"),
        ),
    ];
    // Tab and Shift+Tab belong to the shell or agent (completion, Claude
    // Code's mode switch), not to moving focus between panes.
    bindings.extend(
        ["tab", "shift-tab"]
            .into_iter()
            .map(|key| KeyBinding::new(key, gpui_kit::NoAction, Some("Terminal"))),
    );
    if !mac {
        bindings.extend(
            SHELL_KEYS
                .iter()
                .map(|key| KeyBinding::new(key, gpui_kit::NoAction, Some("Terminal"))),
        );
    }
    bindings
}

/// Ctrl+letter, Ctrl+digit and a few more keys that belong to the shell
/// (Ctrl+C, Ctrl+W, Ctrl+R…) when a terminal has focus.
const SHELL_KEYS: &[&str] = &[
    "ctrl-a", "ctrl-b", "ctrl-c", "ctrl-d", "ctrl-e", "ctrl-f", "ctrl-g", "ctrl-h", "ctrl-i",
    "ctrl-j", "ctrl-k", "ctrl-l", "ctrl-m", "ctrl-n", "ctrl-o", "ctrl-p", "ctrl-q", "ctrl-r",
    "ctrl-s", "ctrl-t", "ctrl-u", "ctrl-v", "ctrl-w", "ctrl-x", "ctrl-y", "ctrl-z", "ctrl-0",
    "ctrl-1", "ctrl-2", "ctrl-3", "ctrl-4", "ctrl-5", "ctrl-6", "ctrl-7", "ctrl-8", "ctrl-9",
    "ctrl-[", "ctrl-]", "ctrl-\\", "ctrl-/", "ctrl-space", "ctrl-=", "ctrl--", "ctrl-,",
];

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
        CommandEntry {
            category: "Terminal",
            name: "Toggle Terminal and Live Diff Split",
            action: || Box::new(ToggleAgentSplit),
        },
        CommandEntry {
            category: "Terminal",
            name: "Toggle Agent Chat and Live Diff",
            action: || Box::new(ToggleAgentChat),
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

/// [`open_terminal_in`] with a name, environment, a prelude or a Run key
/// (see [`TabExtras`]).
pub fn open_terminal_extra(
    rv: &mut RepoView,
    cwd: PathBuf,
    command: Option<String>,
    name: Option<String>,
    extras: TabExtras,
    window: &mut Window,
    cx: &mut Context<RepoView>,
) {
    rv.set_terminal_visible(true, cx);
    let panel = rv.terminal_panel().clone();
    panel.update(cx, |p, cx| {
        p.open_extra(cwd, command, name, extras, window, cx);
    });
}

/// Opens a terminal tab named `name` in `cwd` running `command` (an
/// agent).
pub fn open_agent_tab(
    rv: &mut RepoView,
    cwd: PathBuf,
    command: String,
    name: String,
    window: &mut Window,
    cx: &mut Context<RepoView>,
) {
    open_terminal_named(rv, cwd, Some(command), Some(name), window, cx);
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
    .on_action(cx.listener(|rv, _: &ToggleAgentSplit, window, cx| {
        let on = !rv.agent_split();
        rv.set_agent_split(on, window, cx);
    }))
    .on_action(cx.listener(|rv, _: &ToggleAgentChat, window, cx| {
        rv.toggle_agent_chat(window, cx);
    }))
    .on_action(cx.listener(|rv, _: &ShowAgents, _, cx| {
        rv.set_terminal_visible(true, cx);
        let panel = rv.terminal_panel().clone();
        panel.update(cx, |p, cx| p.toggle_agents(cx));
    }))
}

#[cfg(test)]
mod tests {
    use gpui_kit::{KeyBinding, KeyContext, Keymap, Keystroke, actions};

    actions!(terminal_keys_test, [RootTab, RootTabPrev]);

    /// gpui-kit's Root binds Tab/Shift+Tab to "focus the next control"; inside
    /// a terminal they must reach the shell or agent instead.
    #[test]
    fn tab_and_shift_tab_are_not_taken_from_a_focused_terminal() {
        let mut bindings = vec![
            KeyBinding::new("tab", RootTab, Some("Root")),
            KeyBinding::new("shift-tab", RootTabPrev, Some("Root")),
        ];
        bindings.extend(super::key_bindings());
        let keymap = Keymap::new(bindings);
        let stack = |names: &[&str]| -> Vec<KeyContext> {
            names.iter().map(|n| KeyContext::parse(n).unwrap()).collect()
        };
        let in_terminal = stack(&["Root", "Workspace", "RepoView", "TerminalPanel", "Terminal"]);
        let elsewhere = stack(&["Root", "Workspace", "RepoView"]);
        for key in ["tab", "shift-tab"] {
            let input = [Keystroke::parse(key).unwrap()];
            let (taken, _) = keymap.bindings_for_input(&input, &in_terminal);
            assert!(taken.is_empty(), "{key} is taken from the terminal");
            let (taken, _) = keymap.bindings_for_input(&input, &elsewhere);
            assert_eq!(taken.len(), 1, "{key} still moves focus outside the terminal");
        }
    }
}
