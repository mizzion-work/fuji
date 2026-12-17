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
