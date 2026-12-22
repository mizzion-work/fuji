//! fuji: a Git client. Entry point: askpass client mode, command line,
//! single instance, app start, key bindings, menus and the main window.
//!
//! Usage: `fuji [--new-window] [PATH…]` (see [`cli::USAGE`]). When Fuji is
//! already running, the paths go to it over `<config>/fuji/instance.sock`
//! and this process exits. `fuji difftool|mergetool|setup|uninstall` are
//! the git tool modes (see [`tool_cli`]): their own process and window,
//! which git waits for. See `docs/app-architecture.md`.

// Windows: a GUI program, so starting Fuji opens no console window. The
// command line modes attach to the console they were started from.
#![cfg_attr(windows, windows_subsystem = "windows")]

mod a11y;
mod actions;
mod agent_alerts;
mod agent_usage;
mod agent_chat;
mod app_icon;
mod askpass;
mod background_fetch;
mod blame_view;
mod board;
mod branch_ops;
mod changes_pane;
mod chrome;
mod ci;
mod cli;
mod clone;
mod commit_ai;
mod commit_details;
mod conflict_view;
mod containers;
mod crash;
mod dialogs;
mod diff_focus;
mod diff_view;
mod editor;
mod file_history;
mod fonts;
mod graph_pane;
mod icons;
mod instance;
mod integrations;
mod keep_awake;
mod lfs;
mod live_diff;
mod menubar;
mod mobile;
mod model;
mod motion;
mod notify;
mod outside_activity;
mod palette;
mod pane_style;
mod picker_list;
mod pickers;
mod pixel;
mod pr;
mod preview;
mod rebase_view;
mod repo_view;
mod responsive;
mod run;
mod resume;
mod running;
mod sample_repo;
mod settings;
mod sidebar;
mod signatures;
mod state;
mod sysstats;
mod status_bar;
mod tab_groups;
mod terminal;
mod theme;
mod theme_files;
mod theme_switch;
mod tool_cli;
mod tool_window;
mod toolbar;
mod tour;
mod ui;
mod updates;
mod watcher;
mod widgets;
mod workspace;
mod zoom;

#[cfg(test)]
mod testutil;

use std::path::PathBuf;

use futures::StreamExt as _;
use gpui_kit::{
    App, AppContext as _, Bounds, Global, TaskExt as _, WindowBounds, WindowOptions, point, px,
    size,
};

use crate::cli::Command;
use crate::instance::{InstanceServer, Request, Sent};
use crate::state::AppState;
use crate::workspace::Workspace;

/// Runs a git tool subcommand; returns the exit code (the GUI modes exit
/// the process themselves when their window closes).
fn run_tool(parsed: Result<tool_cli::ToolCommand, String>) -> i32 {
    use tool_cli::ToolCommand;
    let cmd = match parsed {
        Ok(cmd) => cmd,
        Err(e) => {
            eprintln!("fuji: {e}");
            return 2;
        }
    };
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    match cmd {
        ToolCommand::Help(text) => {
            println!("{text}");
            0
        }
        ToolCommand::Setup(ref args) | ToolCommand::Uninstall(ref args) => {
            let install = matches!(cmd, ToolCommand::Setup(_));
            let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("fuji"));
            tool_cli::run_setup(args, install, &exe, &cwd)
        }
        ToolCommand::Diff(args) => {
            let args = args.absolute(&cwd);
            if let Err(e) = tool_cli::check_diff(&args) {
                eprintln!("fuji difftool: {e}");
                return 2;
            }
            if tool_cli::headless() {
                return tool_cli::diff_in_terminal(&args);
            }
            tool_window::run_diff(args);
            0
        }
        ToolCommand::Merge(args) => {
            let display = args.merged.display().to_string();
            let args = args.absolute(&cwd);
            if let Err(e) = tool_cli::check_merge(&args) {
                eprintln!("fuji mergetool: {e}");
                return 2;
            }
            if tool_cli::headless() {
                eprintln!(
                    "fuji mergetool: no display here, so the merge window can't open. \
                     Resolve {display} in an editor, or set FUJI_FORCE_GUI=1."
                );
                return 1;
            }
            tool_window::run_merge(args, display);
            1
        }
    }
}

/// `fuji mcp`: the worktree board's MCP server for coding agents, on
/// stdin/stdout (no GUI, no network). See docs/worktree-board.md.
fn run_mcp(rest: &[std::ffi::OsString]) -> i32 {
    match rest.first().and_then(|a| a.to_str()) {
        None => {}
        Some("-h" | "--help") => {
            println!("{}", cli::MCP_USAGE);
            return 0;
        }
        Some(other) => {
            eprintln!(
                "fuji mcp: unexpected argument '{other}'\n\n{}",
                cli::MCP_USAGE
            );
            return 2;
        }
    }
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let server = git_core::board_mcp::Server::from_env(cwd, env!("CARGO_PKG_VERSION"));
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    match server.serve(stdin.lock(), stdout.lock()) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("fuji mcp: {e}");
            1
        }
    }
}

/// Windows: `fuji --help`, `fuji setup` and friends print to the console
/// they were typed in (a GUI-subsystem program has none of its own).
/// Output that git or a pipe captures needs nothing: those handles are
/// inherited as they are.
#[cfg(windows)]
fn attach_parent_console() {
    use windows_sys::Win32::System::Console::{
        ATTACH_PARENT_PROCESS, AttachConsole, GetStdHandle, STD_OUTPUT_HANDLE,
    };
    // SAFETY: plain Win32 calls. Only when there is no stdout yet, so a
    // pipe or file that git or the shell handed us stays in place.
    unsafe {
        let out = GetStdHandle(STD_OUTPUT_HANDLE);
        if out.is_null() || out == windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE {
            AttachConsole(ATTACH_PARENT_PROCESS);
        }
    }
}

#[cfg(not(windows))]
fn attach_parent_console() {}

fn main() {
    // When git runs us as GIT_ASKPASS / SSH_ASKPASS, forward the prompt to
    // the running app and exit.
    if let Some(code) = git_core::askpass::client_main() {
        std::process::exit(code);
    }
    attach_parent_console();

    let argv: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
    if argv.first().and_then(|a| a.to_str()) == Some("mcp") {
        std::process::exit(run_mcp(&argv[1..]));
    }
    if let Some(parsed) = tool_cli::parse(&argv) {
        std::process::exit(run_tool(parsed));
    }

    let args = match cli::parse(std::env::args_os().skip(1)) {
        Ok(Command::Run(args)) => args,
        Ok(Command::Help) => {
            println!("{}", cli::USAGE);
            std::process::exit(0);
        }
        Ok(Command::Version) => {
            println!("fuji {}", env!("CARGO_PKG_VERSION"));
            std::process::exit(0);
        }
        Err(e) => {
            eprintln!("fuji: {e}\n\n{}", cli::USAGE);
            std::process::exit(2);
        }
    };
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/"));
    let (cli_paths, errors) = cli::resolve_all(&args, &cwd);
    for e in &errors {
        eprintln!("fuji: {e}");
    }
    if !args.paths.is_empty() && cli_paths.is_empty() {
        std::process::exit(1);
    }

    // Single instance: hand the paths to the running Fuji.
    let socket = instance::default_socket_path();
    if let Some(sock) = &socket {
        let req = Request {
            paths: cli_paths.clone(),
            new_window: args.new_window,
        };
        match instance::send(sock, &req) {
            Ok(Sent::Delivered) => std::process::exit(0),
            Ok(Sent::NoInstance) => {}
            Err(e) => eprintln!("fuji: the running instance didn't answer ({e}); starting"),
        }
    }

    // Started from the `fuji` launcher in a terminal: run the app detached
    // so the shell gets its prompt back.
    if std::env::var_os(cli::DETACH_ENV).is_some() {
        let spawned = std::env::current_exe().and_then(|exe| {
            std::process::Command::new(exe)
                .args(std::env::args_os().skip(1))
                .env_remove(cli::DETACH_ENV)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
        });
        match spawned {
            Ok(_) => std::process::exit(0),
            Err(e) => eprintln!("fuji: couldn't start in the background ({e})"),
        }
    }

    // From here on this process is the app: crash reports, error log and
    // the clean-exit marker.
    crash::install();
    let last_run = crash::start_session();

    let state_path = AppState::default_path();
    let state = state_path
        .as_deref()
        .map(AppState::load_from)
        .unwrap_or_default();

    // Listen for later `fuji` invocations.
    let (req_tx, mut req_rx) = futures::channel::mpsc::unbounded::<Request>();
    let server = socket.as_deref().and_then(|sock| {
        InstanceServer::bind(sock, move |req| {
            let _ = req_tx.unbounded_send(req);
        })
        .map_err(|e| eprintln!("fuji: single-instance socket unavailable: {e}"))
        .ok()
    });

    // Widget links (`fuji://…`) arrive before or after the app starts.
    let (url_tx, mut url_rx) = futures::channel::mpsc::unbounded::<String>();
    let application = gpui_kit::application().with_assets(icons::AppAssets);
    application.on_open_urls(move |urls| {
        for url in urls {
            let _ = url_tx.unbounded_send(url);
        }
    });
    application.run(move |cx: &mut App| {
            gpui_kit::init(cx);
            notify::set_app_identity(cx);
            app_icon::install();
            theme::install(cx);
            motion::install(cx);
            theme_files::init(cx);
            crash::set_pending(last_run, cx);
            cx.on_app_quit(|_| {
                crash::end_session();
                async {}
            })
            .detach();
            terminal::init_terminal_config(cx);
            actions::bind_keys(cx);
            // Quit asks about unsaved editor files first (every window).
            // macOS's own terminate (Dock ▸ Quit, log out) can't be
            // intercepted with GPUI 0.3: it only reports `on_app_quit`.
            cx.on_action(|_: &actions::Quit, cx| workspace::request_quit(cx));
            // Linux and Windows: drawn in the window by the workspace. The
            // workspace sets them again with File ▸ Open Recent filled in.
            actions::set_menus(&[], cx);
            // Closing the last window quits (state is saved on quit); the
            // menu bar popover doesn't count as one.
            cx.on_window_closed(|cx, _| {
                if cx.windows().iter().all(|w| menubar::is_popover(*w, cx)) {
                    cx.quit();
                }
            })
            .detach();

            if let Some(server) = server {
                cx.set_global(InstanceGlobal(Some(server)));
                cx.on_app_quit(|cx| {
                    // Drop the server: removes the socket file.
                    if cx.has_global::<InstanceGlobal>() {
                        cx.global_mut::<InstanceGlobal>().0.take();
                    }
                    async {}
                })
                .detach();
            }
            cx.spawn(async move |cx| {
                while let Some(req) = req_rx.next().await {
                    cx.update(|cx| handle_instance_request(req, cx));
                }
            })
            .detach();

            open_workspace_window(state, state_path, cli_paths, true, cx);
            menubar::init(cx);
            updates::init(cx);
            mobile::init(cx);
            sysstats::init(cx);
            agent_usage::init(cx);
            widgets::init(cx);
            cx.spawn(async move |cx| {
                while let Some(url) = url_rx.next().await {
                    cx.update(|cx| widgets::open_url(&url, cx));
                }
            })
            .detach();
            cx.activate(true);
        });
}

/// Keeps the single-instance listener alive while the app runs.
struct InstanceGlobal(Option<InstanceServer>);

impl Global for InstanceGlobal {}

/// Opens a window with a [`Workspace`]. The primary window restores and
/// saves `state`; other windows (`fuji --new-window`) start with only
/// `paths` and don't persist their tabs.
pub fn open_workspace_window(
    state: AppState,
    state_path: Option<PathBuf>,
    paths: Vec<PathBuf>,
    primary: bool,
    cx: &mut App,
) {
    let offset = if primary { 0.0 } else { 32.0 };
    let bounds = match state.window {
        Some(g) if g.width >= 400.0 && g.height >= 300.0 => WindowBounds::Windowed(Bounds::new(
            point(px(g.x + offset), px(g.y + offset)),
            size(px(g.width), px(g.height)),
        )),
        _ => WindowBounds::centered(None, size(px(1280.), px(820.)), cx),
    };
    let options = WindowOptions {
        window_bounds: Some(bounds),
        window_min_size: Some(size(
            px(responsive::WINDOW_MIN_W),
            px(responsive::WINDOW_MIN_H),
        )),
        titlebar: Some(chrome::titlebar_options()),
        app_id: Some(crate::chrome::APP_ID.into()),
        ..Default::default()
    };
    gpui_kit::open_window(options, cx, move |window, cx| {
        let workspace = cx.new(|cx| Workspace::new(state, state_path, paths, primary, window, cx));
        // Tell about a crash or force quit last time (once per launch).
        window.defer(cx, |window, cx| {
            crash::show_pending_notice(window, cx);
            theme_files::announce_bad_files_in(window, cx);
        });
        workspace
    })
    .detach_and_log_err(cx);
}

/// A later `fuji [path…]`: open/activate the tabs in the primary window
/// (or a new window) and bring it to the front.
fn handle_instance_request(req: Request, cx: &mut App) {
    if !req.new_window && workspace::open_in_primary(req.paths.clone(), cx) {
        cx.activate(true);
        return;
    }
    let primary = !workspace::has_primary(cx);
    let state_path = AppState::default_path();
    let mut state = state_path
        .as_deref()
        .map(AppState::load_from)
        .unwrap_or_default();
    if !primary {
        state.open_repos.clear();
        state.tab_groups.clear();
        state.active_tab = 0;
    }
    let path = if primary { state_path } else { None };
    open_workspace_window(state, path, req.paths, primary, cx);
    cx.activate(true);
}
