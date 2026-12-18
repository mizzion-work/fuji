//! How the panes of a repository window sit together (Settings ▸ General ▸
//! Panes):
//!
//! * **Attached** (default): the sheet style — panes touch, a hairline
//!   between them.
//! * **Islands**: each pane is its own rounded card with a small gap around
//!   it, floating on the window's chrome colour.
//!
//! Owners wrap each pane's content with [`pane`] and their resizable groups
//! with [`group`]; both do nothing in Attached. The canvas behind the cards
//! is [`canvas`] with [`frame`]'s padding.

use std::rc::Rc;

use gpui_kit::base::{ResizablePanelGroup, ResizeHandleRenderer, ResizeHandleState};
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, Axis, Div, Hsla, IntoElement, ParentElement as _, Pixels, Styled as _, div, px,
};

use crate::state::PaneStylePref;

/// Space between two islands (and between an island and the window edge).
pub const GAP: Pixels = px(6.);
/// Corner radius of an island.
pub const RADIUS: Pixels = px(8.);

/// The current preference.
pub fn style(cx: &App) -> PaneStylePref {
    crate::state::ui_prefs(cx).general.pane_style
}

/// Islands are on.
pub fn islands(cx: &App) -> bool {
    style(cx) == PaneStylePref::Islands
}

/// What the islands float on: the toolbar's colour, so the window chrome
/// and the gaps read as one surface.
pub fn canvas(cx: &App) -> Hsla {
    crate::theme::surface_chrome(cx)
}

/// The area that holds the panes: the canvas with half a gap of padding
/// (each pane adds the other half), or the element as it is in Attached.
pub fn frame(el: Div, cx: &App) -> Div {
    if islands(cx) {
        el.bg(canvas(cx)).p(GAP / 2.)
    } else {
        el
    }
}

/// One pane's content: as it is in Attached; in Islands inside a rounded,
/// bordered card with half a gap around it.
pub fn pane(content: impl IntoElement, cx: &App) -> AnyElement {
    if !islands(cx) {
        return content.into_any_element();
    }
    island(content, cx).into_any_element()
}

/// The toolbar row: in Attached the chrome strip with a hairline under it;
/// in Islands a rounded card of its own, a gap from the window edges, whose
/// space below meets the panes' frame so the gap matches the one between
/// panes. The card's inner padding gives back the gap and the border, so the
/// buttons have the same room in both styles (and the toolbar compacts at
/// the same widths).
pub fn toolbar(row: Div, cx: &App) -> Div {
    if islands(cx) {
        let square = crate::pixel::square(cx);
        div()
            .flex_none()
            .w_full()
            .bg(canvas(cx))
            .pt(GAP)
            .px(GAP)
            .child(
                row.px(crate::theme::PAD_X - GAP - px(1.))
                    .when(!square, |d| d.rounded(RADIUS))
                    .border_1()
                    .border_color(crate::theme::hairline(cx))
                    .bg(cx.theme().background),
            )
    } else {
        row.bg(canvas(cx))
            .border_b_1()
            .border_color(crate::theme::hairline(cx))
    }
}

/// [`pane`]'s card, whatever the preference (the settings preview).
pub fn island(content: impl IntoElement, cx: &App) -> Div {
    div().size_full().p(GAP / 2.).child(card(content, cx))
}

/// The rounded card itself; square with Pixel style ▸ Full.
fn card(content: impl IntoElement, cx: &App) -> Div {
    let square = crate::pixel::square(cx);
    div()
        .relative()
        .size_full()
        .when(!square, |d| d.rounded(RADIUS))
        .border_1()
        .border_color(crate::theme::hairline(cx))
        .bg(cx.theme().background)
        .overflow_hidden()
        .child(content)
        .when(!square, |d| d.child(corner_cover(canvas(cx))))
}

/// GPUI clips children with a rectangle, so a pane's own background would
/// paint square into the card's corners. This ring, as wide as the radius,
/// sits just outside the card with its inner edge on the card's rounded
/// edge; the card's clip keeps only the four corner notches, painted in the
/// canvas colour. The card's border paints after its children, on top.
fn corner_cover(color: Hsla) -> Div {
    let w = RADIUS;
    div()
        .absolute()
        .top(-w)
        .left(-w)
        .right(-w)
        .bottom(-w)
        .rounded(RADIUS + w)
        .border(w)
        .border_color(color)
}

/// A resizable group: in Islands its dividers paint no hairline (the gap
/// already separates the cards) and show only the drag pill.
pub fn group(group: ResizablePanelGroup, cx: &App) -> ResizablePanelGroup {
    if islands(cx) {
        group.with_handle_appearance(island_handle())
    } else {
        group
    }
}

/// A divider with no resting line: a pill that appears under the pointer.
fn island_handle() -> ResizeHandleRenderer {
    Rc::new(|handle, _, cx| {
        let axis = handle.axis();
        let (length, opacity) = match handle.state() {
            ResizeHandleState::Idle => (px(0.), 0.),
            ResizeHandleState::Hovered => (px(20.), 0.35),
            ResizeHandleState::Pressed => (px(28.), 0.6),
            ResizeHandleState::Dragging => (px(44.), 0.9),
        };
        let thick = px(3.);
        Some(
            div()
                .flex_none()
                .flex()
                .map(|line| match axis {
                    Axis::Horizontal => line.w(px(1.)).h_full().items_center(),
                    _ => line.h(px(1.)).w_full().items_start().justify_center(),
                })
                .when(length > px(0.), |line| {
                    line.child(
                        div()
                            .flex_none()
                            .rounded_full()
                            .bg(cx.theme().muted_foreground)
                            .opacity(opacity)
                            .map(|pill| match axis {
                                Axis::Horizontal => {
                                    pill.w(thick).h(length).ml((thick - px(1.)) * -0.5)
                                }
                                _ => pill.h(thick).w(length).mt((thick - px(1.)) * -0.5),
                            }),
                    )
                })
                .into_any_element(),
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_cover_reaches_the_card_corners() {
        // The ring's outer arc (centre at RADIUS from each edge, radius
        // RADIUS + w) must reach the card's corner point, at RADIUS·√2 from
        // that centre, or a sliver of the pane shows outside the arc.
        let r = f32::from(RADIUS);
        let outer = r + r; // w = RADIUS
        assert!(outer > r * std::f32::consts::SQRT_2);
    }

    #[test]
    fn attached_is_the_default() {
        assert_eq!(
            crate::state::GeneralPrefs::default().pane_style,
            PaneStylePref::Attached
        );
    }
}
