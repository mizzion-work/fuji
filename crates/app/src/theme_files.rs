//! User themes: JSON files in `<config>/fuji/themes` (macOS:
//! `~/Library/Application Support/fuji/themes`), in the same format as
//! `assets/fuji-theme.json` (a gpui-component theme set). They load at start
//! and again whenever a file in the folder changes; Settings ▸ General picks
//! the light and the dark theme.
//!
//! Themes set the chrome only. The colours for git state (added, removed,
//! conflicts, graph lanes) stay in `theme.rs`, picked to work for red-green
//! colour blindness whatever the theme.
//!
//! A file that doesn't parse is skipped and named in Settings and in a
//! notification; Fuji keeps running with the other themes.

use std::path::{Path, PathBuf};
use std::rc::Rc;

use gpui_kit::component::notification::Notification;
use gpui_kit::component::{Theme, ThemeConfig, ThemeMode, ThemeRegistry, WindowExt as _};
use gpui_kit::{App, Global, SharedString, Window};

use crate::state::{UiPrefsStore, ui_prefs, update_ui_prefs};

pub const FUJI_LIGHT: &str = "Fuji Light";
pub const FUJI_DARK: &str = "Fuji Dark";

/// `<config>/fuji/themes`.
pub fn themes_dir() -> Option<PathBuf> {
    git_core::board_agent::config_dir().map(|d| d.join("fuji").join("themes"))
}

/// A theme file that didn't load.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BadFile {
    pub path: PathBuf,
    pub message: String,
}

impl BadFile {
    pub fn file_name(&self) -> String {
        self.path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| self.path.display().to_string())
    }
}

/// Bookkeeping: gpui-component's own default theme names (never offered),
/// and the bad files already announced.
#[derive(Default)]
struct ThemeFiles {
    hidden: Vec<SharedString>,
    announced: Vec<BadFile>,
}

impl Global for ThemeFiles {}

/// The `*.json` files of `dir`, sorted.
fn json_files(dir: &Path) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_file() && p.extension().is_some_and(|e| e == "json"))
        .collect();
    files.sort();
    files
}

/// Checks a theme file the way the registry reads it, with a message a
/// person can act on.
pub fn check_theme_file(text: &str) -> Result<usize, String> {
    let set: gpui_kit::component::ThemeSet =
        serde_json::from_str(text).map_err(|e| e.to_string())?;
    if set.themes.is_empty() {
        return Err("has no themes in its \"themes\" list".into());
    }
    if set.themes.iter().any(|t| t.name.trim().is_empty()) {
        return Err("a theme has no \"name\"".into());
    }
    Ok(set.themes.len())
}

/// Registers the user themes and watches the folder. Call once, after
/// [`crate::theme::install`].
pub fn init(cx: &mut App) {
    let hidden = ThemeRegistry::global(cx)
        .default_themes()
        .values()
        .map(|t| t.name.clone())
        .filter(|n| n != FUJI_LIGHT && n != FUJI_DARK)
        .collect();
    cx.set_global(ThemeFiles {
        hidden,
        announced: Vec::new(),
    });

    let Some(dir) = themes_dir() else {
        ensure_builtin(cx);
        return;
    };
    // Load what's there now, so the chosen theme applies on the first frame
    // (the watcher's first reload is asynchronous).
    {
        let registry = ThemeRegistry::global_mut(cx);
        for file in json_files(&dir) {
            if let Ok(text) = std::fs::read_to_string(&file)
                && check_theme_file(&text).is_ok()
            {
                let _ = registry.load_themes_from_str(&text);
            }
        }
    }
    // After the folder, so a user file that reuses a built-in name wins (the
    // registry keeps the first theme of a name).
    ensure_builtin(cx);

    // A reload replaces the registry's themes with gpui-component's
    // defaults plus the folder: put Fuji's back, re-apply the pick (and the
    // zoom, which a theme change resets) and announce new bad files. Deferred
    // so gpui-component's own observer has already run.
    cx.observe_global::<ThemeRegistry>(|cx| cx.defer(after_reload))
        .detach();
    // Settings ▸ General changed the pick.
    cx.observe_global::<UiPrefsStore>(|cx| apply_selected(false, cx))
        .detach();

    if let Err(e) = ThemeRegistry::watch_dir(dir, cx, after_reload) {
        crate::crash::log_error("themes", &format!("can't watch the themes folder: {e}"));
    }
}

/// After the folder reloaded: the built-in themes back, the pick re-applied,
/// new bad files announced.
fn after_reload(cx: &mut App) {
    ensure_builtin(cx);
    apply_selected(true, cx);
    announce_bad_files(cx);
}

/// Puts Fuji Light / Dark and the other built-in themes back into the
/// registry when a reload dropped them. Themes a user file already defines
/// stay the user's.
fn ensure_builtin(cx: &mut App) {
    let registry = ThemeRegistry::global(cx);
    let has = |name: &str| registry.themes().contains_key(name);
    let missing_fuji = !(has(FUJI_LIGHT) && has(FUJI_DARK));
    let missing: Vec<&str> = crate::theme::BUNDLED_THEMES
        .iter()
        .filter(|(names, _)| !names.iter().all(|n| has(n)))
        .map(|(_, text)| *text)
        .collect();
    if !missing_fuji && missing.is_empty() {
        return;
    }
    let registry = ThemeRegistry::global_mut(cx);
    if missing_fuji {
        let _ = registry.load_themes_from_str(crate::theme::FUJI_THEMES);
    }
    for text in missing {
        if let Err(e) = registry.load_themes_from_str(text) {
            crate::crash::log_error("themes", &format!("a built-in theme didn't load: {e}"));
        }
    }
}

/// Theme names offered for `mode`: the Fuji one first, then the user's by
/// name.
pub fn names_for(mode: ThemeMode, cx: &App) -> Vec<SharedString> {
    let hidden = cx
        .try_global::<ThemeFiles>()
        .map(|f| f.hidden.clone())
        .unwrap_or_default();
    let fuji = fuji_name(mode);
    let mut names: Vec<SharedString> = ThemeRegistry::global(cx)
        .themes()
        .values()
        .filter(|t| t.mode == mode && t.name != fuji && !hidden.contains(&t.name))
        .map(|t| t.name.clone())
        .collect();
    names.sort_by_key(|n| n.to_lowercase());
    names.insert(0, fuji.into());
    names
}

fn fuji_name(mode: ThemeMode) -> &'static str {
    if mode.is_dark() {
        FUJI_DARK
    } else {
        FUJI_LIGHT
    }
}

/// The stored pick for `mode`; empty means Fuji's.
pub fn chosen(mode: ThemeMode, cx: &App) -> String {
    let g = ui_prefs(cx).general;
    let name = if mode.is_dark() {
        g.dark_theme
    } else {
        g.light_theme
    };
    if name.is_empty() {
        fuji_name(mode).to_string()
    } else {
        name
    }
}

/// Stores the pick for `mode` (Fuji's is stored as empty).
pub fn choose(mode: ThemeMode, name: &str, cx: &mut App) {
    let value = if name == fuji_name(mode) {
        String::new()
    } else {
        name.to_string()
    };
    update_ui_prefs(cx, |p| {
        if mode.is_dark() {
            p.general.dark_theme = value;
        } else {
            p.general.light_theme = value;
        }
    });
}

/// The theme to use for `mode`: the pick when it's loaded and of that mode,
/// else Fuji's, else whatever the registry has.
fn resolve(mode: ThemeMode, cx: &App) -> Option<Rc<ThemeConfig>> {
    let themes = ThemeRegistry::global(cx).themes();
    themes
        .get(chosen(mode, cx).as_str())
        .filter(|t| t.mode == mode)
        .or_else(|| themes.get(fuji_name(mode)))
        .cloned()
}

/// Whether the pick for `mode` is missing (file deleted or broken).
pub fn chosen_missing(mode: ThemeMode, cx: &App) -> bool {
    let name = chosen(mode, cx);
    ThemeRegistry::global(cx)
        .themes()
        .get(name.as_str())
        .is_none_or(|t| t.mode != mode)
}

/// Makes the picked themes the active light / dark themes. `force`
/// re-applies even when the names didn't change (a file was edited).
pub fn apply_selected(force: bool, cx: &mut App) {
    if !cx.has_global::<Theme>() {
        return;
    }
    ensure_builtin(cx);
    let (Some(light), Some(dark)) = (resolve(ThemeMode::Light, cx), resolve(ThemeMode::Dark, cx))
    else {
        return;
    };
    let theme = Theme::global(cx);
    let same = theme.light_theme.name == light.name && theme.dark_theme.name == dark.name;
    if same && !force {
        return;
    }
    Theme::update(cx, |theme| {
        theme.light_theme = light;
        theme.dark_theme = dark;
    });
    let mode = Theme::global(cx).mode;
    Theme::change(mode, None, cx);
    crate::workspace::apply_general_prefs(cx);
    cx.refresh_windows();
}

/// The theme files that didn't load on the last reload.
pub fn bad_files(cx: &App) -> Vec<BadFile> {
    ThemeRegistry::global(cx)
        .failed_files()
        .iter()
        .map(|f| BadFile {
            path: f.path.clone(),
            message: f.message.to_string(),
        })
        .collect()
}

/// Bad files not announced before (by path and message).
fn newly_bad(now: &[BadFile], announced: &[BadFile]) -> Vec<BadFile> {
    now.iter()
        .filter(|f| !announced.contains(f))
        .cloned()
        .collect()
}

pub fn announce_bad_files(cx: &mut App) {
    // Before the first window opens there's nowhere to show it: the window
    // calls `announce_bad_files_in` when it opens.
    if cx.windows().is_empty() {
        return;
    }
    let Some(body) = take_fresh_bad_files(cx) else {
        return;
    };
    for handle in cx.windows() {
        let body = body.clone();
        let _ = handle.update(cx, |_, window, cx| push_bad_files(body, window, cx));
    }
}

/// [`announce_bad_files`] for the window being set up (it can't be updated
/// through its handle while it's open on the stack).
pub fn announce_bad_files_in(window: &mut Window, cx: &mut App) {
    if let Some(body) = take_fresh_bad_files(cx) {
        push_bad_files(body, window, cx);
    }
}

/// Logs and records the bad files not announced yet; the text to show.
fn take_fresh_bad_files(cx: &mut App) -> Option<String> {
    let now = bad_files(cx);
    let state = cx.try_global::<ThemeFiles>()?;
    let fresh = newly_bad(&now, &state.announced);
    cx.global_mut::<ThemeFiles>().announced = now;
    if fresh.is_empty() {
        return None;
    }
    for f in &fresh {
        crate::crash::log_error(
            "themes",
            &format!("{} didn't load: {}", f.path.display(), f.message),
        );
    }
    Some(
        fresh
            .iter()
            .map(|f| format!("{}: {}", f.file_name(), f.message))
            .collect::<Vec<_>>()
            .join("\n"),
    )
}

fn push_bad_files(body: String, window: &mut Window, cx: &mut App) {
    window.push_notification(
        // Stays until closed: the launch one would hide under the crash
        // notice otherwise.
        Notification::warning(body)
            .title("Theme file didn't load")
            .autohide(false),
        cx,
    );
}

/// Creates the themes folder if needed and shows it in Finder.
pub fn reveal_dir(cx: &mut App) {
    let Some(dir) = themes_dir() else { return };
    if let Err(e) = std::fs::create_dir_all(&dir) {
        crate::crash::log_error("themes", &format!("can't create {}: {e}", dir.display()));
        return;
    }
    cx.open_with_system(&dir);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checks_theme_files() {
        assert_eq!(check_theme_file(crate::theme::FUJI_THEMES), Ok(2));
        assert!(check_theme_file("{ not json").is_err());
        assert_eq!(
            check_theme_file(r#"{"name": "x", "themes": []}"#),
            Err("has no themes in its \"themes\" list".into())
        );
        assert_eq!(
            check_theme_file(r#"{"name": "x", "themes": [{"name": "  ", "mode": "dark"}]}"#),
            Err("a theme has no \"name\"".into())
        );
        let ok = r##"{"name": "Ocean", "themes": [{"name": "Ocean Dark", "mode": "dark", "colors": {"background": "#0b1020"}}]}"##;
        assert_eq!(check_theme_file(ok), Ok(1));
    }

    fn hex(s: &str) -> u32 {
        u32::from_str_radix(&s.trim_start_matches('#')[..6], 16).unwrap()
    }

    fn luminance(rgb: u32) -> f64 {
        let ch = |c: u32| {
            let c = c as f64 / 255.0;
            if c <= 0.03928 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * ch(rgb >> 16 & 0xff) + 0.7152 * ch(rgb >> 8 & 0xff) + 0.0722 * ch(rgb & 0xff)
    }

    fn contrast(a: &str, b: &str) -> f64 {
        let (x, y) = (luminance(hex(a)), luminance(hex(b)));
        (x.max(y) + 0.05) / (x.min(y) + 0.05)
    }

    fn parses(s: &str) -> bool {
        gpui_kit::component::try_parse_color(s).is_ok()
    }

    /// The built-in themes (`assets/themes/*.json`): they load, are named as
    /// `BUNDLED_THEMES` says, and every colour in them parses (the registry
    /// drops a colour that doesn't, silently, and gpui-component's default
    /// shows instead).
    #[test]
    fn bundled_themes_load() {
        let fuji: serde_json::Value = serde_json::from_str(crate::theme::FUJI_THEMES).unwrap();
        let fuji_keys: Vec<&String> = fuji["themes"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|f| f["colors"].as_object().unwrap().keys())
            .collect();
        let mut all_names = vec![FUJI_LIGHT.to_string(), FUJI_DARK.to_string()];
        let mut modes = (0, 0);
        for (names, text) in crate::theme::BUNDLED_THEMES {
            assert_eq!(check_theme_file(text), Ok(names.len()), "{names:?}");
            let v: serde_json::Value = serde_json::from_str(text).unwrap();
            let themes = v["themes"].as_array().unwrap();
            let mut in_file: Vec<&str> =
                themes.iter().map(|t| t["name"].as_str().unwrap()).collect();
            in_file.sort();
            let mut listed = names.to_vec();
            listed.sort();
            assert_eq!(in_file, listed);
            // Credits the palette's authors (MIT asks for the notice).
            assert!(v["author"].as_str().is_some_and(|a| a.contains("MIT")));

            // The palette's red and green, which syntax colours must not use.
            let mut red_green: Vec<String> = Vec::new();
            for t in themes {
                for key in [
                    "base.red",
                    "base.red.light",
                    "base.green",
                    "base.green.light",
                ] {
                    red_green.push(t["colors"][key].as_str().unwrap().to_lowercase());
                }
            }

            for t in themes {
                let name = t["name"].as_str().unwrap();
                all_names.push(name.to_string());
                match t["mode"].as_str().unwrap() {
                    "light" => modes.0 += 1,
                    "dark" => modes.1 += 1,
                    m => panic!("{name}: mode {m}"),
                }
                let colors = t["colors"].as_object().unwrap();
                for (key, value) in colors {
                    let s = value.as_str().unwrap();
                    assert!(parses(s), "{name}: {key} = {s} doesn't parse");
                }
                // Sets every chrome colour Fuji's own themes set.
                for key in &fuji_keys {
                    assert!(colors.contains_key(*key), "{name}: {key} missing");
                }
                let highlight = t["highlight"].as_object().unwrap();
                for (key, value) in highlight {
                    if let Some(s) = value.as_str() {
                        assert!(parses(s), "{name}: highlight {key} = {s} doesn't parse");
                    }
                }
                // Syntax colours: all parse, none is the palette's red or
                // green, so nothing hinges on red vs green.
                let syntax = highlight["syntax"].as_object().unwrap();
                assert!(
                    syntax.len() >= 20,
                    "{name}: only {} syntax styles",
                    syntax.len()
                );
                for (key, style) in syntax {
                    if let Some(s) = style["color"].as_str() {
                        assert!(parses(s), "{name}: syntax {key} = {s} doesn't parse");
                        assert!(
                            !red_green.contains(&s.to_lowercase()),
                            "{name}: syntax {key} uses red or green ({s})"
                        );
                    }
                }
                // Text stays readable on its surfaces.
                let c = |key: &str| colors[key].as_str().unwrap();
                for (fg, bg, min) in [
                    ("foreground", "background", 4.5),
                    ("foreground", "sidebar.background", 4.0),
                    ("sidebar.foreground", "sidebar.background", 4.0),
                    ("foreground", "title_bar.background", 4.0),
                    ("foreground", "popover.background", 4.0),
                    ("foreground", "secondary.background", 4.0),
                    ("muted.foreground", "background", 3.0),
                    ("tab.foreground", "tab_bar.background", 3.0),
                    ("primary.foreground", "primary.background", 3.0),
                    ("link", "background", 3.0),
                ] {
                    let r = contrast(c(fg), c(bg));
                    assert!(r >= min, "{name}: {fg} on {bg} is {r:.2}");
                }
            }
        }
        let count = all_names.len();
        all_names.sort();
        all_names.dedup();
        assert_eq!(all_names.len(), count, "two built-in themes share a name");
        assert!(modes.0 >= 5 && modes.1 >= 5, "light/dark: {modes:?}");
    }

    #[test]
    fn lists_json_files_only() {
        let dir = tempfile::tempdir().unwrap();
        for name in ["b.json", "a.json", "notes.txt"] {
            std::fs::write(dir.path().join(name), "{}").unwrap();
        }
        std::fs::create_dir(dir.path().join("sub.json")).unwrap();
        let names: Vec<_> = json_files(dir.path())
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, ["a.json", "b.json"]);
    }

    #[test]
    fn announces_each_bad_file_once() {
        let a = BadFile {
            path: "/t/a.json".into(),
            message: "expected value".into(),
        };
        let a2 = BadFile {
            message: "trailing comma".into(),
            ..a.clone()
        };
        assert_eq!(newly_bad(std::slice::from_ref(&a), &[]), vec![a.clone()]);
        assert!(newly_bad(std::slice::from_ref(&a), std::slice::from_ref(&a)).is_empty());
        // Same file, new error: announced again.
        assert_eq!(newly_bad(std::slice::from_ref(&a2), &[a]), vec![a2]);
        assert_eq!(
            BadFile {
                path: "/t/ocean.json".into(),
                message: String::new()
            }
            .file_name(),
            "ocean.json"
        );
    }
}
