//! Persisted window/workspace state (`<config dir>/fuji/state.json`).
//!
//! Plain data, no GPUI: the workspace converts to and from it. Unknown or
//! missing fields fall back to defaults so older files keep loading.
//!
//! Pane preferences ([`UiPrefs`]: graph toggles and columns, diff view
//! settings, sidebar sections, changes pane layout, last tab per repository)
//! live in `AppState::ui` on disk and in a GPUI global at runtime. Panes use
//! [`ui_prefs`] / [`update_ui_prefs`]; the workspace seeds the global with
//! [`init_ui_prefs`], observes [`UiPrefsStore`] to schedule a save, and copies
//! [`ui_prefs`] into its snapshot.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use gpui_kit::{App, Global};
use serde::{Deserialize, Deserializer, Serialize};

/// Recent repositories kept for the empty state.
pub const MAX_RECENT: usize = 12;

/// Light / dark choice.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemePref {
    /// Follow the OS appearance.
    #[default]
    System,
    Light,
    Dark,
}

impl ThemePref {
    /// The next value of the View ▸ Toggle Appearance cycle.
    pub fn next(self) -> Self {
        match self {
            Self::System => Self::Dark,
            Self::Dark => Self::Light,
            Self::Light => Self::System,
        }
    }
}

/// Window position and size in logical pixels.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct WindowGeometry {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

/// Everything restored on launch.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppState {
    /// Repositories open as tabs, in tab order (workdir paths).
    pub open_repos: Vec<PathBuf>,
    /// Index into `open_repos`.
    pub active_tab: usize,
    /// Most recently opened first.
    pub recent_repos: Vec<PathBuf>,
    pub window: Option<WindowGeometry>,
    pub sidebar_width: f32,
    pub sidebar_collapsed: bool,
    pub detail_width: f32,
    /// The right-hand details panel is hidden.
    pub details_collapsed: bool,
    pub theme: ThemePref,
    /// Pane preferences. A malformed value falls back to defaults on its own
    /// without losing the rest of the file.
    #[serde(deserialize_with = "lenient")]
    pub ui: UiPrefs,
    /// Tab groups, each with its member tabs (workdir paths).
    #[serde(deserialize_with = "lenient")]
    pub tab_groups: Vec<TabGroupState>,
    /// Settings dialog values.
    #[serde(deserialize_with = "lenient")]
    pub settings: Settings,
    /// The in-app tour has been shown (it starts on its own once).
    pub tour_seen: bool,
    /// Each closed repository's terminals and agents, to resume when it
    /// opens again (see `resume.rs`), keyed by workdir.
    #[serde(deserialize_with = "lenient")]
    pub sessions: std::collections::BTreeMap<PathBuf, crate::resume::RepoSession>,
}

/// A persisted tab group.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
#[derive(Default)]
pub struct TabGroupState {
    pub name: String,
    /// Index into the lane palette.
    pub color: usize,
    pub collapsed: bool,
    /// Member tabs (workdir paths), in tab order.
    pub tabs: Vec<PathBuf>,
}

/// Default background fetch interval in minutes.
pub const DEFAULT_FETCH_MINUTES: u32 = 5;
/// Longest accepted background fetch interval (one day).
pub const MAX_FETCH_MINUTES: u32 = 24 * 60;

/// Values of the Settings dialog (appearance is `AppState::theme`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Background fetch interval in minutes; 0 turns it off.
    pub fetch_interval_minutes: u32,
    /// Where Clone Repository… puts new clones (`None`: home directory).
    pub clone_dir: Option<PathBuf>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            fetch_interval_minutes: DEFAULT_FETCH_MINUTES,
            clone_dir: None,
        }
    }
}

impl Settings {
    /// The clone directory to offer: the setting, else `~/Developer` on
    /// macOS / `~/src` elsewhere, else the home directory.
    pub fn effective_clone_dir(&self) -> PathBuf {
        if let Some(d) = &self.clone_dir {
            return d.clone();
        }
        let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));
        let sub = if cfg!(target_os = "macos") {
            "Developer"
        } else {
            "src"
        };
        home.join(sub)
    }
}

impl Default for AppState {
    fn default() -> Self {
        Self {
            open_repos: Vec::new(),
            active_tab: 0,
            recent_repos: Vec::new(),
            window: None,
            sidebar_width: 260.0,
            sidebar_collapsed: false,
            detail_width: 420.0,
            details_collapsed: false,
            theme: ThemePref::System,
            ui: UiPrefs::default(),
            tab_groups: Vec::new(),
            settings: Settings::default(),
            tour_seen: false,
            sessions: Default::default(),
        }
    }
}

impl AppState {
    /// `<config dir>/fuji/state.json`, if the platform has a config dir.
    pub fn default_path() -> Option<PathBuf> {
        git_core::board_agent::config_dir().map(|d| d.join("fuji").join("state.json"))
    }

    /// Reads the state; any error (missing file, bad JSON) gives defaults.
    pub fn load_from(path: &Path) -> Self {
        std::fs::read(path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<AppState>(&bytes).ok())
            .map(Self::sanitized)
            .unwrap_or_default()
    }

    /// Writes the state atomically (temp file + rename).
    pub fn save_to(&self, path: &Path) -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let json = serde_json::to_vec_pretty(self).map_err(std::io::Error::other)?;
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, json)?;
        std::fs::rename(&tmp, path)
    }

    /// Records `path` as the most recent repository.
    pub fn push_recent(&mut self, path: &Path) {
        self.recent_repos.retain(|p| p != path);
        self.recent_repos.insert(0, path.to_path_buf());
        self.recent_repos.truncate(MAX_RECENT);
    }

    /// Clamps values that would break the layout.
    fn sanitized(mut self) -> Self {
        let d = Self::default();
        if !(self.sidebar_width.is_finite() && (120.0..=900.0).contains(&self.sidebar_width)) {
            self.sidebar_width = d.sidebar_width;
        }
        if !(self.detail_width.is_finite() && (200.0..=2000.0).contains(&self.detail_width)) {
            self.detail_width = d.detail_width;
        }
        if self.active_tab >= self.open_repos.len() {
            self.active_tab = self.open_repos.len().saturating_sub(1);
        }
        if let Some(w) = self.window
            && !(w.width >= 300.0 && w.height >= 200.0 && w.x.is_finite() && w.y.is_finite())
        {
            self.window = None;
        }
        self.ui = self.ui.sanitized();
        self.settings.fetch_interval_minutes =
            self.settings.fetch_interval_minutes.min(MAX_FETCH_MINUTES);
        if self
            .settings
            .clone_dir
            .as_ref()
            .is_some_and(|d| d.as_os_str().is_empty())
        {
            self.settings.clone_dir = None;
        }
        // Groups: drop empty ones and tabs claimed by an earlier group.
        let mut seen: Vec<PathBuf> = Vec::new();
        for g in &mut self.tab_groups {
            g.tabs.retain(|p| {
                let new = !seen.contains(p);
                if new {
                    seen.push(p.clone());
                }
                new
            });
            g.color %= crate::theme::LANE_COUNT;
        }
        self.tab_groups.retain(|g| !g.tabs.is_empty());
        self
    }
}

/// Deserializes `T`, or gives its default when the value doesn't fit.
fn lenient<'de, D, T>(d: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Default + serde::de::DeserializeOwned,
{
    let v = serde_json::Value::deserialize(d)?;
    Ok(serde_json::from_value(v).unwrap_or_default())
}

// ---------------------------------------------------------------------------
// Pane preferences

/// Most repositories whose last tab is remembered.
pub const MAX_REPO_TABS: usize = 64;

/// Every remembered pane preference. All fields default, so new fields keep
/// old files loading.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct UiPrefs {
    #[serde(deserialize_with = "lenient")]
    pub graph: GraphPrefs,
    #[serde(deserialize_with = "lenient")]
    pub diff: DiffViewPrefs,
    #[serde(deserialize_with = "lenient")]
    pub sidebar: SidebarPrefs,
    #[serde(deserialize_with = "lenient")]
    pub changes: ChangesPrefs,
    /// Settings ▸ General, Integrations and notifications.
    #[serde(deserialize_with = "lenient")]
    pub general: GeneralPrefs,
    /// Last selected tab of each repository: workdir path → tab id (the id
    /// is up to the pane that has tabs). See [`repo_tab`] / [`set_repo_tab`].
    #[serde(deserialize_with = "lenient")]
    pub repo_tabs: BTreeMap<String, String>,
    /// Text zoom in percent (View ▸ Zoom In / Out); 0 = 100%.
    #[serde(deserialize_with = "lenient")]
    pub zoom: u16,
    /// Settings ▸ Mobile.
    #[serde(deserialize_with = "lenient")]
    pub mobile: MobilePrefs,
}

/// Settings ▸ Mobile: phone access and keeping the computer awake.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct MobilePrefs {
    /// Run the host that paired phones connect to.
    pub phone_access: bool,
    /// Let paired phones open shells here and use Fuji's terminals.
    pub terminal: bool,
    /// While phone access is on and an agent works or waits for an answer,
    /// keep the computer from going to sleep.
    pub keep_awake: bool,
}

impl Default for MobilePrefs {
    fn default() -> Self {
        Self {
            phone_access: false,
            terminal: false,
            keep_awake: true,
        }
    }
}

/// Graph pane: toolbar toggles and column widths.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GraphPrefs {
    pub show_remotes: bool,
    pub show_tags: bool,
    pub show_stashes: bool,
    pub current_branch_only: bool,
    /// Width of the Branch / Tag column.
    pub refs_width: f32,
    /// `None`: fit the graph to its lanes.
    pub graph_width: Option<f32>,
    pub author_width: f32,
    pub date_width: f32,
    pub sha_width: f32,
    /// Commits loaded at once; scrolling near the end loads this many more.
    pub commits_per_page: usize,
    /// Check commit signatures (GPG / SSH / X.509) and show a badge in the
    /// graph and commit details. Off by default: verifying runs gpg /
    /// ssh-keygen / gpgsm.
    pub verify_signatures: bool,
}

/// Choices offered for [`GraphPrefs::commits_per_page`].
pub const COMMITS_PER_PAGE_CHOICES: [usize; 5] = [500, 1000, 2000, 5000, 10_000];

impl Default for GraphPrefs {
    fn default() -> Self {
        Self {
            show_remotes: true,
            show_tags: true,
            show_stashes: true,
            current_branch_only: false,
            refs_width: 190.,
            graph_width: None,
            author_width: 156.,
            date_width: 110.,
            sha_width: 72.,
            commits_per_page: crate::model::DEFAULT_COMMIT_LIMIT,
            verify_signatures: false,
        }
    }
}

/// Unified or side-by-side diff.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DiffLayoutPref {
    #[default]
    Unified,
    Split,
}

/// Context lines around changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DiffContextPref {
    #[default]
    Three,
    Ten,
    /// The whole file.
    All,
}

/// Diff view settings (shared by every diff view).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct DiffViewPrefs {
    pub layout: DiffLayoutPref,
    pub ignore_whitespace: bool,
    pub context: DiffContextPref,
    pub wrap: bool,
    /// Syntax-aware diffs (difftastic).
    pub syntax: bool,
}

/// Sidebar: which sections are collapsed (section keys, `section:tags`).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SidebarPrefs {
    pub collapsed_sections: Vec<String>,
}

/// File order of the changes pane's list view.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ChangesSortPref {
    #[default]
    Path,
    Name,
    Status,
}

/// Changes pane: list or tree, and the list's order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ChangesPrefs {
    pub tree: bool,
    pub sort: ChangesSortPref,
}

/// How commit dates read in the graph, details, blame and history.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DateStylePref {
    /// "3 hours ago".
    #[default]
    Relative,
    /// "Oct 19, 11:24" (with the year when it isn't this year).
    Absolute,
}

/// How the panes of a repository window sit together (Settings ▸ General ▸
/// Panes; see `pane_style`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PaneStylePref {
    /// The sheet style: panes touch, a hairline between them.
    #[default]
    Attached,
    /// Each pane a rounded card with a gap around it.
    Islands,
}

/// Settings ▸ General ▸ Appearance ▸ Pixel style (see `pixel`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PixelStylePref {
    /// No pixel art.
    #[default]
    Off,
    /// Dithered pixel art on the Welcome screen and empty states.
    Art,
    /// Art plus square corners.
    Full,
}

/// What the toolbar's Pull button does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PullPref {
    /// Follow `pull.rebase` / `pull.ff` like `git pull`.
    #[default]
    GitConfig,
    FfOnly,
    Merge,
    Rebase,
}

impl PullPref {
    pub const ALL: [PullPref; 4] = [Self::GitConfig, Self::FfOnly, Self::Merge, Self::Rebase];

    pub fn label(self) -> &'static str {
        match self {
            Self::GitConfig => "As git config says",
            Self::FfOnly => "Fast-forward only",
            Self::Merge => "Merge",
            Self::Rebase => "Rebase",
        }
    }
}

/// Editor presets offered next to the "Open in editor" command field.
pub const EDITOR_PRESETS: [(&str, &str); 3] =
    [("VS Code", "code"), ("Cursor", "cursor"), ("Zed", "zed")];

/// Terminal apps offered for "Open in Terminal": macOS application names,
/// Windows shells, Linux terminal emulators. The first is the default.
#[cfg(target_os = "macos")]
pub const TERMINAL_APPS: &[&str] = &["Terminal", "iTerm", "Ghostty", "WezTerm", "Warp"];
#[cfg(windows)]
pub const TERMINAL_APPS: &[&str] = &[
    "Windows Terminal",
    "PowerShell",
    "PowerShell 7",
    "Command Prompt",
];
#[cfg(not(any(target_os = "macos", windows)))]
pub const TERMINAL_APPS: &[&str] = &[
    "Default",
    "GNOME Terminal",
    "Ptyxis",
    "Konsole",
    "Alacritty",
    "kitty",
    "WezTerm",
    "Ghostty",
];

/// Settings ▸ General, Integrations and agent notifications.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct GeneralPrefs {
    pub dates: DateStylePref,
    pub pull: PullPref,
    /// Ask before force push, hard reset and discarding changes.
    pub confirm_dangerous: bool,
    /// Show fuji's icon in the macOS menu bar.
    pub menu_bar_icon: bool,
    /// The last window's close button hides Fuji (macOS) or minimizes it
    /// (Linux, Windows), so terminals and agents keep running; only Quit
    /// quits.
    pub keep_running_on_close: bool,
    /// Notify when an agent asks a question or for permission.
    pub notify_agent_needs_you: bool,
    /// Notify when an agent's turn ends.
    pub notify_agent_finished: bool,
    /// Notify about commits and pushes fuji did not make, in a background tab.
    pub notify_agent_commits: bool,
    /// Send the agent notifications above to paired phones too.
    pub notify_agents_on_phone: bool,
    /// Notify when an agent starts to look stuck.
    pub notify_agent_stuck: bool,
    /// Minutes an agent may work with no progress before it looks stuck;
    /// 0: never.
    pub agent_stuck_minutes: u32,
    /// The agents item (time, tokens, stuck) in the status bar.
    pub agent_usage_in_status_bar: bool,
    /// Command for "Open in Editor" (`code`, `cursor --wait`…); empty: the
    /// system text editor.
    pub editor_command: String,
    /// Application for "Open in Terminal" (one of [`TERMINAL_APPS`] or any
    /// app name).
    pub terminal_app: String,
    /// Which releases to update to (Settings ▸ General ▸ Updates).
    pub update_channel: updater::Channel,
    /// Check for updates on launch and every few hours.
    pub check_for_updates: bool,
    /// Interface font family; empty: the system UI font (SF Pro on macOS).
    pub ui_font: String,
    /// Code font family (diffs, hashes, blame, terminal); empty: the
    /// platform monospace font (Menlo on macOS).
    pub code_font: String,
    /// Theme used in light mode (a name from the themes folder); empty:
    /// Fuji Light.
    pub light_theme: String,
    /// Theme used in dark mode; empty: Fuji Dark.
    pub dark_theme: String,
    /// Islands or attached panes.
    pub pane_style: PaneStylePref,
    /// Dithered pixel art (and square corners); off by default.
    pub pixel_style: PixelStylePref,
    /// CPU, GPU, memory and temperature in the status bar.
    pub system_stats: bool,
    /// Keep the macOS widgets' data up to date.
    pub widgets: bool,
}

impl Default for GeneralPrefs {
    fn default() -> Self {
        Self {
            dates: DateStylePref::Relative,
            pull: PullPref::GitConfig,
            confirm_dangerous: true,
            menu_bar_icon: true,
            keep_running_on_close: true,
            notify_agent_needs_you: true,
            notify_agent_finished: true,
            notify_agent_commits: true,
            notify_agents_on_phone: true,
            notify_agent_stuck: true,
            agent_stuck_minutes: 10,
            agent_usage_in_status_bar: true,
            editor_command: String::new(),
            terminal_app: TERMINAL_APPS[0].to_string(),
            update_channel: updater::Channel::Stable,
            check_for_updates: true,
            ui_font: String::new(),
            code_font: String::new(),
            light_theme: String::new(),
            dark_theme: String::new(),
            pane_style: PaneStylePref::Attached,
            pixel_style: PixelStylePref::Off,
            system_stats: true,
            widgets: true,
        }
    }
}

impl GeneralPrefs {
    fn sanitized(mut self) -> Self {
        self.editor_command = self.editor_command.trim().to_string();
        self.terminal_app = self.terminal_app.trim().to_string();
        self.ui_font = self.ui_font.trim().to_string();
        self.code_font = self.code_font.trim().to_string();
        self.light_theme = self.light_theme.trim().to_string();
        self.dark_theme = self.dark_theme.trim().to_string();
        if self.terminal_app.is_empty() {
            self.terminal_app = TERMINAL_APPS[0].to_string();
        }
        self
    }
}

fn width_ok(w: f32, range: std::ops::RangeInclusive<f32>) -> bool {
    w.is_finite() && range.contains(&w)
}

impl UiPrefs {
    /// Clamps values that would break the layout.
    pub fn sanitized(mut self) -> Self {
        self.zoom = crate::zoom::stored(self.zoom);
        let d = GraphPrefs::default();
        let g = &mut self.graph;
        if let Some(w) = g.graph_width
            && !width_ok(w, 24.0..=800.0)
        {
            g.graph_width = None;
        }
        if !width_ok(g.author_width, 50.0..=400.0) {
            g.author_width = d.author_width;
        }
        if !width_ok(g.date_width, 60.0..=300.0) {
            g.date_width = d.date_width;
        }
        if !width_ok(g.sha_width, 50.0..=200.0) {
            g.sha_width = d.sha_width;
        }
        if !(100..=100_000).contains(&g.commits_per_page) {
            g.commits_per_page = d.commits_per_page;
        }
        self.general = self.general.sanitized();
        let s = &mut self.sidebar.collapsed_sections;
        s.sort();
        s.dedup();
        while self.repo_tabs.len() > MAX_REPO_TABS {
            let Some(k) = self.repo_tabs.keys().next().cloned() else {
                break;
            };
            self.repo_tabs.remove(&k);
        }
        self
    }

    /// Whether a sidebar section key is remembered as collapsed.
    pub fn section_collapsed(&self, key: &str) -> bool {
        self.sidebar.collapsed_sections.iter().any(|k| k == key)
    }

    /// Records a sidebar section key as collapsed or expanded.
    pub fn set_section_collapsed(&mut self, key: &str, collapsed: bool) {
        let list = &mut self.sidebar.collapsed_sections;
        list.retain(|k| k != key);
        if collapsed {
            list.push(key.to_string());
            list.sort();
        }
    }
}

/// Runtime home of [`UiPrefs`]. The workspace observes it to save.
#[derive(Debug, Default)]
pub struct UiPrefsStore {
    prefs: UiPrefs,
}

impl Global for UiPrefsStore {}

/// Seeds the runtime preferences (the workspace, from the loaded state).
pub fn init_ui_prefs(prefs: UiPrefs, cx: &mut App) {
    cx.set_global(UiPrefsStore {
        prefs: prefs.sanitized(),
    });
}

/// The current preferences (defaults before [`init_ui_prefs`]).
pub fn ui_prefs(cx: &App) -> UiPrefs {
    cx.try_global::<UiPrefsStore>()
        .map(|s| s.prefs.clone())
        .unwrap_or_default()
}

/// Settings ▸ General ▸ "Show Fuji in the menu bar" (read by the menu bar
/// item).
#[allow(dead_code)]
pub fn menu_bar_icon(cx: &App) -> bool {
    ui_prefs(cx).general.menu_bar_icon
}

/// Changes the preferences. Observers of [`UiPrefsStore`] (the workspace's
/// save) are notified only when something actually changed.
pub fn update_ui_prefs(cx: &mut App, f: impl FnOnce(&mut UiPrefs)) {
    let mut next = ui_prefs(cx);
    f(&mut next);
    let next = next.sanitized();
    let unchanged = cx
        .try_global::<UiPrefsStore>()
        .is_some_and(|s| s.prefs == next);
    if !unchanged {
        cx.set_global(UiPrefsStore { prefs: next });
    }
}

fn repo_key(workdir: &Path) -> String {
    workdir.display().to_string()
}

/// The last selected tab of the repository at `workdir`.
#[allow(dead_code)] // shared API for panes with tabs
pub fn repo_tab(cx: &App, workdir: &Path) -> Option<String> {
    cx.try_global::<UiPrefsStore>()
        .and_then(|s| s.prefs.repo_tabs.get(&repo_key(workdir)).cloned())
}

/// Remembers `tab` as the selected tab of the repository at `workdir`.
#[allow(dead_code)] // shared API for panes with tabs
pub fn set_repo_tab(cx: &mut App, workdir: &Path, tab: &str) {
    let key = repo_key(workdir);
    update_ui_prefs(cx, |p| {
        p.repo_tabs.insert(key, tab.to_string());
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested").join("state.json");
        let mut s = AppState {
            open_repos: vec!["/a".into(), "/b".into()],
            active_tab: 1,
            window: Some(WindowGeometry {
                x: 10.0,
                y: 20.0,
                width: 1200.0,
                height: 800.0,
            }),
            sidebar_width: 300.0,
            sidebar_collapsed: true,
            detail_width: 500.0,
            theme: ThemePref::Dark,
            ..Default::default()
        };
        s.push_recent(Path::new("/a"));
        s.save_to(&path).unwrap();
        assert_eq!(AppState::load_from(&path), s);
    }

    #[test]
    fn missing_or_bad_file_gives_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.json");
        assert_eq!(AppState::load_from(&path), AppState::default());
        std::fs::write(&path, b"{not json").unwrap();
        assert_eq!(AppState::load_from(&path), AppState::default());
    }

    #[test]
    fn partial_file_and_sanitizing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.json");
        std::fs::write(
            &path,
            br#"{"open_repos":["/x"],"active_tab":7,"sidebar_width":5,"theme":"light"}"#,
        )
        .unwrap();
        let s = AppState::load_from(&path);
        assert_eq!(s.open_repos, vec![PathBuf::from("/x")]);
        assert_eq!(s.active_tab, 0);
        assert_eq!(s.sidebar_width, AppState::default().sidebar_width);
        assert_eq!(s.theme, ThemePref::Light);
    }

    #[test]
    fn ui_prefs_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.json");
        let mut ui = UiPrefs {
            graph: GraphPrefs {
                show_remotes: false,
                show_tags: false,
                show_stashes: true,
                current_branch_only: true,
                refs_width: 240.,
                graph_width: Some(120.),
                author_width: 200.,
                date_width: 90.,
                sha_width: 60.,
                commits_per_page: 5000,
                verify_signatures: true,
            },
            diff: DiffViewPrefs {
                layout: DiffLayoutPref::Split,
                ignore_whitespace: true,
                context: DiffContextPref::All,
                wrap: true,
                syntax: true,
            },
            changes: ChangesPrefs {
                tree: true,
                sort: ChangesSortPref::Status,
            },
            general: GeneralPrefs {
                dates: DateStylePref::Absolute,
                pull: PullPref::Rebase,
                confirm_dangerous: false,
                menu_bar_icon: false,
                keep_running_on_close: false,
                notify_agent_needs_you: false,
                notify_agent_finished: true,
                notify_agent_commits: false,
                notify_agents_on_phone: false,
                notify_agent_stuck: false,
                agent_stuck_minutes: 30,
                agent_usage_in_status_bar: false,
                editor_command: "zed".into(),
                terminal_app: "Ghostty".into(),
                update_channel: updater::Channel::Beta,
                check_for_updates: false,
                ui_font: "Inter".into(),
                code_font: "JetBrains Mono".into(),
                light_theme: "Paper".into(),
                dark_theme: "Ocean Dark".into(),
                pane_style: PaneStylePref::Islands,
                pixel_style: PixelStylePref::Full,
                system_stats: false,
                widgets: false,
            },
            ..Default::default()
        };
        ui.set_section_collapsed("section:tags", true);
        ui.set_section_collapsed("section:remotes", true);
        ui.set_section_collapsed("section:remotes", false);
        ui.repo_tabs.insert("/a".into(), "history".into());
        let s = AppState {
            ui: ui.clone(),
            ..Default::default()
        };
        s.save_to(&path).unwrap();
        let back = AppState::load_from(&path);
        assert_eq!(back.ui, ui);
        assert!(back.ui.section_collapsed("section:tags"));
        assert!(!back.ui.section_collapsed("section:remotes"));
    }

    #[test]
    fn ui_prefs_defaults_for_old_and_partial_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.json");
        // A file written before `ui` existed.
        std::fs::write(&path, br#"{"open_repos":["/x"],"theme":"dark"}"#).unwrap();
        let s = AppState::load_from(&path);
        assert_eq!(s.theme, ThemePref::Dark);
        assert_eq!(s.ui, UiPrefs::default());
        let g = GraphPrefs::default();
        assert!(g.show_remotes && g.show_tags && g.show_stashes && !g.current_branch_only);
        assert_eq!(s.ui.diff.layout, DiffLayoutPref::Unified);
        assert_eq!(s.ui.diff.context, DiffContextPref::Three);
        assert_eq!(s.ui.general.update_channel, updater::Channel::Stable);
        assert!(s.ui.general.check_for_updates);

        // Partial `ui`, a bad enum value and silly widths: the rest survives.
        std::fs::write(
            &path,
            br#"{"theme":"light","ui":{"graph":{"show_tags":false,"sha_width":-3,"graph_width":9999},
                "diff":{"layout":"diagonal"},"changes":{"tree":true},"future_field":1}}"#,
        )
        .unwrap();
        let s = AppState::load_from(&path);
        assert_eq!(s.theme, ThemePref::Light);
        assert!(!s.ui.graph.show_tags);
        assert!(s.ui.graph.show_remotes);
        assert_eq!(s.ui.graph.sha_width, g.sha_width);
        assert_eq!(s.ui.graph.graph_width, None);
        assert_eq!(s.ui.diff, DiffViewPrefs::default());
        assert!(s.ui.changes.tree);
        assert_eq!(s.ui.changes.sort, ChangesSortPref::Path);

        // `ui` of the wrong type altogether.
        std::fs::write(&path, br#"{"theme":"light","ui":[1,2]}"#).unwrap();
        let s = AppState::load_from(&path);
        assert_eq!(s.theme, ThemePref::Light);
        assert_eq!(s.ui, UiPrefs::default());
    }

    #[test]
    fn groups_and_settings_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.json");
        let s = AppState {
            open_repos: vec!["/a".into(), "/b".into(), "/c".into()],
            tab_groups: vec![TabGroupState {
                name: "Work".into(),
                color: 3,
                collapsed: true,
                tabs: vec!["/a".into(), "/b".into()],
            }],
            settings: Settings {
                fetch_interval_minutes: 15,
                clone_dir: Some("/code".into()),
            },
            ..Default::default()
        };
        s.save_to(&path).unwrap();
        assert_eq!(AppState::load_from(&path), s);
    }

    #[test]
    fn old_files_without_groups_or_settings_load() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.json");
        // The shape written by earlier versions (before groups and settings).
        std::fs::write(
            &path,
            br#"{"open_repos":["/x","/y"],"active_tab":1,"recent_repos":["/x"],
                "window":{"x":1.0,"y":2.0,"width":900.0,"height":700.0},
                "sidebar_width":250.0,"sidebar_collapsed":false,"detail_width":400.0,
                "theme":"dark","ui":{}}"#,
        )
        .unwrap();
        let s = AppState::load_from(&path);
        assert_eq!(s.open_repos.len(), 2);
        assert_eq!(s.active_tab, 1);
        assert_eq!(s.theme, ThemePref::Dark);
        assert!(s.tab_groups.is_empty());
        assert_eq!(s.settings, Settings::default());
        assert_eq!(s.settings.fetch_interval_minutes, DEFAULT_FETCH_MINUTES);
    }

    #[test]
    fn bad_groups_and_settings_are_sanitized() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.json");
        std::fs::write(
            &path,
            br#"{"open_repos":["/x"],"theme":"light",
                "tab_groups":[{"name":"A","color":11,"tabs":["/x","/y"]},
                              {"name":"Empty","tabs":[]},
                              {"name":"Dup","tabs":["/x"]}],
                "settings":{"fetch_interval_minutes":999999,"clone_dir":""}}"#,
        )
        .unwrap();
        let s = AppState::load_from(&path);
        assert_eq!(s.theme, ThemePref::Light);
        assert_eq!(s.tab_groups.len(), 1);
        assert_eq!(s.tab_groups[0].color, 11 % crate::theme::LANE_COUNT);
        assert!(!s.tab_groups[0].collapsed);
        assert_eq!(s.settings.fetch_interval_minutes, MAX_FETCH_MINUTES);
        assert_eq!(s.settings.clone_dir, None);

        // Wrong types fall back on their own.
        std::fs::write(
            &path,
            br#"{"theme":"dark","tab_groups":"nope","settings":"fast"}"#,
        )
        .unwrap();
        let s = AppState::load_from(&path);
        assert_eq!(s.theme, ThemePref::Dark);
        assert!(s.tab_groups.is_empty());
        assert_eq!(s.settings, Settings::default());
    }

    #[test]
    fn repo_tabs_are_capped() {
        let mut ui = UiPrefs::default();
        for i in 0..(MAX_REPO_TABS + 10) {
            ui.repo_tabs.insert(format!("/r{i:03}"), "t".into());
        }
        assert_eq!(ui.sanitized().repo_tabs.len(), MAX_REPO_TABS);
    }

    #[test]
    fn recent_is_deduplicated_and_capped() {
        let mut s = AppState::default();
        for i in 0..20 {
            s.push_recent(Path::new(&format!("/r{i}")));
        }
        s.push_recent(Path::new("/r5"));
        assert_eq!(s.recent_repos.len(), MAX_RECENT);
        assert_eq!(s.recent_repos[0], PathBuf::from("/r5"));
        assert_eq!(
            s.recent_repos
                .iter()
                .filter(|p| **p == PathBuf::from("/r5"))
                .count(),
            1
        );
    }

    #[test]
    fn general_prefs_defaults_and_sanitizing() {
        let g = GeneralPrefs::default();
        assert!(g.confirm_dangerous && g.menu_bar_icon);
        assert_eq!(g.pull, PullPref::GitConfig);
        let ui: UiPrefs = serde_json::from_str(
            r#"{"general": {"terminal_app": "  ", "editor_command": " code "},
                "graph": {"commits_per_page": 3}}"#,
        )
        .unwrap();
        let ui = ui.sanitized();
        assert_eq!(ui.general.terminal_app, TERMINAL_APPS[0]);
        assert_eq!(ui.general.editor_command, "code");
        assert_eq!(
            ui.graph.commits_per_page,
            crate::model::DEFAULT_COMMIT_LIMIT
        );
        let ui: UiPrefs =
            serde_json::from_str(r#"{"general": {"pull": "ff-only", "dates": "absolute"}}"#)
                .unwrap();
        assert_eq!(ui.general.pull, PullPref::FfOnly);
        assert_eq!(ui.general.dates, DateStylePref::Absolute);
    }
}
