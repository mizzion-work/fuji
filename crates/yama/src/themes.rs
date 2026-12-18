//! Fuji's themes in the terminal.
//!
//! yama reads the same theme files as the Fuji app: the bundled ones (built
//! in) and the user's JSON files in `<config>/fuji/themes` (a file there that
//! reuses a bundled name wins, like in the app). Unreadable files and colours
//! are skipped.
//!
//! The choice, saved in `<config>/fuji/yama.json` as `{"theme": …}`:
//! - `fuji` (the default): whatever the Fuji app shows, read from its
//!   `state.json` (light / dark / system and the light and dark theme picks).
//!   "System" follows the OS appearance. Checked again when the terminal
//!   regains focus.
//! - `terminal`: the terminal's own background and colours (yama before
//!   themes).
//! - a theme name, e.g. `Nord`.
//!
//! Colours are 24-bit where the terminal says it can (`COLORTERM`) and the
//! nearest xterm 256-colour entry elsewhere.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use ratatui::style::Color;
use serde_json::Value;

use crate::theme::{self, Palette};

pub const FUJI_LIGHT: &str = "Fuji Light";
pub const FUJI_DARK: &str = "Fuji Dark";

/// The bundled theme files, the same ones the Fuji app ships (a test checks
/// that none is missing).
const BUNDLED: &[&str] = &[
    include_str!("../../app/assets/fuji-theme.json"),
    include_str!("../../app/assets/themes/catppuccin.json"),
    include_str!("../../app/assets/themes/dracula.json"),
    include_str!("../../app/assets/themes/github-light.json"),
    include_str!("../../app/assets/themes/gruvbox.json"),
    include_str!("../../app/assets/themes/nord.json"),
    include_str!("../../app/assets/themes/one-dark.json"),
    include_str!("../../app/assets/themes/rose-pine-dawn.json"),
    include_str!("../../app/assets/themes/solarized.json"),
    include_str!("../../app/assets/themes/tokyo-night.json"),
];

/// One theme of a theme file.
#[derive(Debug, Clone)]
pub struct ThemeDef {
    pub name: String,
    pub dark: bool,
    colors: Value,
    highlight: Value,
}

impl ThemeDef {
    fn color(&self, key: &str) -> Option<Rgba> {
        self.colors.get(key)?.as_str().and_then(parse_hex)
    }
    fn highlight(&self, key: &str) -> Option<Rgba> {
        self.highlight.get(key)?.as_str().and_then(parse_hex)
    }
}

/// What the user picked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Choice {
    /// Follow the Fuji app.
    Fuji,
    /// The terminal's own colours.
    Terminal,
    Named(String),
}

impl Choice {
    pub fn parse(s: &str) -> Self {
        match s.trim() {
            "" | "fuji" => Choice::Fuji,
            "terminal" => Choice::Terminal,
            name => Choice::Named(name.to_string()),
        }
    }
    pub fn key(&self) -> &str {
        match self {
            Choice::Fuji => "fuji",
            Choice::Terminal => "terminal",
            Choice::Named(n) => n,
        }
    }
}

/// How many colours the terminal shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Depth {
    True,
    Ansi256,
}

impl Depth {
    pub fn detect() -> Self {
        let var = |k: &str| std::env::var(k).unwrap_or_default().to_lowercase();
        let colorterm = var("COLORTERM");
        if colorterm == "truecolor" || colorterm == "24bit" {
            return Depth::True;
        }
        let program = var("TERM_PROGRAM");
        if ["iterm.app", "wezterm", "ghostty", "vscode", "warpterminal"].contains(&program.as_str())
            || std::env::var_os("WT_SESSION").is_some()
            || var("TERM").contains("direct")
            || var("TERM").contains("kitty")
        {
            return Depth::True;
        }
        Depth::Ansi256
    }
}

/// Loaded themes and the current choice.
struct State {
    defs: Vec<ThemeDef>,
    depth: Depth,
    choice: Choice,
}

fn state() -> &'static Mutex<Option<State>> {
    static S: OnceLock<Mutex<Option<State>>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(None))
}

fn with_state<R>(f: impl FnOnce(&mut State) -> R) -> Option<R> {
    let mut guard = state().lock().unwrap_or_else(|e| e.into_inner());
    guard.as_mut().map(f)
}

/// `<config>/fuji`.
fn config_dir() -> Option<PathBuf> {
    dirs::config_dir().map(|d| d.join("fuji"))
}

/// Loads the themes and applies the saved choice, or `cli` (from
/// `--theme`) for this run only. An unknown `cli` name is an error that
/// lists the names.
pub fn init(cli: Option<&str>) -> Result<(), String> {
    let defs = load_defs(config_dir().map(|d| d.join("themes")).as_deref());
    let choice = match cli {
        Some(s) => {
            let c = Choice::parse(s);
            if let Choice::Named(n) = &c
                && find(&defs, n).is_none()
            {
                let names: Vec<&str> = defs.iter().map(|d| d.name.as_str()).collect();
                return Err(format!(
                    "no theme called {n:?}; use fuji, terminal or one of: {}",
                    names.join(", ")
                ));
            }
            c
        }
        None => saved_choice(),
    };
    *state().lock().unwrap_or_else(|e| e.into_inner()) = Some(State {
        defs,
        depth: Depth::detect(),
        choice,
    });
    apply_current();
    Ok(())
}

/// Bundled themes only, starting on `choice`, saving nothing (tests).
#[cfg(test)]
pub fn init_for_test(choice: Choice) {
    *state().lock().unwrap_or_else(|e| e.into_inner()) = Some(State {
        defs: parse_defs(BUNDLED.iter().copied()),
        depth: Depth::True,
        choice,
    });
    apply_current();
}

/// Every theme of `texts`, first one of a name wins.
fn parse_defs<'a>(texts: impl IntoIterator<Item = &'a str>) -> Vec<ThemeDef> {
    let mut out: Vec<ThemeDef> = Vec::new();
    for text in texts {
        let Ok(v) = serde_json::from_str::<Value>(text) else {
            continue;
        };
        let Some(themes) = v.get("themes").and_then(Value::as_array) else {
            continue;
        };
        for t in themes {
            let Some(name) = t.get("name").and_then(Value::as_str).map(str::trim) else {
                continue;
            };
            if name.is_empty() || out.iter().any(|d| d.name == name) {
                continue;
            }
            out.push(ThemeDef {
                name: name.to_string(),
                dark: t.get("mode").and_then(Value::as_str) == Some("dark"),
                colors: t.get("colors").cloned().unwrap_or(Value::Null),
                highlight: t.get("highlight").cloned().unwrap_or(Value::Null),
            });
        }
    }
    out
}

/// The user's files in `dir` first (they win), then the bundled themes.
fn load_defs(dir: Option<&Path>) -> Vec<ThemeDef> {
    let mut texts: Vec<String> = Vec::new();
    if let Some(dir) = dir {
        let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_file() && p.extension().is_some_and(|e| e == "json"))
            .collect();
        files.sort();
        texts.extend(files.iter().filter_map(|f| std::fs::read_to_string(f).ok()));
    }
    parse_defs(
        texts
            .iter()
            .map(String::as_str)
            .chain(BUNDLED.iter().copied()),
    )
}

fn find<'a>(defs: &'a [ThemeDef], name: &str) -> Option<&'a ThemeDef> {
    defs.iter().find(|d| d.name == name)
}

// ------------------------------------------------------------- the choice

fn prefs_path() -> Option<PathBuf> {
    config_dir().map(|d| d.join("yama.json"))
}

fn saved_choice() -> Choice {
    prefs_path()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .and_then(|v| v.get("theme").and_then(Value::as_str).map(Choice::parse))
        .unwrap_or(Choice::Fuji)
}

/// Writes the choice into `yama.json`, keeping any other keys.
fn save_choice(choice: &Choice) -> std::io::Result<()> {
    let path = prefs_path().ok_or_else(|| std::io::Error::other("no config folder"))?;
    let mut v = std::fs::read_to_string(&path)
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .filter(Value::is_object)
        .unwrap_or_else(|| Value::Object(Default::default()));
    v["theme"] = Value::String(choice.key().to_string());
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("json.tmp");
    std::fs::write(
        &tmp,
        serde_json::to_vec_pretty(&v).map_err(std::io::Error::other)?,
    )?;
    std::fs::rename(&tmp, &path)
}

/// The Fuji app's light / dark setting and theme picks.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
struct FujiPick {
    /// `light`, `dark` or `system`.
    appearance: String,
    light: String,
    dark: String,
}

fn read_fuji_pick(state_json: &str) -> FujiPick {
    let v: Value = serde_json::from_str(state_json).unwrap_or(Value::Null);
    let s = |v: &Value| v.as_str().unwrap_or_default().trim().to_string();
    let general = &v["ui"]["general"];
    FujiPick {
        appearance: s(&v["theme"]),
        light: s(&general["light_theme"]),
        dark: s(&general["dark_theme"]),
    }
}

/// The theme the Fuji app shows for `pick` (its rules: an empty, missing or
/// wrong-mode pick means Fuji's own).
fn resolve_fuji<'a>(
    defs: &'a [ThemeDef],
    pick: &FujiPick,
    os_dark: impl FnOnce() -> bool,
) -> Option<&'a ThemeDef> {
    let dark = match pick.appearance.as_str() {
        "light" => false,
        "dark" => true,
        _ => os_dark(),
    };
    let name = if dark { &pick.dark } else { &pick.light };
    find(defs, name)
        .filter(|d| d.dark == dark)
        .or_else(|| find(defs, if dark { FUJI_DARK } else { FUJI_LIGHT }))
}

fn fuji_theme(defs: &[ThemeDef]) -> Option<&ThemeDef> {
    let pick = config_dir()
        .and_then(|d| std::fs::read_to_string(d.join("state.json")).ok())
        .map(|t| read_fuji_pick(&t))
        .unwrap_or_default();
    resolve_fuji(defs, &pick, os_is_dark)
}

/// The palette for `choice`.
fn palette_for(st: &State, choice: &Choice) -> (Palette, Option<String>) {
    let def = match choice {
        Choice::Terminal => None,
        Choice::Fuji => fuji_theme(&st.defs),
        Choice::Named(n) => find(&st.defs, n),
    };
    match def {
        Some(d) => (palette(d, st.depth), Some(d.name.clone())),
        None => (Palette::terminal(), None),
    }
}

fn apply_current() {
    let p = with_state(|st| palette_for(st, &st.choice.clone()).0);
    if let Some(p) = p {
        theme::set(p);
    }
}

/// After the terminal regains focus: the Fuji app's theme may have changed.
pub fn refresh() {
    if with_state(|st| st.choice == Choice::Fuji).unwrap_or(false) {
        apply_current();
    }
}

/// One row of the theme picker.
#[derive(Debug, Clone)]
pub struct Entry {
    pub choice: Choice,
    pub label: String,
    /// `light` / `dark` / what "Follow Fuji" shows now.
    pub note: String,
    pub palette: Palette,
}

/// The picker rows: Follow Fuji, the terminal's colours, then every theme
/// (Fuji's two first, then by name). Index of the current choice.
pub fn entries() -> (Vec<Entry>, usize) {
    with_state(|st| {
        let mut out = Vec::new();
        let (p, name) = palette_for(st, &Choice::Fuji);
        out.push(Entry {
            choice: Choice::Fuji,
            label: "Follow Fuji".into(),
            note: name.unwrap_or_default(),
            palette: p,
        });
        out.push(Entry {
            choice: Choice::Terminal,
            label: "Terminal colours".into(),
            note: String::new(),
            palette: Palette::terminal(),
        });
        let mut defs: Vec<&ThemeDef> = st.defs.iter().collect();
        defs.sort_by_key(|d| {
            let rank = match d.name.as_str() {
                FUJI_DARK => 0,
                FUJI_LIGHT => 1,
                _ => 2,
            };
            (rank, d.name.to_lowercase())
        });
        for d in defs {
            out.push(Entry {
                choice: Choice::Named(d.name.clone()),
                label: d.name.clone(),
                note: if d.dark { "dark" } else { "light" }.into(),
                palette: palette(d, st.depth),
            });
        }
        let at = out.iter().position(|e| e.choice == st.choice).unwrap_or(0);
        (out, at)
    })
    .unwrap_or_default()
}

/// The current choice.
pub fn current() -> Choice {
    with_state(|st| st.choice.clone()).unwrap_or(Choice::Terminal)
}

/// Shows `choice` without saving it (picker preview, or putting the
/// previous one back).
pub fn preview(choice: &Choice) {
    if let Some(p) = with_state(|st| palette_for(st, choice).0) {
        theme::set(p);
    }
}

/// Makes `choice` current and saves it for the next run.
pub fn choose(choice: Choice) -> std::io::Result<()> {
    with_state(|st| st.choice = choice.clone());
    apply_current();
    save_choice(&choice)
}

// ------------------------------------------------------------ OS appearance

/// Runs a short command, giving up after half a second.
fn quick(cmd: &str, args: &[&str]) -> Option<String> {
    let (tx, rx) = std::sync::mpsc::channel();
    let cmd = cmd.to_string();
    let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
    std::thread::spawn(move || {
        let out = std::process::Command::new(cmd)
            .args(args)
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .output();
        let _ = tx.send(out);
    });
    let out = rx.recv_timeout(Duration::from_millis(500)).ok()?.ok()?;
    Some(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Whether the OS is in dark mode (what Fuji's "System" follows). Unknown:
/// the terminal's background from `COLORFGBG`, else dark.
fn os_is_dark() -> bool {
    os_appearance().unwrap_or_else(|| colorfgbg_dark().unwrap_or(true))
}

fn os_appearance() -> Option<bool> {
    if cfg!(target_os = "macos") {
        // Prints "Dark" in dark mode; fails (no key) in light mode.
        let out = quick("defaults", &["read", "-g", "AppleInterfaceStyle"]);
        return Some(out.is_some_and(|s| s.trim().eq_ignore_ascii_case("dark")));
    }
    if cfg!(windows) {
        let out = quick(
            "reg",
            &[
                "query",
                r"HKCU\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize",
                "/v",
                "AppsUseLightTheme",
            ],
        )?;
        if out.contains("0x0") {
            return Some(true);
        }
        if out.contains("0x1") {
            return Some(false);
        }
        return None;
    }
    let out = quick(
        "gsettings",
        &["get", "org.gnome.desktop.interface", "color-scheme"],
    )?;
    if out.contains("prefer-dark") {
        Some(true)
    } else if out.contains("prefer-light") || out.contains("default") {
        Some(false)
    } else {
        None
    }
}

/// `COLORFGBG=15;0`: the last number is the background's ANSI index.
fn colorfgbg_dark() -> Option<bool> {
    let v = std::env::var("COLORFGBG").ok()?;
    let bg: u8 = v.rsplit(';').next()?.trim().parse().ok()?;
    Some(!matches!(bg, 7 | 15))
}

// ---------------------------------------------------------------- colours

#[derive(Debug, Clone, Copy, PartialEq)]
struct Rgba {
    r: f32,
    g: f32,
    b: f32,
    a: f32,
}

type Rgb = [u8; 3];

fn parse_hex(s: &str) -> Option<Rgba> {
    let h = s.trim().strip_prefix('#')?;
    if !(h.len() == 6 || h.len() == 8) || !h.is_ascii() {
        return None;
    }
    let byte = |i: usize| u8::from_str_radix(&h[i..i + 2], 16).ok();
    Some(Rgba {
        r: byte(0)? as f32,
        g: byte(2)? as f32,
        b: byte(4)? as f32,
        a: if h.len() == 8 {
            byte(6)? as f32 / 255.0
        } else {
            1.0
        },
    })
}

fn hex(v: u32) -> Rgb {
    [(v >> 16) as u8, (v >> 8) as u8, v as u8]
}

/// `c` painted over `under`.
fn over(c: Rgba, under: Rgb) -> Rgb {
    let mix = |top: f32, bottom: u8| (top * c.a + bottom as f32 * (1.0 - c.a)).round() as u8;
    [mix(c.r, under[0]), mix(c.g, under[1]), mix(c.b, under[2])]
}

/// `t` of the way from `a` to `b`.
fn mix(a: Rgb, b: Rgb, t: f32) -> Rgb {
    let m = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    [m(a[0], b[0]), m(a[1], b[1]), m(a[2], b[2])]
}

/// Squared distance, weighted for the eye ("redmean").
fn dist(a: Rgb, b: Rgb) -> f32 {
    let rm = (a[0] as f32 + b[0] as f32) / 2.0;
    let dr = a[0] as f32 - b[0] as f32;
    let dg = a[1] as f32 - b[1] as f32;
    let db = a[2] as f32 - b[2] as f32;
    (2.0 + rm / 256.0) * dr * dr + 4.0 * dg * dg + (2.0 + (255.0 - rm) / 256.0) * db * db
}

const CUBE: [u8; 6] = [0, 95, 135, 175, 215, 255];

/// The xterm 256-colour entry nearest `c` (the 6×6×6 cube and the grey
/// ramp; never 0–15, which terminal themes change).
fn ansi256(c: Rgb) -> u8 {
    let nearest = |v: u8| {
        (0..6)
            .min_by_key(|&i| (CUBE[i] as i32 - v as i32).abs())
            .unwrap_or(0)
    };
    let (ri, gi, bi) = (nearest(c[0]), nearest(c[1]), nearest(c[2]));
    let cube = [CUBE[ri], CUBE[gi], CUBE[bi]];
    let cube_index = 16 + 36 * ri + 6 * gi + bi;
    let avg = (c[0] as u32 + c[1] as u32 + c[2] as u32) / 3;
    let gi = ((avg as i32 - 8).max(0) / 10).min(23) as u8;
    let grey_v = 8 + 10 * gi;
    let grey = [grey_v; 3];
    if dist(grey, c) < dist(cube, c) {
        232 + gi
    } else {
        cube_index as u8
    }
}

fn ansi256_rgb(i: u8) -> Rgb {
    if i >= 232 {
        [8 + 10 * (i - 232); 3]
    } else {
        let i = i - 16;
        [
            CUBE[(i / 36) as usize],
            CUBE[(i / 6 % 6) as usize],
            CUBE[(i % 6) as usize],
        ]
    }
}

fn to_color(c: Rgb, depth: Depth) -> Color {
    match depth {
        Depth::True => Color::Rgb(c[0], c[1], c[2]),
        Depth::Ansi256 => Color::Indexed(ansi256(c)),
    }
}

/// `c`, moved toward `toward` until it shows as a different colour from
/// `bg` at this depth (a faint tint can round to the background in 256
/// colours).
fn distinct(c: Rgb, bg: Rgb, toward: Rgb, depth: Depth) -> Rgb {
    let same = |x: Rgb| to_color(x, depth) == to_color(bg, depth);
    let mut out = c;
    let mut t = 0.0;
    while same(out) && t < 0.6 {
        t += 0.06;
        out = mix(c, toward, t);
    }
    if depth == Depth::Ansi256 {
        // Snap so the caller's colour is exactly what the terminal shows.
        out = ansi256_rgb(ansi256(out));
    }
    out
}

/// Git-state colours and graph lanes of the Fuji app (`crates/app/src/theme.rs`),
/// light then dark: added, removed, conflict, modified, renamed.
const STATE_LIGHT: [u32; 5] = [0x1f6fd1, 0xc85a00, 0xa8329e, 0x9a7400, 0x00796b];
const STATE_DARK: [u32; 5] = [0x5aa9ff, 0xf29b4b, 0xe07ad8, 0xe3c35a, 0x4fd1c0];
const LANES_LIGHT: [u32; 8] = [
    0x0072b2, 0xd55e00, 0x7b4fb0, 0xb59400, 0x00897b, 0xc2508e, 0x8c5a3c, 0x6b6b6b,
];
const LANES_DARK: [u32; 8] = [
    0x56b4e9, 0xf0a040, 0xb48ee6, 0xf0e442, 0x3cc6b4, 0xe58bc4, 0xc49a78, 0xa8a8a8,
];

/// A theme's palette at `depth`.
pub fn palette(d: &ThemeDef, depth: Depth) -> Palette {
    let bg = d
        .color("background")
        .map(|c| over(c, [0, 0, 0]))
        .unwrap_or(hex(if d.dark { 0x111a24 } else { 0xfdfdfc }));
    let fg = d
        .color("foreground")
        .map(|c| over(c, bg))
        .unwrap_or(hex(if d.dark { 0xe4e7eb } else { 0x17283b }));
    let get = |key: &str| d.color(key).map(|c| over(c, bg));
    let dim = get("muted.foreground").unwrap_or_else(|| mix(fg, bg, 0.4));
    let faint = d
        .highlight("editor.line_number")
        .map(|c| over(c, bg))
        .unwrap_or_else(|| mix(fg, bg, 0.6));
    let accent = get("primary.background")
        .or_else(|| get("ring"))
        .unwrap_or_else(|| hex(if d.dark { 0x5aa9ff } else { 0x1f6fd1 }));
    let accent_fg = get("primary.foreground").unwrap_or(bg);
    // A hair darker / lighter than the app's: a box-drawing line is thinner
    // than a pixel border.
    let border = get("border")
        .map(|b| mix(b, fg, 0.15))
        .unwrap_or_else(|| mix(bg, fg, 0.25));
    let cursor = get("list.active.background").unwrap_or_else(|| mix(bg, accent, 0.25));
    let selected = get("selection.background").unwrap_or_else(|| mix(bg, accent, 0.35));

    let cursor = distinct(cursor, bg, accent, depth);
    let unfocused = distinct(mix(bg, cursor, 0.5), bg, fg, depth);
    let selected = distinct(selected, bg, accent, depth);
    let border = distinct(border, bg, fg, depth);

    let (state, lanes) = if d.dark {
        (STATE_DARK, LANES_DARK)
    } else {
        (STATE_LIGHT, LANES_LIGHT)
    };
    let col = |c: Rgb| to_color(c, depth);
    let st = |i: usize| col(hex(state[i]));
    Palette {
        bg: Some(col(bg)),
        fg: Some(col(fg)),
        dim: col(dim),
        faint: col(faint),
        accent: col(accent),
        border: col(border),
        border_focused: col(accent),
        cursor_bg: col(cursor),
        cursor_unfocused_bg: col(unfocused),
        selected_bg: col(selected),
        tab_bg: col(accent),
        tab_fg: col(accent_fg),
        added: st(0),
        removed: st(1),
        conflict: st(2),
        modified: st(3),
        renamed: st(4),
        lanes: lanes.map(|v| col(hex(v))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bundled() -> Vec<ThemeDef> {
        parse_defs(BUNDLED.iter().copied())
    }

    #[test]
    fn every_bundled_theme_loads() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../app/assets/themes");
        let files = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
            .count();
        // fuji-theme.json plus every file in assets/themes.
        assert_eq!(
            BUNDLED.len(),
            files + 1,
            "add the new theme file to BUNDLED"
        );
        let defs = bundled();
        assert!(defs.len() >= 14, "{}", defs.len());
        for name in [FUJI_LIGHT, FUJI_DARK, "Nord", "Solarized Light"] {
            assert!(find(&defs, name).is_some(), "{name}");
        }
        assert!(find(&defs, FUJI_DARK).unwrap().dark);
        assert!(!find(&defs, FUJI_LIGHT).unwrap().dark);
    }

    #[test]
    fn user_file_wins_and_bad_files_are_skipped() {
        let user =
            r##"{"themes":[{"name":"Nord","mode":"light","colors":{"background":"#ffffff"}}]}"##;
        let defs = parse_defs(
            [user, "not json", "{}"]
                .into_iter()
                .chain(BUNDLED.iter().copied()),
        );
        let nord = find(&defs, "Nord").unwrap();
        assert!(!nord.dark);
        assert_eq!(defs.iter().filter(|d| d.name == "Nord").count(), 1);
    }

    #[test]
    fn hex_parsing_and_alpha() {
        assert_eq!(parse_hex("white"), None);
        assert_eq!(parse_hex("#12345"), None);
        let c = parse_hex("#ff000080").unwrap();
        assert_eq!(over(c, [0, 0, 255]), [128, 0, 127]);
        assert_eq!(over(parse_hex("#102030").unwrap(), [0; 3]), [16, 32, 48]);
    }

    #[test]
    fn ansi256_picks_nearest() {
        assert_eq!(ansi256([0, 0, 0]), 16);
        assert_eq!(ansi256([255, 255, 255]), 231);
        assert_eq!(ansi256([0x5f, 0x87, 0xff]), 69);
        assert_eq!(ansi256([0x30, 0x30, 0x30]), 236);
        for i in 16..=255u8 {
            assert_eq!(ansi256(ansi256_rgb(i)), i, "{i}");
        }
    }

    #[test]
    fn cursor_and_selection_stay_visible_in_256_colours() {
        for d in bundled() {
            for depth in [Depth::True, Depth::Ansi256] {
                let p = palette(&d, depth);
                let bg = p.bg.unwrap();
                for (what, c) in [
                    ("cursor", p.cursor_bg),
                    ("unfocused cursor", p.cursor_unfocused_bg),
                    ("selection", p.selected_bg),
                    ("border", p.border),
                ] {
                    assert_ne!(c, bg, "{} {what} {depth:?}", d.name);
                }
                assert_ne!(p.fg, p.bg, "{}", d.name);
            }
        }
    }

    #[test]
    fn git_state_colours_are_fujis_whatever_the_theme() {
        let defs = bundled();
        let nord = palette(find(&defs, "Nord").unwrap(), Depth::True);
        let gh = palette(find(&defs, "GitHub Light").unwrap(), Depth::True);
        assert_eq!(nord.added, Color::Rgb(0x5a, 0xa9, 0xff));
        assert_eq!(nord.removed, Color::Rgb(0xf2, 0x9b, 0x4b));
        assert_eq!(gh.added, Color::Rgb(0x1f, 0x6f, 0xd1));
        assert_eq!(nord.bg, Some(Color::Rgb(0x2e, 0x34, 0x40)));
    }

    #[test]
    fn follows_the_fuji_app() {
        let defs = bundled();
        let state = r#"{"theme":"dark","ui":{"general":{"light_theme":"","dark_theme":"Nord"}}}"#;
        let pick = read_fuji_pick(state);
        assert_eq!(resolve_fuji(&defs, &pick, || false).unwrap().name, "Nord");

        // System follows the OS; an empty pick is Fuji's own.
        let pick = read_fuji_pick(r#"{"theme":"system","ui":{"general":{"dark_theme":"Nord"}}}"#);
        assert_eq!(
            resolve_fuji(&defs, &pick, || false).unwrap().name,
            FUJI_LIGHT
        );
        assert_eq!(resolve_fuji(&defs, &pick, || true).unwrap().name, "Nord");

        // A missing file, a deleted theme or a wrong-mode pick: Fuji's.
        let pick = read_fuji_pick("");
        assert_eq!(resolve_fuji(&defs, &pick, || true).unwrap().name, FUJI_DARK);
        let pick = read_fuji_pick(r#"{"theme":"light","ui":{"general":{"light_theme":"Nord"}}}"#);
        assert_eq!(
            resolve_fuji(&defs, &pick, || true).unwrap().name,
            FUJI_LIGHT
        );
    }

    #[test]
    fn choice_round_trip() {
        for c in [Choice::Fuji, Choice::Terminal, Choice::Named("Nord".into())] {
            assert_eq!(Choice::parse(c.key()), c);
        }
        assert_eq!(Choice::parse(""), Choice::Fuji);
    }
}
