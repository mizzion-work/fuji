//! Every app-level action, its key binding and its menu entry.
//!
//! Handlers live where the state lives: `Workspace` handles File/View/tab
//! actions, `RepoView` handles Repository/Edit actions. Key contexts:
//! `Workspace` (window root), `RepoView` (one repository tab), `Sidebar`.
//! Bindings scoped to `RepoView` lose to text inputs (deeper context), so ⌘Z
//! in a text field still undoes typing.

use gpui_kit::component::input;
use gpui_kit::{Action, App, KeyBinding, Menu, MenuItem};

gpui_kit::actions!(
    fuji,
    [
        // Fuji (application menu)
        OpenSettings,
        InstallCommand,
        CheckForUpdates,
        RestartToUpdate,
        // File
        NewTab,
        OpenRepository,
        ClearRecent,
        OpenRecent1,
        OpenRecent2,
        OpenRecent3,
        OpenRecent4,
        OpenRecent5,
        OpenRecent6,
        OpenRecent7,
        OpenRecent8,
        OpenRecent9,
        OpenRecent10,
        OpenFolder,
        CloneRepository,
        CloseTab,
        Quit,
        // View
        Refresh,
        CommandPalette,
        ToggleSidebar,
        ToggleDetails,
        ToggleAppearance,
        SwitchAppearance,
        ShowGraph,
        ShowFiles,
        ShowPullRequests,
        ShowWorktrees,
        ShowContainers,
        ShowCi,
        ToggleTerminal,
        FocusNextPane,
        FocusPreviousPane,
        ExpandDiff,
        PopOutDiff,
        ZoomIn,
        ZoomOut,
        ResetZoom,
        NextTab,
        PreviousTab,
        ActivateTab1,
        ActivateTab2,
        ActivateTab3,
        ActivateTab4,
        ActivateTab5,
        ActivateTab6,
        ActivateTab7,
        ActivateTab8,
        ActivateTab9,
        // Repository
        Fetch,
        Pull,
        Push,
        Stash,
        NewBranch,
        ContinueOperation,
        SkipOperation,
        AbortOperation,
        FileHistory,
        InteractiveRebase,
        ResolveConflicts,
        OpenInEditor,
        OpenInTerminal,
        // Edit
        Undo,
        Redo,
        // List navigation (sidebar and other lists)
        SelectPrevious,
        SelectNext,
        Confirm,
        // Sidebar: create in the selected row's section (branch, tag, …)
        NewInSection,
    ]
);

/// Binds every shortcut.
pub fn bind_keys(cx: &mut App) {
    cx.bind_keys(key_bindings());
    cx.bind_keys(crate::terminal::key_bindings());
    cx.bind_keys(crate::editor::key_bindings());
    cx.bind_keys(crate::pr::key_bindings());
    cx.bind_keys(crate::tour::key_bindings());
}

/// App-wide shortcuts.
fn key_bindings() -> Vec<KeyBinding> {
    vec![
        KeyBinding::new(crate::ui::sk("secondary-,"), OpenSettings, None),
        KeyBinding::new(crate::ui::sk("secondary-t"), NewTab, None),
        KeyBinding::new(crate::ui::sk("secondary-o"), OpenRepository, None),
        KeyBinding::new(crate::ui::sk("secondary-shift-o"), OpenFolder, None),
        KeyBinding::new(crate::ui::sk("secondary-="), ZoomIn, None),
        KeyBinding::new(crate::ui::sk("secondary-+"), ZoomIn, None),
        KeyBinding::new(crate::ui::sk("secondary--"), ZoomOut, None),
        KeyBinding::new(crate::ui::sk("secondary-w"), CloseTab, None),
        KeyBinding::new(crate::ui::sk("secondary-q"), Quit, None),
        KeyBinding::new(crate::ui::sk("secondary-r"), Refresh, None),
        KeyBinding::new(crate::ui::sk("secondary-k"), CommandPalette, None),
        KeyBinding::new(crate::ui::sk("secondary-shift-p"), CommandPalette, None),
        KeyBinding::new(crate::ui::sk("secondary-0"), ToggleSidebar, None),
        KeyBinding::new(crate::ui::sk("secondary-alt-0"), ToggleDetails, None),
        KeyBinding::new(crate::ui::sk("secondary-shift-]"), NextTab, None),
        KeyBinding::new(crate::ui::sk("secondary-shift-["), PreviousTab, None),
        KeyBinding::new(crate::ui::sk("secondary-1"), ActivateTab1, None),
        KeyBinding::new(crate::ui::sk("secondary-2"), ActivateTab2, None),
        KeyBinding::new(crate::ui::sk("secondary-3"), ActivateTab3, None),
        KeyBinding::new(crate::ui::sk("secondary-4"), ActivateTab4, None),
        KeyBinding::new(crate::ui::sk("secondary-5"), ActivateTab5, None),
        KeyBinding::new(crate::ui::sk("secondary-6"), ActivateTab6, None),
        KeyBinding::new(crate::ui::sk("secondary-7"), ActivateTab7, None),
        KeyBinding::new(crate::ui::sk("secondary-8"), ActivateTab8, None),
        KeyBinding::new(crate::ui::sk("secondary-9"), ActivateTab9, None),
        KeyBinding::new(crate::ui::sk("secondary-shift-f"), Fetch, Some("RepoView")),
        KeyBinding::new(crate::ui::sk("secondary-shift-l"), Pull, Some("RepoView")),
        KeyBinding::new(crate::ui::sk("secondary-shift-u"), Push, Some("RepoView")),
        KeyBinding::new(
            crate::ui::sk("secondary-shift-n"),
            NewBranch,
            Some("RepoView"),
        ),
        KeyBinding::new(crate::ui::sk("secondary-z"), Undo, Some("RepoView")),
        KeyBinding::new(crate::ui::sk("secondary-shift-z"), Redo, Some("RepoView")),
        KeyBinding::new("up", SelectPrevious, Some("Sidebar")),
        KeyBinding::new("down", SelectNext, Some("Sidebar")),
        KeyBinding::new("enter", Confirm, Some("Sidebar")),
        KeyBinding::new(crate::ui::sk("secondary-n"), NewInSection, Some("Sidebar")),
        KeyBinding::new("up", SelectPrevious, Some("GraphPane")),
        KeyBinding::new("down", SelectNext, Some("GraphPane")),
        KeyBinding::new(
            crate::ui::sk("secondary-alt-1"),
            ShowGraph,
            Some("RepoView"),
        ),
        KeyBinding::new(
            crate::ui::sk("secondary-alt-2"),
            ShowFiles,
            Some("RepoView"),
        ),
        KeyBinding::new(
            crate::ui::sk("secondary-alt-3"),
            ShowPullRequests,
            Some("RepoView"),
        ),
        KeyBinding::new(
            crate::ui::sk("secondary-alt-4"),
            ShowWorktrees,
            Some("RepoView"),
        ),
        KeyBinding::new(
            crate::ui::sk("secondary-alt-5"),
            ShowContainers,
            Some("RepoView"),
        ),
        KeyBinding::new(crate::ui::sk("secondary-alt-6"), ShowCi, Some("RepoView")),
        KeyBinding::new("ctrl-`", ToggleTerminal, Some("RepoView")),
        KeyBinding::new("f6", FocusNextPane, Some("RepoView")),
        KeyBinding::new("shift-f6", FocusPreviousPane, Some("RepoView")),
        KeyBinding::new(
            crate::ui::sk("secondary-shift-enter"),
            ExpandDiff,
            Some("RepoView"),
        ),
        KeyBinding::new(
            crate::ui::sk("secondary-alt-enter"),
            PopOutDiff,
            Some("RepoView"),
        ),
    ]
}

/// How many repositories File ▸ Open Recent lists.
pub const RECENT_MENU_LEN: usize = 10;

/// The repositories File ▸ Open Recent lists, in order (still on disk,
/// the tour's sample left out); `OpenRecentN` opens the Nth.
pub fn recent_menu_paths(recent: &[std::path::PathBuf]) -> Vec<std::path::PathBuf> {
    recent
        .iter()
        .filter(|p| p.is_dir() && !crate::sample_repo::is_sample(p))
        .take(RECENT_MENU_LEN)
        .cloned()
        .collect()
}

/// `OpenRecentN` for the Nth (from 0) recent repository.
fn open_recent_action(ix: usize) -> Box<dyn Action> {
    match ix {
        0 => Box::new(OpenRecent1),
        1 => Box::new(OpenRecent2),
        2 => Box::new(OpenRecent3),
        3 => Box::new(OpenRecent4),
        4 => Box::new(OpenRecent5),
        5 => Box::new(OpenRecent6),
        6 => Box::new(OpenRecent7),
        7 => Box::new(OpenRecent8),
        8 => Box::new(OpenRecent9),
        _ => Box::new(OpenRecent10),
    }
}

/// Menu labels for the recent repositories: the folder name, with where
/// it lives when two share a name (`api — ~/work`).
pub fn recent_labels(paths: &[std::path::PathBuf], home: Option<&std::path::Path>) -> Vec<String> {
    let name = |p: &std::path::Path| {
        p.file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| p.display().to_string())
    };
    paths
        .iter()
        .map(|p| {
            let n = name(p);
            let twin = paths.iter().filter(|q| name(q) == n).count() > 1;
            if twin {
                let parent = p.parent().unwrap_or(p);
                format!("{n} — {}", crate::pickers::tilde(parent, home))
            } else {
                n
            }
        })
        .collect()
}

/// File ▸ Open Recent.
fn open_recent_menu(recent: &[std::path::PathBuf]) -> MenuItem {
    let paths = recent_menu_paths(recent);
    let home = dirs::home_dir();
    let mut items: Vec<MenuItem> = recent_labels(&paths, home.as_deref())
        .into_iter()
        .enumerate()
        .map(|(i, label)| MenuItem::Action {
            name: label.into(),
            action: open_recent_action(i),
            os_action: None,
            checked: false,
            disabled: false,
        })
        .collect();
    if !items.is_empty() {
        items.push(MenuItem::separator());
    }
    items.push(MenuItem::action("Clear Recent", ClearRecent));
    MenuItem::submenu(Menu::new("Open Recent").items(items))
}

/// Sets the menu bar (and the in-window one on Linux and Windows) with
/// `recent` in File ▸ Open Recent.
pub fn set_menus(recent: &[std::path::PathBuf], cx: &mut App) {
    cx.set_menus(menus(recent));
    if !cfg!(target_os = "macos") {
        gpui_kit::component::GlobalState::global_mut(cx)
            .set_app_menus(menus(recent).into_iter().map(|m| m.owned()).collect());
    }
}

/// The native menu bar. The first menu is the macOS application menu.
pub fn menus(recent: &[std::path::PathBuf]) -> Vec<Menu> {
    if cfg!(target_os = "macos") {
        let mut menus = vec![
            Menu::new("Fuji").items([
                MenuItem::action("Check for Updates…", CheckForUpdates),
                MenuItem::separator(),
                MenuItem::action("Settings…", OpenSettings),
                MenuItem::action("Install Command Line Tools…", InstallCommand),
                MenuItem::separator(),
                MenuItem::action("Quit Fuji", Quit),
            ]),
            Menu::new("File").items([
                MenuItem::action("New Tab", NewTab),
                MenuItem::action("Open Repository…", OpenRepository),
                open_recent_menu(recent),
                MenuItem::action("Open Folder of Repositories…", OpenFolder),
                MenuItem::action("Clone Repository…", CloneRepository),
                MenuItem::action("Close Tab", CloseTab),
                MenuItem::separator(),
                MenuItem::action("Quit", Quit),
            ]),
        ];
        menus.extend(shared_menus());
        menus.push(Menu::new("Help").items([MenuItem::action(
            "Take the Tour",
            crate::tour::StartTour,
        )]));
        menus
    } else {
        // Linux and Windows: no app menu; Settings and Quit live in File,
        // updates in Help.
        let mut help = vec![
            MenuItem::action("Take the Tour", crate::tour::StartTour),
            MenuItem::separator(),
            MenuItem::action("Check for Updates…", CheckForUpdates),
        ];
        if !cfg!(windows) {
            help.push(MenuItem::action(
                "Install Command Line Tools…",
                InstallCommand,
            ));
        }
        let mut menus = vec![Menu::new("File").items([
            MenuItem::action("New Tab", NewTab),
            MenuItem::action("Open Repository…", OpenRepository),
            open_recent_menu(recent),
            MenuItem::action("Open Folder of Repositories…", OpenFolder),
            MenuItem::action("Clone Repository…", CloneRepository),
            MenuItem::action("Close Tab", CloseTab),
            MenuItem::separator(),
            MenuItem::action("Settings…", OpenSettings),
            MenuItem::separator(),
            MenuItem::action("Quit", Quit),
        ])];
        menus.extend(shared_menus());
        menus.push(Menu::new("Help").items(help));
        menus
    }
}

/// Edit, View and Repository: the same on every platform.
fn shared_menus() -> Vec<Menu> {
    vec![
        Menu::new("Edit").items([
            MenuItem::action("Undo", Undo),
            MenuItem::action("Redo", Redo),
            MenuItem::separator(),
            MenuItem::action("Cut", input::Cut),
            MenuItem::action("Copy", input::Copy),
            MenuItem::action("Paste", input::Paste),
            MenuItem::action("Select All", input::SelectAll),
        ]),
        Menu::new("View").items([
            MenuItem::action("Refresh", Refresh),
            MenuItem::action("Command Palette…", CommandPalette),
            MenuItem::action("Toggle Sidebar", ToggleSidebar),
            MenuItem::action("Toggle Details Panel", ToggleDetails),
            MenuItem::action("Toggle Appearance", ToggleAppearance),
            MenuItem::separator(),
            MenuItem::action("Commit Graph", ShowGraph),
            MenuItem::action("Files", ShowFiles),
            MenuItem::action("Pull Requests", ShowPullRequests),
            MenuItem::action("Worktrees", ShowWorktrees),
            MenuItem::action("Containers", ShowContainers),
            MenuItem::action("CI", ShowCi),
            MenuItem::action("Toggle Terminal", ToggleTerminal),
            MenuItem::separator(),
            MenuItem::action("Focus Next Pane", FocusNextPane),
            MenuItem::action("Focus Previous Pane", FocusPreviousPane),
            MenuItem::separator(),
            MenuItem::action("Expand Diff", ExpandDiff),
            MenuItem::action("Open Diff in New Window", PopOutDiff),
            MenuItem::separator(),
            MenuItem::action("Zoom In", ZoomIn),
            MenuItem::action("Zoom Out", ZoomOut),
            MenuItem::action("Actual Size", ResetZoom),
            MenuItem::separator(),
            MenuItem::action("Next Tab", NextTab),
            MenuItem::action("Previous Tab", PreviousTab),
        ]),
        Menu::new("Repository").items([
            MenuItem::action("Fetch", Fetch),
            MenuItem::action("Pull", Pull),
            MenuItem::action("Push", Push),
            MenuItem::separator(),
            MenuItem::action("Stash Changes", Stash),
            MenuItem::action("New Branch…", NewBranch),
            MenuItem::action("Interactive Rebase…", InteractiveRebase),
            MenuItem::separator(),
            MenuItem::action("Continue Operation", ContinueOperation),
            MenuItem::action("Skip Commit", SkipOperation),
            MenuItem::action("Abort Operation", AbortOperation),
            MenuItem::action("Resolve Conflicts…", ResolveConflicts),
            MenuItem::action("Git LFS…", crate::lfs::OpenGitLfs),
            MenuItem::separator(),
            MenuItem::action("Open in Editor", OpenInEditor),
            MenuItem::action("Open in Terminal", OpenInTerminal),
        ]),
    ]
}

/// One entry of the command palette.
pub struct CommandEntry {
    /// Menu-style group (`File`, `View`, `Repository`, `Edit`).
    pub category: &'static str,
    /// Human name shown in the palette.
    pub name: &'static str,
    /// Builds the action to dispatch (`window.dispatch_action(..)`).
    pub action: fn() -> Box<dyn Action>,
}

/// Every command the palette can run. Key bindings for display come from
/// `window.bindings_for_action(&*(entry.action)())`.
pub fn all_commands() -> Vec<CommandEntry> {
    fn e(
        category: &'static str,
        name: &'static str,
        action: fn() -> Box<dyn Action>,
    ) -> CommandEntry {
        CommandEntry {
            category,
            name,
            action,
        }
    }
    let mut list = vec![
        e("File", "New Tab", || Box::new(NewTab)),
        e("File", "Open Repository…", || Box::new(OpenRepository)),
        e("File", "Clone Repository…", || Box::new(CloneRepository)),
        e("Fuji", "Settings…", || Box::new(OpenSettings)),
        e("Fuji", "Check for Updates…", || Box::new(CheckForUpdates)),
        e("Help", "Take the Tour", || Box::new(crate::tour::StartTour)),
        e("Fuji", "Restart to Update", || Box::new(RestartToUpdate)),
        e("Fuji", "Install Command Line Tools…", || {
            Box::new(InstallCommand)
        }),
        e("File", "Close Tab", || Box::new(CloseTab)),
        e("File", "Quit", || Box::new(Quit)),
        e("View", "Refresh", || Box::new(Refresh)),
        e("View", "Toggle Sidebar", || Box::new(ToggleSidebar)),
        e("View", "Focus Next Pane", || Box::new(FocusNextPane)),
        e("View", "Focus Previous Pane", || Box::new(FocusPreviousPane)),
        e("View", "Toggle Details Panel", || Box::new(ToggleDetails)),
        e("View", "Toggle Appearance", || Box::new(ToggleAppearance)),
        e("View", "Next Tab", || Box::new(NextTab)),
        e("View", "Previous Tab", || Box::new(PreviousTab)),
        e("Repository", "Fetch", || Box::new(Fetch)),
        e("Repository", "Pull", || Box::new(Pull)),
        e("Repository", "Push", || Box::new(Push)),
        e("Repository", "Stash Changes", || Box::new(Stash)),
        e("Repository", "New Branch…", || Box::new(NewBranch)),
        e("Repository", "Continue Operation", || {
            Box::new(ContinueOperation)
        }),
        e("Repository", "Skip Commit", || Box::new(SkipOperation)),
        e("Repository", "Abort Operation", || Box::new(AbortOperation)),
        e("Repository", "File History…", || Box::new(FileHistory)),
        e("Repository", "Interactive Rebase…", || {
            Box::new(InteractiveRebase)
        }),
        e("Repository", "Resolve Conflicts…", || {
            Box::new(ResolveConflicts)
        }),
        e("Repository", "Open in Editor", || Box::new(OpenInEditor)),
        e("Repository", "Open in Terminal", || {
            Box::new(OpenInTerminal)
        }),
        e("Edit", "Undo", || Box::new(Undo)),
        e("Edit", "Redo", || Box::new(Redo)),
        e("View", "Show Commit Graph", || Box::new(ShowGraph)),
        e("View", "Show Files", || Box::new(ShowFiles)),
        e("View", "Show Pull Requests", || Box::new(ShowPullRequests)),
        e("View", "Show Worktrees", || Box::new(ShowWorktrees)),
        e("View", "Show Containers", || Box::new(ShowContainers)),
        e("View", "Show CI", || Box::new(ShowCi)),
        e("View", "Toggle Terminal", || Box::new(ToggleTerminal)),
        e("View", "Expand Diff", || Box::new(ExpandDiff)),
        e("View", "Open Diff in New Window", || Box::new(PopOutDiff)),
    ];
    list.extend(crate::terminal::commands());
    list.extend(crate::editor::commands());
    list.extend(crate::pr::commands());
    list.extend(crate::board::commands());
    list.extend(crate::lfs::commands());
    list.extend(crate::containers::commands());
    list.extend(crate::run::commands());
    list.extend(crate::preview::commands());
    list
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_names_are_unique() {
        let cmds = all_commands();
        let mut names: Vec<_> = cmds.iter().map(|c| c.name).collect();
        names.sort();
        names.dedup();
        assert_eq!(names.len(), cmds.len());
    }

    /// `KeyBinding::new` panics on a keystroke it can't parse, which would
    /// crash Fuji at start-up; building every binding here catches that.
    #[test]
    fn every_key_binding_parses() {
        let all: Vec<KeyBinding> = key_bindings()
            .into_iter()
            .chain(crate::terminal::key_bindings())
            .chain(crate::editor::key_bindings())
            .chain(crate::pr::key_bindings())
            .chain(crate::changes_pane::key_bindings())
            .chain(crate::tour::key_bindings())
            .collect();
        assert!(all.len() > 50);
        let save = if cfg!(target_os = "macos") {
            "cmd-s"
        } else {
            "ctrl-s"
        };
        assert_eq!(crate::ui::sk("secondary-s"), save);
        assert_eq!(crate::ui::sk("up"), "up");
    }
}
