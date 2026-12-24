//! Small shared building blocks so every pane looks the same.
//!
//! Keep these dumb: they only lay out what they are given. Pane modules
//! own their behaviour.
#![allow(dead_code)]

use gpui_kit::component::{ActiveTheme as _, Icon, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{App, Div, IntoElement, ParentElement as _, SharedString, Styled as _, div, px};

use crate::icons::IconName;
use crate::theme;

/// A centred empty state: a large muted icon, a title and an optional hint.
/// Use wherever a pane has nothing to show ("Select a file…"). With Pixel
/// style on, the icon sits on a small dithered scene (see `pixel`).
pub fn empty_state(
    icon: IconName,
    title: impl Into<SharedString>,
    hint: Option<SharedString>,
    cx: &App,
) -> Div {
    let art = crate::pixel::art_on(cx);
    empty_state_with(icon, title.into(), hint, art, cx)
}

/// [`empty_state`] that never shows pixel art, for places too small for it.
pub fn empty_state_plain(
    icon: IconName,
    title: impl Into<SharedString>,
    hint: Option<SharedString>,
    cx: &App,
) -> Div {
    empty_state_with(icon, title.into(), hint, false, cx)
}

fn empty_state_with(
    icon: IconName,
    title: SharedString,
    hint: Option<SharedString>,
    art: bool,
    cx: &App,
) -> Div {
    let muted = cx.theme().muted_foreground;
    let badge = if art {
        // The scene with the icon on a square tile at its foot.
        div()
            .relative()
            .flex_none()
            .w(px(112.))
            .h(px(58.))
            .child(crate::pixel::art(
                56,
                24,
                2.,
                crate::pixel::seed_of(&title),
                cx,
            ))
            .child(
                div()
                    .absolute()
                    .bottom_0()
                    .left(px(42.))
                    .size(px(28.))
                    .bg(cx.theme().background)
                    .border_1()
                    .border_color(crate::theme::hairline(cx))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(Icon::new(icon).size(px(16.)).text_color(muted)),
            )
    } else {
        div()
            .size(px(44.))
            .rounded_full()
            .bg(cx.theme().muted)
            .flex()
            .items_center()
            .justify_center()
            .child(Icon::new(icon).size(px(22.)).text_color(muted))
    };
    v_flex()
        .size_full()
        .items_center()
        .justify_center()
        .gap_2()
        .p_6()
        .child(badge)
        .child(
            div()
                .text_sm()
                .font_weight(gpui_kit::FontWeight::MEDIUM)
                .text_color(cx.theme().foreground)
                .child(title),
        )
        .when_some(hint, |el, hint| {
            el.child(
                div()
                    .text_xs()
                    .text_color(muted)
                    .max_w(px(280.))
                    .text_center()
                    .child(hint),
            )
        })
}

/// A pane header strip of height [`theme::HEADER_H`]: title on the left,
/// anything else (counts, buttons) appended by the caller with `.child`.
pub fn pane_header(title: impl Into<SharedString>, cx: &App) -> Div {
    h_flex()
        .h(theme::HEADER_H)
        .flex_none()
        .px(theme::PAD_X)
        .gap_2()
        .items_center()
        .border_b_1()
        .border_color(theme::hairline(cx))
        .child(
            div()
                .text_sm()
                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                .text_color(cx.theme().foreground)
                .child(title.into()),
        )
}

/// A small rounded count / label chip in muted colours.
pub fn chip(text: impl Into<SharedString>, cx: &App) -> Div {
    div()
        .px_1p5()
        .rounded(theme::CHIP_RADIUS)
        .bg(theme::surface_raised(cx))
        .text_xs()
        .text_color(cx.theme().muted_foreground)
        .child(SharedString::from(keys(&text.into())))
}

/// A shortcut written the macOS way (`⌘P`, `⇧⌘↩`, `⌥↑`) as this platform
/// writes it: unchanged on macOS, `Ctrl+P`, `Ctrl+Shift+Enter`, `Alt+Up`
/// elsewhere (⌘ is Ctrl there). Glyphs anywhere in a sentence are
/// rewritten; a lone `⌥` becomes `Alt`.
pub fn keys(text: &str) -> String {
    if cfg!(target_os = "macos") {
        text.to_string()
    } else {
        keys_off_mac(text)
    }
}

fn keys_off_mac(text: &str) -> String {
    let modifier = |c: char| matches!(c, '⌃' | '⌥' | '⇧' | '⌘');
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if !modifier(c) {
            out.push(c);
            continue;
        }
        let (mut ctrl, mut alt, mut shift) = (false, false, false);
        let mut m = Some(c);
        while let Some(c) = m {
            match c {
                '⌃' | '⌘' => ctrl = true,
                '⌥' => alt = true,
                _ => shift = true,
            }
            m = chars.next_if(|&c| modifier(c));
        }
        let mut parts: Vec<&str> = Vec::new();
        if ctrl {
            parts.push("Ctrl");
        }
        if alt {
            parts.push("Alt");
        }
        if shift {
            parts.push("Shift");
        }
        let key = chars.next_if(|c| !c.is_whitespace() && !matches!(c, ')' | ',' | '.' | '/'));
        let mut name = String::new();
        if let Some(k) = key {
            match k {
                '↩' => name.push_str("Enter"),
                '↑' => name.push_str("Up"),
                '↓' => name.push_str("Down"),
                '←' => name.push_str("Left"),
                '→' => name.push_str("Right"),
                '⌫' => name.push_str("Backspace"),
                k => name.extend(k.to_uppercase()),
            }
            parts.push(&name);
        }
        out.push_str(&parts.join("+"));
    }
    out
}

/// A key binding written with `secondary-` (⌘ on macOS, Ctrl elsewhere) in
/// the form `KeyBinding::new` parses: `cmd-` on macOS, `ctrl-` elsewhere.
/// `KeyBinding::new` itself rejects `secondary-`. Bindings are made once at
/// start-up, so the rewritten string is leaked.
pub fn sk(keys: &'static str) -> &'static str {
    if !keys.contains("secondary-") {
        return keys;
    }
    let with = if cfg!(target_os = "macos") {
        "cmd-"
    } else {
        "ctrl-"
    };
    Box::leak(keys.replace("secondary-", with).into_boxed_str())
}

/// Whether ⌘ (macOS) or Ctrl (elsewhere) is held: the modifier of app
/// shortcuts, for key handlers that match keys themselves.
pub fn secondary_held(m: &gpui_kit::Modifiers) -> bool {
    if cfg!(target_os = "macos") {
        m.platform
    } else {
        m.control
    }
}

/// A keyboard shortcut hint, e.g. `kbd("⌘P", cx)`, written the way this
/// platform writes it ([`keys`]).
pub fn kbd(text: impl Into<SharedString>, cx: &App) -> impl IntoElement {
    div()
        .px_1()
        .rounded(px(3.))
        .border_1()
        .border_color(theme::hairline(cx))
        .bg(theme::surface_raised(cx))
        .text_xs()
        .font_family(cx.theme().mono_font_family.clone())
        .text_color(cx.theme().muted_foreground)
        .child(keys(&text.into()))
}

/// App shell: the recessed track of a segmented control. Add
/// [`shell_segment`]s as children.
pub fn shell_segment_track(
    id: impl Into<gpui_kit::ElementId>,
    cx: &App,
) -> gpui_kit::Stateful<Div> {
    use gpui_kit::{InteractiveElement as _, StatefulInteractiveElement as _};
    h_flex()
        .id(id)
        .role(gpui_kit::Role::RadioGroup)
        .h(px(28.))
        .p(px(2.))
        .gap(px(2.))
        .items_center()
        .rounded(px(7.))
        .bg(theme::surface_raised(cx))
        .border_1()
        .border_color(theme::hairline(cx))
}

/// App shell: one segment of a segmented control (icon + label); the
/// selected one is raised on the track with an accent icon. The caller adds
/// `on_click` / `tooltip`.
pub fn shell_segment(
    id: impl Into<gpui_kit::ElementId>,
    icon: IconName,
    label: impl Into<SharedString>,
    selected: bool,
    cx: &App,
) -> gpui_kit::Stateful<Div> {
    use gpui_kit::{InteractiveElement as _, StatefulInteractiveElement as _};
    let theme = cx.theme();
    let (fg, muted, raised) = (theme.foreground, theme.muted_foreground, theme.background);
    let label: SharedString = label.into();
    h_flex()
        .id(id)
        .role(gpui_kit::Role::RadioButton)
        .aria_toggled(if selected {
            gpui_kit::Toggled::True
        } else {
            gpui_kit::Toggled::False
        })
        .aria_label(label.clone())
        .h_full()
        .px_2p5()
        .gap_1p5()
        .items_center()
        .rounded(px(5.))
        .text_sm()
        .when(selected, |d| {
            d.bg(raised)
                .shadow_xs()
                .text_color(fg)
                .font_weight(gpui_kit::FontWeight::MEDIUM)
        })
        .when(!selected, |d| {
            d.text_color(muted).hover(move |s| s.text_color(fg))
        })
        .child(Icon::new(icon).size(px(14.)).text_color(if selected {
            theme::accent(cx)
        } else {
            muted
        }))
        .child(label)
}

// ---- graph / commit / pull-request helpers (agent C) ----------------------

/// Near-black or white, whichever reads better on a solid `bg`.
pub fn graph_on_color(bg: gpui_kit::Hsla) -> gpui_kit::Hsla {
    let c = bg.to_rgb();
    let lin = |v: f32| {
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    let lum = 0.2126 * lin(c.r) + 0.7152 * lin(c.g) + 0.0722 * lin(c.b);
    if lum > 0.28 {
        gpui_kit::rgb(0x14161c).into()
    } else {
        gpui_kit::rgb(0xffffff).into()
    }
}

/// A round avatar: `initials` on a solid lane colour (`slot`, see
/// `commit_details::avatar_slot`), text picked for contrast.
pub fn graph_avatar(
    initials: impl Into<SharedString>,
    slot: usize,
    size: gpui_kit::Pixels,
    cx: &App,
) -> Div {
    let bg = theme::lane(slot, cx);
    let font = (f32::from(size) * 0.45).max(9.);
    div()
        .flex_none()
        .size(size)
        .rounded_full()
        .bg(bg)
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(font))
        .line_height(px(font + 2.))
        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
        .text_color(graph_on_color(bg))
        .child(initials.into())
}

/// The 2px accent bar on the left edge of a selected row. Put it in a
/// `.relative()` row.
pub fn graph_selection_bar(cx: &App) -> Div {
    div()
        .absolute()
        .left_0()
        .top_0()
        .bottom_0()
        .w(px(2.))
        .bg(theme::accent(cx))
}

/// A muted label / value pair for detail panes: fixed-width label column.
pub fn graph_kv_label(text: impl Into<SharedString>, cx: &App) -> Div {
    div()
        .w(px(76.))
        .flex_none()
        .text_xs()
        .text_color(cx.theme().muted_foreground)
        .child(text.into())
}

/// How a ref chip is filled: a shape cue first, colour second.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GraphChipFill {
    /// Solid lane colour: the checked-out branch, detached HEAD.
    Solid,
    /// Lane outline on a faint lane tint: other branches.
    Lane,
    /// Neutral raised chip: tags, stashes.
    Neutral,
}

/// A ref chip (branch, remote, tag, stash, HEAD): icon + name, 20px high.
/// `lane` is the colour of the commit's graph lane.
pub fn graph_ref_chip(
    icon: IconName,
    name: impl Into<SharedString>,
    lane: gpui_kit::Hsla,
    fill: GraphChipFill,
    dashed: bool,
    cx: &App,
) -> Div {
    let theme = cx.theme();
    let (bg, border, text, icon_color) = match fill {
        GraphChipFill::Solid => {
            let on = graph_on_color(lane);
            (lane, lane, on, on)
        }
        GraphChipFill::Lane => (
            lane.opacity(0.12),
            lane.opacity(0.85),
            theme.foreground,
            lane,
        ),
        GraphChipFill::Neutral => (
            theme::surface_raised(cx),
            theme::hairline(cx),
            theme.foreground,
            theme.muted_foreground,
        ),
    };
    h_flex()
        .flex_none()
        .max_w(px(220.))
        .h(px(20.))
        .px_1p5()
        .gap_1()
        .items_center()
        .rounded(px(5.))
        .border_1()
        .border_color(border)
        .when(dashed, |d| d.border_dashed())
        .bg(bg)
        .text_xs()
        .text_color(text)
        .when(fill == GraphChipFill::Solid, |d| {
            d.font_weight(gpui_kit::FontWeight::SEMIBOLD)
        })
        .child(
            Icon::new(icon)
                .size(px(12.))
                .flex_none()
                .text_color(icon_color),
        )
        .child(div().min_w_0().truncate().child(name.into()))
}

/// A measured size, shared between a view and the [`measure`] canvas.
pub type Measured = std::rc::Rc<std::cell::Cell<(f32, f32)>>;

/// An invisible layer over its (relative) parent that records the parent's
/// size into `cell` and re-renders `view` when it changes, so a view can lay
/// itself out for the room it has (one frame late, like a resize).
pub fn measure<V: 'static>(
    cell: &Measured,
    view: gpui_kit::WeakEntity<V>,
) -> impl IntoElement {
    let cell = cell.clone();
    gpui_kit::canvas(
        move |bounds, _, cx| {
            let size = (f32::from(bounds.size.width), f32::from(bounds.size.height));
            let (w, h) = cell.get();
            if (w - size.0).abs() > 0.5 || (h - size.1).abs() > 0.5 {
                cell.set(size);
                // Drawing ignores notifications: re-render once this frame
                // is done.
                cx.defer(move |cx| {
                    view.update(cx, |_, cx| cx.notify()).ok();
                });
            }
        },
        |_, _, _, _| {},
    )
    .absolute()
    .inset_0()
}

#[cfg(test)]
mod key_label_tests {
    use super::keys_off_mac;

    #[test]
    fn mac_glyphs_become_words() {
        assert_eq!(keys_off_mac("⌘Z"), "Ctrl+Z");
        assert_eq!(keys_off_mac("Back   ⇧⌘↩  or  Esc"), "Back   Ctrl+Shift+Enter  or  Esc");
        assert_eq!(keys_off_mac("Create (⌘⌥N)"), "Create (Ctrl+Alt+N)");
        assert_eq!(keys_off_mac("[  or  ⌥↑"), "[  or  Alt+Up");
        assert_eq!(keys_off_mac("Zoom (⌘= / ⌘-)"), "Zoom (Ctrl+= / Ctrl+-)");
        assert_eq!(keys_off_mac("⌥ sends Esc"), "Alt sends Esc");
        assert_eq!(keys_off_mac("no keys"), "no keys");
    }
}
