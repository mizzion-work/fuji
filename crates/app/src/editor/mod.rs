//! CONTRACT: `FilesPane` is created once per repository tab by `RepoView::new`
//! (`FilesPane::new(repo_view, window, cx)`) and rendered by `RepoView` as
//! the centre pane in Files mode. Extra key bindings go in [`key_bindings`]
//! and palette entries in [`commands`]; `actions.rs` calls both.
//!
//! File browser, editor and Markdown preview:
//! * left: the working tree (`git ls-files -co --exclude-standard`), folders
//!   collapsible, a filter box, a git status letter per file (colour + letter),
//!   ↑/↓/←/→/Enter navigation; reloaded on `RepoEvent::ModelChanged`;
//! * right: editor tabs (gpui-component's code `Editor`, syntect highlighting),
//!   ⌘S save (atomic, keeps the mode), ⌘W close tab (asks when dirty), a
//!   "Changed on disk" bar, image previews, notices for binary/huge files;
//! * Markdown files: Edit | Preview | Split, live preview, relative links open
//!   repository files, relative images render;
//! * Quick Open (⌘P): fuzzy file finder ([`fuzzy`]).
//!
//! Unsaved changes: [`FilesPane::dirty_files`] / [`FilesPane::dirty_count`]
//! (with [`FilesEvent::DirtyChanged`] when the count changes) and
//! [`FilesPane::save_all`] (a task yielding the failed saves). [`unsaved`]
//! holds the "Save changes to N files?" dialog and the tested decision logic
//! that `Workspace` uses when a repository tab, a window or the app closes.
//!
//! Public API for other panes: [`open_file`]. `RepoView` forwards this
//! module's actions with [`register_repo_actions`] (palette commands are
//! dispatched to the repository tab's focus, which sits above this pane).
//!
//! Pure, unit-tested logic lives in [`files`] (listing, tree, status marks),
//! [`fuzzy`], [`document`] (load/save/disk changes) and [`markdown`].

pub mod document;
pub mod files;
pub mod fuzzy;
pub mod markdown;
mod pane;
mod quick_open;
pub mod unsaved;

use std::path::PathBuf;

use gpui_kit::{App, Context, Div, Entity, InteractiveElement as _, KeyBinding, Window};

use crate::actions::{CommandEntry, Confirm, SelectNext, SelectPrevious};
use crate::repo_view::{CenterMode, RepoView};

pub use pane::{FilesEvent, FilesPane};

gpui_kit::actions!(
    editor,
    [
        QuickOpen,
        SaveFile,
        SaveAllFiles,
        CloseEditorTab,
        ToggleMarkdownPreview,
        RevealInFinder,
        ExpandTreeItem,
        CollapseTreeItem,
    ]
);

/// Key context of the file tree list.
pub(crate) const TREE_CONTEXT: &str = "FileTree";
/// Key context of the whole Files pane.
pub(crate) const PANE_CONTEXT: &str = "FilesPane";
/// Key context of the editor area (deeper than `Workspace`, so ⌘W closes
/// the editor tab instead of the repository tab).
pub(crate) const EDITOR_CONTEXT: &str = "FileEditor";

/// Key bindings owned by this module.
pub fn key_bindings() -> Vec<KeyBinding> {
    vec![
        KeyBinding::new(crate::ui::sk("secondary-p"), QuickOpen, Some("RepoView")),
        KeyBinding::new(crate::ui::sk("secondary-s"), SaveFile, Some(PANE_CONTEXT)),
        KeyBinding::new(
            crate::ui::sk("secondary-alt-s"),
            SaveAllFiles,
            Some(PANE_CONTEXT),
        ),
        KeyBinding::new(
            crate::ui::sk("secondary-w"),
            CloseEditorTab,
            Some(EDITOR_CONTEXT),
        ),
        KeyBinding::new(
            crate::ui::sk("secondary-shift-v"),
            ToggleMarkdownPreview,
            Some(PANE_CONTEXT),
        ),
        KeyBinding::new("up", SelectPrevious, Some(TREE_CONTEXT)),
        KeyBinding::new("down", SelectNext, Some(TREE_CONTEXT)),
        KeyBinding::new("enter", Confirm, Some(TREE_CONTEXT)),
        KeyBinding::new("right", ExpandTreeItem, Some(TREE_CONTEXT)),
        KeyBinding::new("left", CollapseTreeItem, Some(TREE_CONTEXT)),
    ]
}

/// Palette entries owned by this module.
pub fn commands() -> Vec<CommandEntry> {
    fn e(name: &'static str, action: fn() -> Box<dyn gpui_kit::Action>) -> CommandEntry {
        CommandEntry {
            category: "File",
            name,
            action,
        }
    }
    vec![
        e("Quick Open…", || Box::new(QuickOpen)),
        e("Save", || Box::new(SaveFile)),
        e("Save All", || Box::new(SaveAllFiles)),
        e("Close Editor Tab", || Box::new(CloseEditorTab)),
        e("Toggle Markdown Preview", || {
            Box::new(ToggleMarkdownPreview)
        }),
        e("Reveal in Finder", || Box::new(RevealInFinder)),
    ]
}

/// Opens `path` (repo-relative) in the Files pane of `repo_view`: switches
/// the centre pane to Files, opens or activates the file's tab and, when
/// `line` (1-based) is given, moves the cursor there.
pub fn open_file(
    repo_view: &Entity<RepoView>,
    path: PathBuf,
    line: Option<u32>,
    window: &mut Window,
    cx: &mut App,
) {
    let rel = path.to_string_lossy().replace('\\', "/");
    let rel = rel
        .trim_start_matches("./")
        .trim_start_matches('/')
        .to_string();
    let pane = repo_view.read(cx).files_pane().clone();
    repo_view.update(cx, |rv, cx| rv.set_center_mode(CenterMode::Files, cx));
    pane.update(cx, |p, cx| p.open(rel, line, window, cx));
}

/// Opens the file at absolute `path` in the Files pane of `repo_view`, at
/// `line` (1-based): repo-relative when it is inside the tab's worktree,
/// else by its full path (a file of another worktree, from the live diff).
pub fn open_path(
    repo_view: &Entity<RepoView>,
    path: PathBuf,
    line: Option<u32>,
    window: &mut Window,
    cx: &mut App,
) {
    let workdir = repo_view.read(cx).repo().workdir.clone();
    let rel = match path.strip_prefix(&workdir) {
        Ok(rel) => rel.to_string_lossy().replace('\\', "/"),
        Err(_) => path.to_string_lossy().into_owned(),
    };
    let pane = repo_view.read(cx).files_pane().clone();
    repo_view.update(cx, |rv, cx| {
        // The agent split covers the centre pane; leave it (⌘⇧D brings
        // it back, with the saved change in its diff).
        if rv.agent_split() {
            rv.set_agent_split(false, window, cx);
        }
        rv.set_center_mode(CenterMode::Files, cx)
    });
    pane.update(cx, |p, cx| p.open(rel, line, window, cx));
}

/// Adds this module's action handlers to `RepoView`'s root element, so the
/// palette and the menu reach them whatever is focused in the tab.
pub fn register_repo_actions(el: Div, cx: &mut Context<RepoView>) -> Div {
    /// Runs `f` on the Files pane once this `RepoView` update is over: the
    /// pane reads the repository tab (its worktree) while it works.
    fn on_pane(
        rv: &RepoView,
        window: &mut Window,
        cx: &mut Context<RepoView>,
        f: impl FnOnce(&mut FilesPane, &mut Window, &mut Context<FilesPane>) + 'static,
    ) {
        let pane = rv.files_pane().clone();
        window.defer(cx, move |window, cx| pane.update(cx, |p, cx| f(p, window, cx)));
    }
    el.on_action(cx.listener(|rv, _: &QuickOpen, window, cx| {
        on_pane(rv, window, cx, |p, window, cx| p.quick_open(window, cx));
    }))
    .on_action(cx.listener(|rv, _: &SaveFile, window, cx| {
        on_pane(rv, window, cx, |p, window, cx| p.save_active(window, cx));
    }))
    .on_action(cx.listener(|rv, _: &SaveAllFiles, window, cx| {
        on_pane(rv, window, cx, |p, window, cx| p.save_all_and_report(window, cx));
    }))
    .on_action(cx.listener(|rv, _: &CloseEditorTab, window, cx| {
        if rv.center_mode() == CenterMode::Files {
            on_pane(rv, window, cx, |p, window, cx| p.close_active(window, cx));
        }
    }))
    .on_action(cx.listener(|rv, _: &ToggleMarkdownPreview, window, cx| {
        rv.set_center_mode(CenterMode::Files, cx);
        on_pane(rv, window, cx, |p, _, cx| p.toggle_markdown(cx));
    }))
    .on_action(cx.listener(|rv, _: &RevealInFinder, window, cx| {
        on_pane(rv, window, cx, |p, window, cx| p.reveal_active(window, cx));
    }))
}
