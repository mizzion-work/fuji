//! Settings ▸ General ▸ Interface font / Code font.
//!
//! The choices live in `GeneralPrefs::ui_font` / `code_font` (empty = the
//! default: gpui-kit's system UI font and its platform monospace font, Menlo
//! on macOS). [`apply`] puts them on the theme's `font_family` /
//! `mono_font_family`, so every view, the terminal (unless it sets its own
//! font) and the code panes follow at once.
//!
//! GPUI panics on the first line it lays out in a family it can't find, so a
//! family is only applied after [`is_installed`] says the machine has it;
//! otherwise the default stays. Nothing is embedded: fuji uses the fonts the
//! system already has.

use std::cell::RefCell;
use std::collections::HashMap;

use gpui_kit::component::Theme;
use gpui_kit::{App, Global, SharedString, font};

/// The theme's own families, read before fuji first overrides them.
#[derive(Clone)]
struct Defaults {
    ui: SharedString,
    mono: SharedString,
}

impl Global for Defaults {}

/// What [`apply`] last put on the theme, so clearing a choice restores the
/// default and an unchanged choice touches nothing.
#[derive(Default)]
struct Applied {
    ui: Option<SharedString>,
    mono: Option<SharedString>,
}

impl Global for Applied {}

thread_local! {
    /// Answers of [`is_installed`], per family (resolving is cheap, but the
    /// terminal asks on every render).
    static INSTALLED: RefCell<HashMap<String, bool>> = RefCell::new(HashMap::new());
}

/// A family nothing installs: what it resolves to is the text system's
/// fallback for a missing family.
const MISSING_FAMILY: &str = "fuji-font-that-is-not-installed";

fn defaults(cx: &mut App) -> Defaults {
    if !cx.has_global::<Defaults>() {
        let t = Theme::global(cx);
        let d = Defaults {
            ui: t.font_family.clone(),
            mono: t.mono_font_family.clone(),
        };
        cx.set_global(d);
    }
    cx.global::<Defaults>().clone()
}

/// Whether the machine has `family`. Families starting with `.` are GPUI's
/// virtual ones (`.SystemUIFont`), which always resolve.
pub fn is_installed(family: &str, cx: &App) -> bool {
    let family = family.trim();
    if family.is_empty() {
        return false;
    }
    if family.starts_with('.') {
        return true;
    }
    if let Some(known) = INSTALLED.with_borrow(|c| c.get(family).copied()) {
        return known;
    }
    let installed = {
        let ts = cx.text_system();
        let id = ts.resolve_font(&font(family.to_string()));
        // A missing family resolves to the same fallback as one that can't
        // exist. The one exception is the fallback family itself, which is
        // installed and resolves to a font of its own name.
        id != ts.resolve_font(&font(MISSING_FAMILY))
            || ts
                .get_font_for_id(id)
                .is_some_and(|f| f.family.as_ref() == family)
    };
    INSTALLED.with_borrow_mut(|c| c.insert(family.to_string(), installed));
    installed
}

/// The family to use for a stored choice: the choice when it is set and
/// installed, else `None` (the default).
pub fn choose(choice: &str, installed: impl FnOnce(&str) -> bool) -> Option<String> {
    let c = choice.trim();
    (!c.is_empty() && installed(c)).then(|| c.to_string())
}

/// The families the Font menus list: installed, visible (no `.` names),
/// sorted case-insensitively without duplicates.
pub fn family_list(mut names: Vec<String>) -> Vec<String> {
    names.retain(|n| !n.trim().is_empty() && !n.starts_with('.'));
    names.sort_by_key(|n| n.to_lowercase());
    names.dedup();
    names
}

/// Every installed family, for the Settings menus. Asks the system (about a
/// tenth of a second on macOS), so call it when Settings opens, not per frame.
pub fn installed_families(cx: &App) -> Vec<String> {
    family_list(cx.text_system().all_font_names())
}

/// Name shown for the default of each menu.
pub fn default_ui_label(cx: &mut App) -> String {
    let d = defaults(cx).ui;
    if d.starts_with('.') {
        if cfg!(target_os = "macos") {
            "SF Pro".into()
        } else {
            "System font".into()
        }
    } else {
        d.to_string()
    }
}

/// Name shown for the default Code font (Menlo on macOS).
pub fn default_mono_label(cx: &mut App) -> String {
    defaults(cx).mono.to_string()
}

/// Puts the chosen Interface and Code fonts on the theme. Cheap when nothing
/// changed; call after every preference or theme change.
pub fn apply(cx: &mut App) {
    let d = defaults(cx);
    let g = crate::state::ui_prefs(cx).general;
    let ui = choose(&g.ui_font, |f| is_installed(f, cx)).map(SharedString::from);
    let mono = choose(&g.code_font, |f| is_installed(f, cx)).map(SharedString::from);

    let applied = cx.default_global::<Applied>();
    // With no choice, only put the default back when fuji had changed it, so
    // gpui-kit's own resolution of the system font is left alone.
    let want_ui = ui.clone().or_else(|| applied.ui.is_some().then(|| d.ui.clone()));
    let want_mono = mono
        .clone()
        .or_else(|| applied.mono.is_some().then(|| d.mono.clone()));
    applied.ui = ui;
    applied.mono = mono;

    let t = Theme::global(cx);
    let ui_change = want_ui.filter(|f| *f != t.font_family);
    let mono_change = want_mono.filter(|f| *f != t.mono_font_family);
    if ui_change.is_none() && mono_change.is_none() {
        return;
    }
    Theme::update(cx, |t| {
        if let Some(f) = ui_change {
            t.font_family = f;
        }
        if let Some(f) = mono_change {
            t.mono_font_family = f;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn choose_uses_only_installed_choices() {
        assert_eq!(choose("", |_| true), None, "empty = default");
        assert_eq!(choose("   ", |_| true), None);
        assert_eq!(choose(" Fira Code ", |_| true), Some("Fira Code".into()));
        assert_eq!(choose("Gone Mono", |_| false), None, "missing = default");
    }

    #[test]
    fn family_list_hides_virtual_and_sorts() {
        let names = vec![
            "menlo".to_string(),
            ".AppleSystemUIFont".into(),
            "Helvetica".into(),
            "".into(),
            "Helvetica".into(),
            "Arial".into(),
        ];
        assert_eq!(family_list(names), vec!["Arial", "Helvetica", "menlo"]);
    }
}
