//! Persisted window/workspace state (`<config dir>/fuji/state.json`).
//!
//! Plain data, no GPUI: the workspace converts to and from it. Unknown or
//! missing fields fall back to defaults so older files keep loading.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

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
    pub theme: ThemePref,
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
            detail_width: 480.0,
            theme: ThemePref::System,
        }
    }
}

impl AppState {
    /// `<config dir>/fuji/state.json`, if the platform has a config dir.
    pub fn default_path() -> Option<PathBuf> {
        dirs::config_dir().map(|d| d.join("fuji").join("state.json"))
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
        self
    }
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
}
