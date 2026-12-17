//! The windows of `fuji difftool` and `fuji mergetool`: a separate Fuji
//! process with one window, that git waits for.
//!
//! These don't join the running Fuji (no single-instance hand-off, no
//! socket, no detaching from the terminal): git needs this process to stay
//! until the window closes, and reads its exit code. The diff window shows
//! [`DiffView`] with [`DiffSource::Paths`]; the merge window shows a
//! standalone [`ConflictView`]. The process exits with 0 after a diff, and
//! after a merge with 0 when the result was written as resolved and 1 when
//! the window was closed (or Fuji quit) without resolving.

use std::path::Path;
use std::rc::Rc;
use std::sync::atomic::{AtomicI32, Ordering};

use gpui_kit::component::{input, v_flex};
use gpui_kit::{
    AnyView, App, AppContext as _, Context, IntoElement, Menu, MenuItem, ParentElement as _,
    Render, Styled as _, TaskExt as _, TitlebarOptions, Window, WindowBounds, WindowOptions, px,
    size,
};

use crate::conflict_view::{ConflictView, MergeFiles};
use crate::diff_view::{DiffSource, DiffView};
use crate::state::AppState;
use crate::tool_cli::{DiffArgs, MergeArgs};
use crate::{actions, app_icon, icons, theme, workspace};

/// The code the process exits with when the window closes or Fuji quits.
static EXIT_CODE: AtomicI32 = AtomicI32::new(1);

fn exit_now() {
    std::process::exit(EXIT_CODE.load(Ordering::SeqCst))
}

/// Runs the GUI with one window built by `build`; never returns.
fn run(
    title: String,
    exit_code: i32,
    build: impl FnOnce(&mut Window, &mut App) -> AnyView + 'static,
) {
    EXIT_CODE.store(exit_code, Ordering::SeqCst);
    let state = AppState::default_path()
        .as_deref()
        .map(AppState::load_from)
        .unwrap_or_default();
    gpui_kit::application()
        .with_assets(icons::AppAssets)
        .run(move |cx: &mut App| {
            gpui_kit::init(cx);
            app_icon::install();
            theme::install(cx);
            crate::motion::install(cx);
            crate::state::init_ui_prefs(state.ui.clone(), cx);
            actions::bind_keys(cx);
            cx.on_action(|_: &actions::Quit, _| exit_now());
            cx.set_menus(vec![
                Menu::new("Fuji").items([MenuItem::action("Quit Fuji", actions::Quit)]),
                Menu::new("Edit").items([
                    MenuItem::action("Undo", actions::Undo),
                    MenuItem::action("Redo", actions::Redo),
                    MenuItem::separator(),
                    MenuItem::action("Cut", input::Cut),
                    MenuItem::action("Copy", input::Copy),
                    MenuItem::action("Paste", input::Paste),
                    MenuItem::action("Select All", input::SelectAll),
                ]),
            ]);
            // macOS ends the process itself on quit (Dock ▸ Quit, log out)
            // with exit code 0: leave first with ours.
            cx.on_app_quit(|_| {
                exit_now();
                async {}
            })
            .detach();
            cx.on_window_closed(|_, _| exit_now()).detach();

            let bounds = WindowBounds::centered(None, size(px(1240.), px(820.)), cx);
            let options = WindowOptions {
                window_bounds: Some(bounds),
                window_min_size: Some(size(
                    px(crate::responsive::WINDOW_MIN_W),
                    px(crate::responsive::WINDOW_MIN_H),
                )),
                titlebar: Some(TitlebarOptions {
                    title: Some(title.clone().into()),
                    appears_transparent: false,
                    traffic_light_position: None,
                }),
                app_id: Some(crate::chrome::APP_ID.into()),
                ..Default::default()
            };
            let theme_pref = state.theme;
            gpui_kit::open_window(options, cx, move |window, cx| {
                workspace::apply_theme(theme_pref, window, cx);
                let view = build(window, cx);
                cx.new(|_| ToolRoot { view })
            })
            .detach_and_log_err(cx);
            cx.activate(true);
        });
    exit_now();
}

/// Holds the tool's view (the window root).
struct ToolRoot {
    view: AnyView,
}

impl Render for ToolRoot {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        v_flex().size_full().p_2().child(self.view.clone())
    }
}

fn title_name(p: &Path) -> String {
    p.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| p.display().to_string())
}

/// `fuji difftool`: shows the diff, exits 0 when the window closes.
pub fn run_diff(args: DiffArgs) {
    let sides = git_core::no_index::Sides {
        left: args.left,
        right: args.right,
        label: args.label,
    };
    let title = if sides.is_dir_diff() {
        format!(
            "{} → {} — Fuji",
            title_name(&sides.left),
            title_name(&sides.right)
        )
    } else {
        format!("{} — Fuji", sides.display_name())
    };
    run(title, 0, move |window, cx| {
        let view = cx.new(|cx| DiffView::standalone(window, cx));
        view.update(cx, |v, cx| v.set_source(Some(DiffSource::Paths(sides)), cx));
        view.into()
    });
}

/// `fuji mergetool`: exits 0 once the result is written as resolved, 1 when
/// the window closes first.
pub fn run_merge(args: MergeArgs, display: String) {
    let title = format!("{display} — Resolve Conflicts — Fuji");
    let files = MergeFiles {
        display,
        base: args.base.filter(|b| !git_core::no_index::is_null(b)),
        local: args.local,
        remote: args.remote,
        merged: args.merged,
        local_label: args.labels.local,
        remote_label: args.labels.remote,
    };
    run(title, 1, move |window, cx| {
        let finish: crate::conflict_view::Finish = Rc::new(|code, _, _| {
            EXIT_CODE.store(code, Ordering::SeqCst);
            exit_now();
        });
        let view = cx.new(|cx| ConflictView::standalone(files, finish, cx));
        view.update(cx, |v, cx| v.start(window, cx));
        view.into()
    });
}
