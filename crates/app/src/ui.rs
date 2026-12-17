//! Small shared building blocks so every pane looks the same.
//!
//! Keep these dumb: they only lay out what they are given. Pane modules
//! own their behaviour.
#![allow(dead_code)]

use gpui_kit::component::{ActiveTheme as _, Icon, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, Div, IntoElement, ParentElement as _, SharedString, Styled as _, div, px,
};

use crate::icons::IconName;
use crate::theme;

/// A centred empty state: a large muted icon, a title and an optional hint.
/// Use wherever a pane has nothing to show ("Select a file…").
pub fn empty_state(
    icon: IconName,
    title: impl Into<SharedString>,
    hint: Option<SharedString>,
    cx: &App,
) -> Div {
    let muted = cx.theme().muted_foreground;
    v_flex()
        .size_full()
        .items_center()
        .justify_center()
        .gap_2()
        .p_6()
        .child(
            div()
                .size(px(44.))
                .rounded_full()
                .bg(cx.theme().muted)
                .flex()
                .items_center()
                .justify_center()
                .child(Icon::new(icon).size(px(22.)).text_color(muted)),
        )
        .child(
            div()
                .text_sm()
                .font_weight(gpui_kit::FontWeight::MEDIUM)
                .text_color(cx.theme().foreground)
                .child(title.into()),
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
        .child(text.into())
}

/// A keyboard shortcut hint, e.g. `kbd("⌘P", cx)`.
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
        .child(text.into())
}

/// App shell: the recessed track of a segmented control. Add
/// [`shell_segment`]s as children.
pub fn shell_segment_track(
    id: impl Into<gpui_kit::ElementId>,
    cx: &App,
) -> gpui_kit::Stateful<Div> {
    use gpui_kit::InteractiveElement as _;
    h_flex()
        .id(id)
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
    use gpui_kit::InteractiveElement as _;
    let theme = cx.theme();
    let (fg, muted, raised) = (theme.foreground, theme.muted_foreground, theme.background);
    h_flex()
        .id(id)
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
        .child(label.into())
}
