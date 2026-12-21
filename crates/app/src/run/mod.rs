//! Run per worktree: the repository's named commands (dev, test, build…)
//! run in any worktree, each in a terminal tab of its own, with a block of
//! ports that no other worktree uses; and the setup a new worktree gets.
//!
//! The commands live in `<common git dir>/fuji/run.json`
//! (`git_core::run_config`), shared by every worktree of the clone and
//! edited in Settings ▸ Run ([`RunSettings`]). [`RunConfigs`] caches them
//! and tells the toolbar and the board when Settings changes one.
//!
//! Where a command runs: [`target`] is the worktree the live diff shows
//! when the agent split is open, else the tab's own worktree. The board's
//! worktree panel runs in the selected worktree.
//!
//! New worktrees: `git_core::worktree::add_worktree` copies the files the
//! config lists (`.env*`); [`new_worktree_extras`] puts the setup step
//! ahead of an agent started there, [`after_worktree_created`] runs it in
//! a tab of its own for a worktree made by hand.

mod settings_view;

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use git_core::run_config::{self, RunCommand, RunConfig};
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::component::notification::Notification;
use gpui_kit::{App, Context, Global, WeakEntity, Window};

use crate::repo_view::RepoView;
use crate::terminal::TabExtras;

pub use settings_view::RunSettings;

/// Loaded run configs by shared git dir.
#[derive(Default)]
pub struct RunConfigs {
    map: HashMap<PathBuf, RunConfig>,
}

impl Global for RunConfigs {}

/// The worktree a toolbar Run uses: the live diff's when the agent split
/// shows, else the tab's own.
pub fn target(rv: &RepoView, cx: &App) -> PathBuf {
    if rv.agent_split() {
        rv.terminal_root(cx)
    } else {
        rv.repo().workdir.clone()
    }
}

/// The main worktree of `rv`'s repository.
pub fn main_workdir(rv: &RepoView) -> PathBuf {
    rv.model()
        .worktrees
        .iter()
        .find(|w| w.is_main)
        .map(|w| w.path.clone())
        .unwrap_or_else(|| rv.repo().workdir.clone())
}

/// The repository's run config (read once, then cached).
pub fn config(rv: &RepoView, cx: &mut App) -> RunConfig {
    let common = rv.repo().common_dir.clone();
    if let Some(c) = cx
        .try_global::<RunConfigs>()
        .and_then(|g| g.map.get(&common))
    {
        return c.clone();
    }
    let c = run_config::load(&common, &main_workdir(rv));
    cx.default_global::<RunConfigs>()
        .map
        .insert(common, c.clone());
    c
}

/// Saves a repository's config and tells whoever shows it.
pub fn save(common_dir: &Path, config: RunConfig, cx: &mut App) -> Result<(), String> {
    run_config::save(common_dir, &config).map_err(|e| e.to_string())?;
    cx.default_global::<RunConfigs>()
        .map
        .insert(common_dir.to_path_buf(), config.sanitized());
    Ok(())
}

/// The terminal tab key of `name` in `worktree`.
fn key(worktree: &Path, name: &str) -> String {
    format!("{}\u{0}{name}", worktree.display())
}

/// Branch or folder of `worktree` for tab names.
fn label(rv: &RepoView, worktree: &Path) -> String {
    crate::terminal::worktree_label(&rv.model().worktrees, worktree)
}

/// Port, environment and `{port}` filling for a command in `worktree`.
fn prepared(
    rv: &RepoView,
    worktree: &Path,
    config: &RunConfig,
) -> Result<(u16, Vec<(String, String)>), String> {
    let common = rv.repo().common_dir.clone();
    let port =
        run_config::port_for(&common, worktree, config.port_start).map_err(|e| e.to_string())?;
    Ok((port, run_config::env(port, worktree, &main_workdir(rv))))
}

/// The worktree's port (giving it a block if it has none yet).
pub fn port(rv: &RepoView, worktree: &Path, cx: &mut App) -> Option<u16> {
    let config = config(rv, cx);
    run_config::port_for(&rv.repo().common_dir, worktree, config.port_start).ok()
}

fn failed(what: &str, e: String, window: &mut Window, cx: &mut App) {
    window.push_notification(Notification::error(e).title(what.to_string()), cx);
}

/// Runs `command` in `worktree`, in its own terminal tab (one running
/// already is stopped and started again).
pub fn run(
    rv: &mut RepoView,
    worktree: PathBuf,
    command: &RunCommand,
    window: &mut Window,
    cx: &mut Context<RepoView>,
) {
    let config = config(rv, cx);
    let (port, env) = match prepared(rv, &worktree, &config) {
        Ok(p) => p,
        Err(e) => return failed("Couldn't run", e, window, cx),
    };
    let line = run_config::fill(command.command.trim(), port);
    // The panel adds the worktree to the tab's name.
    let name = command.name.trim().to_string();
    let extras = TabExtras {
        env,
        prelude: None,
        run: Some(key(&worktree, command.name.trim())),
    };
    crate::terminal::open_terminal_extra(rv, worktree, Some(line), Some(name), extras, window, cx);
}

/// Stops `name` in `worktree` (closes its tab).
pub fn stop(rv: &mut RepoView, worktree: &Path, name: &str, cx: &mut Context<RepoView>) {
    let k = key(worktree, name);
    rv.terminal_panel()
        .clone()
        .update(cx, |p, cx| p.stop_run(&k, cx));
}

/// Brings the tab of `name` in `worktree` to the front.
pub fn show(rv: &mut RepoView, worktree: &Path, name: &str, cx: &mut Context<RepoView>) {
    let k = key(worktree, name);
    rv.set_terminal_visible(true, cx);
    rv.terminal_panel()
        .clone()
        .update(cx, |p, cx| p.show_run(&k, cx));
}

/// Whether `name` runs in `worktree`: `None` no tab, `Some(false)` ended.
pub fn state(rv: &RepoView, worktree: &Path, name: &str, cx: &App) -> Option<bool> {
    rv.terminal_panel()
        .read(cx)
        .run_state(&key(worktree, name), cx)
}

/// Runs the setup step in `worktree`, in a tab of its own.
pub fn setup(
    rv: &mut RepoView,
    worktree: PathBuf,
    window: &mut Window,
    cx: &mut Context<RepoView>,
) {
    let config = config(rv, cx);
    let Some(cmd) = config.setup_command().map(str::to_string) else {
        return;
    };
    let cmd = RunCommand::new("setup", &cmd);
    run(rv, worktree, &cmd, window, cx);
}

/// Copies the config's files from the main worktree into `worktree` again
/// (keeps files already there).
pub fn copy_files(
    rv: &mut RepoView,
    worktree: PathBuf,
    window: &mut Window,
    cx: &mut Context<RepoView>,
) {
    let config = config(rv, cx);
    let main = main_workdir(rv);
    match run_config::copy_files(&main, &worktree, &config.copy) {
        Ok(copied) if copied.is_empty() => window.push_notification(
            Notification::info("Nothing new to copy: every file is there already.")
                .title("Copy files"),
            cx,
        ),
        Ok(copied) => window.push_notification(
            Notification::success(
                copied
                    .iter()
                    .map(|p| p.display().to_string())
                    .collect::<Vec<_>>()
                    .join(", "),
            )
            .title("Copied from the main worktree"),
            cx,
        ),
        Err(e) => failed("Copy files", e.to_string(), window, cx),
    }
}

/// For an agent started in a worktree just made: the setup step first, and
/// the worktree's port in its environment.
pub fn new_worktree_extras(rv: &RepoView, worktree: &Path, cx: &mut App) -> TabExtras {
    let config = config(rv, cx);
    let env = prepared(rv, worktree, &config)
        .map(|(_, env)| env)
        .unwrap_or_default();
    TabExtras {
        env,
        prelude: config.setup_command().map(str::to_string),
        run: None,
    }
}

/// A worktree made by hand: its setup step runs in a tab of its own.
pub fn after_worktree_created(
    rv: &mut RepoView,
    worktree: PathBuf,
    window: &mut Window,
    cx: &mut Context<RepoView>,
) {
    if config(rv, cx).setup_command().is_some() {
        setup(rv, worktree, window, cx);
    }
}

/// Opens Settings at Run.
pub fn edit(window: &mut Window, cx: &mut App) {
    crate::settings::open_at(crate::settings::Section::Run, window, cx);
}

/// The Run menu for `worktree`: each command (Run, or Restart and Stop
/// while it runs), Setup, Copy files, the worktree's address, Edit.
pub fn menu(
    menu: PopupMenu,
    rv: WeakEntity<RepoView>,
    worktree: PathBuf,
    cx: &mut App,
) -> PopupMenu {
    let Some(view) = rv.upgrade() else {
        return menu;
    };
    let (config, port, states) = view.update(cx, |v, cx| {
        let config = config(v, cx);
        let port = port(v, &worktree, cx);
        let states: Vec<Option<bool>> = config
            .usable()
            .map(|c| state(v, &worktree, c.name.trim(), cx))
            .collect();
        (config, port, states)
    });
    let mut menu = menu;
    let commands: Vec<RunCommand> = config.usable().cloned().collect();
    if commands.is_empty() {
        menu = menu.item(PopupMenuItem::new("No run commands yet").disabled(true));
    }
    for (c, st) in commands.into_iter().zip(states) {
        let running = st == Some(true);
        let verb = if running { "Restart" } else { "Run" };
        let (w, wt, cmd) = (rv.clone(), worktree.clone(), c.clone());
        menu = menu.item(
            PopupMenuItem::new(format!("{verb} {}", c.name.trim())).on_click(
                move |_, window, cx| {
                    let (wt, cmd) = (wt.clone(), cmd.clone());
                    w.update(cx, |v, cx| run(v, wt, &cmd, window, cx)).ok();
                },
            ),
        );
        if st.is_some() {
            let (w, wt, name) = (rv.clone(), worktree.clone(), c.name.trim().to_string());
            menu = menu.item(PopupMenuItem::new(format!("Show {name} Output")).on_click(
                move |_, _, cx| {
                    w.update(cx, |v, cx| show(v, &wt, &name, cx)).ok();
                },
            ));
        }
        if running {
            let (w, wt, name) = (rv.clone(), worktree.clone(), c.name.trim().to_string());
            menu = menu.item(PopupMenuItem::new(format!("Stop {name}")).on_click(
                move |_, _, cx| {
                    w.update(cx, |v, cx| stop(v, &wt, &name, cx)).ok();
                },
            ));
        }
    }
    menu = menu.separator();
    if let Some(setup_cmd) = config.setup_command() {
        let (w, wt) = (rv.clone(), worktree.clone());
        menu = menu.item(
            PopupMenuItem::new(format!("Run Setup ({})", short(setup_cmd))).on_click(
                move |_, window, cx| {
                    let wt = wt.clone();
                    w.update(cx, |v, cx| setup(v, wt, window, cx)).ok();
                },
            ),
        );
    }
    if !config.copy.is_empty() && worktree != main_workdir(view.read(cx)) {
        let (w, wt) = (rv.clone(), worktree.clone());
        menu = menu.item(
            PopupMenuItem::new(format!(
                "Copy {} from Main Worktree",
                config.copy.join(", ")
            ))
            .on_click(move |_, window, cx| {
                let wt = wt.clone();
                w.update(cx, |v, cx| copy_files(v, wt, window, cx)).ok();
            }),
        );
    }
    if let Some(port) = port {
        let url = format!("http://localhost:{port}");
        menu = menu.item(
            PopupMenuItem::new(format!("Open {url}")).on_click(move |_, _, cx| cx.open_url(&url)),
        );
    }
    menu.separator()
        .item(PopupMenuItem::new("Edit Run Commands…").on_click(|_, window, cx| edit(window, cx)))
}

gpui_kit::actions!(
    run,
    [RunFirstCommand, StopRunCommands, RunSetup, EditRunCommands]
);

/// Palette entries owned by this module.
pub fn commands() -> Vec<crate::actions::CommandEntry> {
    use crate::actions::CommandEntry;
    vec![
        CommandEntry {
            category: "Run",
            name: "Run: First Command in This Worktree",
            action: || Box::new(RunFirstCommand),
        },
        CommandEntry {
            category: "Run",
            name: "Run: Stop Commands in This Worktree",
            action: || Box::new(StopRunCommands),
        },
        CommandEntry {
            category: "Run",
            name: "Run: Setup This Worktree",
            action: || Box::new(RunSetup),
        },
        CommandEntry {
            category: "Run",
            name: "Run: Edit Run Commands…",
            action: || Box::new(EditRunCommands),
        },
    ]
}

/// Handlers `RepoView` adds to its root for this module's actions.
pub fn bind_actions(el: gpui_kit::Div, cx: &mut Context<RepoView>) -> gpui_kit::Div {
    use gpui_kit::InteractiveElement as _;
    el.on_action(cx.listener(|rv, _: &RunFirstCommand, window, cx| {
        run_first(rv, window, cx);
    }))
    .on_action(cx.listener(|rv, _: &StopRunCommands, _, cx| {
        let wt = target(rv, cx);
        let names: Vec<String> = config(rv, cx)
            .usable()
            .map(|c| c.name.trim().to_string())
            .chain(["setup".to_string()])
            .collect();
        for name in names {
            stop(rv, &wt, &name, cx);
        }
    }))
    .on_action(cx.listener(|rv, _: &RunSetup, window, cx| {
        let wt = target(rv, cx);
        if config(rv, cx).setup_command().is_none() {
            edit(window, cx);
        } else {
            setup(rv, wt, window, cx);
        }
    }))
    .on_action(cx.listener(|_, _: &EditRunCommands, window, cx| edit(window, cx)))
}

/// Runs the first command in [`target`], or opens Settings ▸ Run when the
/// repository has none.
pub fn run_first(rv: &mut RepoView, window: &mut Window, cx: &mut Context<RepoView>) {
    let wt = target(rv, cx);
    match config(rv, cx).usable().next().cloned() {
        Some(first) => run(rv, wt, &first, window, cx),
        None => edit(window, cx),
    }
}

/// The toolbar's Run button (first command) and its menu.
pub fn toolbar_button(
    view: &RepoView,
    show_label: bool,
    cx: &mut Context<RepoView>,
) -> impl gpui_kit::IntoElement {
    use gpui_kit::component::button::{Button, ButtonVariants as _};
    use gpui_kit::component::menu::DropdownMenu as _;
    use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, h_flex};
    use gpui_kit::prelude::FluentBuilder as _;
    use gpui_kit::{ParentElement as _, Styled as _, px};

    let wt = target(view, cx);
    let config = config(view, cx);
    let first = config.usable().next().cloned();
    let running = config
        .usable()
        .any(|c| state(view, &wt, c.name.trim(), cx) == Some(true));
    let where_ = label(view, &wt);
    let tooltip = match &first {
        Some(c) if running => format!("Restart {} in {where_}", c.name.trim()),
        Some(c) => format!("Run {} in {where_}", c.name.trim()),
        None => "Set up run commands".to_string(),
    };
    let muted = cx.theme().muted_foreground;
    let accent = crate::theme::accent(cx);
    let weak = cx.entity().downgrade();
    h_flex()
        .items_center()
        .child(
            Button::new("tb-run")
                .ghost()
                .small()
                .icon(Icon::new(crate::icons::IconName::Play))
                .when(show_label, |b| {
                    b.label(
                        first
                            .as_ref()
                            .map_or("Run".to_string(), |c| c.name.trim().to_string()),
                    )
                })
                // Running: a filled dot (its presence says it, not only
                // its colour).
                .when(running, |b| {
                    b.child(gpui_kit::div().size(px(6.)).rounded_full().bg(accent))
                })
                .tooltip(tooltip)
                .on_click(cx.listener(|rv, _, window, cx| run_first(rv, window, cx))),
        )
        .child(
            Button::new("tb-run-menu")
                .ghost()
                .xsmall()
                .icon(
                    Icon::new(crate::icons::IconName::ChevronDown)
                        .size(px(12.))
                        .text_color(muted),
                )
                .tooltip(format!("Run commands in {where_}"))
                .dropdown_menu(move |m, _, cx| menu(m, weak.clone(), wt.clone(), cx)),
        )
}

/// A long command shortened for a menu.
fn short(s: &str) -> String {
    const MAX: usize = 28;
    if s.chars().count() <= MAX {
        s.to_string()
    } else {
        format!("{}…", s.chars().take(MAX - 1).collect::<String>())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_tell_worktrees_and_commands_apart() {
        assert_ne!(key(Path::new("/w/a"), "dev"), key(Path::new("/w/b"), "dev"));
        assert_ne!(
            key(Path::new("/w/a"), "dev"),
            key(Path::new("/w/a"), "test")
        );
    }

    #[test]
    fn long_commands_are_shortened() {
        assert_eq!(short("npm install"), "npm install");
        let s = short("pnpm install --frozen-lockfile --prefer-offline");
        assert_eq!(s.chars().count(), 28);
        assert!(s.ends_with('…'));
    }
}
