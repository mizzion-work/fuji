//! fuji: a Git client. Entry point: askpass client mode, app start, key
//! bindings, menus and the main window.
//!
//! Usage: `fuji [REPO_PATH]`. See `docs/app-architecture.md`.

mod actions;
mod askpass;
mod blame_view;
mod branch_ops;
mod changes_pane;
mod commit_details;
mod conflict_view;
mod dialogs;
mod diff_view;
mod editor;
mod file_history;
mod graph_pane;
mod model;
mod palette;
mod pr;
mod rebase_view;
mod repo_view;
mod sidebar;
mod state;
mod status_bar;
mod terminal;
mod theme;
mod watcher;
mod workspace;

#[cfg(test)]
mod testutil;

use std::path::PathBuf;

use gpui_kit::{
    App, AppContext as _, Bounds, TaskExt as _, TitlebarOptions, WindowBounds, WindowOptions,
    point, px, size,
};

use crate::state::AppState;
use crate::workspace::Workspace;

fn main() {
    // When git runs us as GIT_ASKPASS / SSH_ASKPASS, forward the prompt to
    // the running app and exit.
    if let Some(code) = git_core::askpass::client_main() {
        std::process::exit(code);
    }

    let cli_paths: Vec<PathBuf> = std::env::args_os()
        .skip(1)
        .filter(|a| !a.to_string_lossy().starts_with('-'))
        .map(|a| {
            let p = PathBuf::from(a);
            std::fs::canonicalize(&p).unwrap_or(p)
        })
        .collect();

    let state_path = AppState::default_path();
    let state = state_path
        .as_deref()
        .map(AppState::load_from)
        .unwrap_or_default();

    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(move |cx: &mut App| {
            gpui_kit::init(cx);
            actions::bind_keys(cx);
            cx.on_action(|_: &actions::Quit, cx| cx.quit());
            cx.set_menus(actions::menus());
            // One window: closing it quits (state is saved on quit).
            cx.on_window_closed(|cx, _| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();

            let bounds = match state.window {
                Some(g) if g.width >= 400.0 && g.height >= 300.0 => WindowBounds::Windowed(
                    Bounds::new(point(px(g.x), px(g.y)), size(px(g.width), px(g.height))),
                ),
                _ => WindowBounds::centered(None, size(px(1280.), px(820.)), cx),
            };
            let options = WindowOptions {
                window_bounds: Some(bounds),
                titlebar: Some(TitlebarOptions {
                    title: Some("Fuji".into()),
                    ..Default::default()
                }),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, move |window, cx| {
                cx.new(|cx| Workspace::new(state, state_path, cli_paths, window, cx))
            })
            .detach_and_log_err(cx);
            cx.activate(true);
        });
}
