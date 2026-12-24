//! Quick Open (⌘P): a dialog with a fuzzy file finder over the repository.

use std::sync::Arc;

use gpui_kit::component::input::{Input, InputEvent, InputState, MoveDown, MoveUp};
use gpui_kit::component::{ActiveTheme as _, Icon, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AppContext as _, ClickEvent, Context, Entity, FontWeight, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, SharedString, StatefulInteractiveElement as _, Styled as _,
    Subscription, WeakEntity, Window, div, px,
};

use super::FilesPane;
use super::files::{file_icon, parent};
use super::fuzzy;
use crate::icons::IconName;
use crate::ui::kbd;

const MAX_ROWS: usize = 12;

/// Opens the finder over `files` (repo-relative); choosing one opens it in
/// `pane`.
pub fn show(
    pane: WeakEntity<FilesPane>,
    files: Arc<Vec<String>>,
    window: &mut Window,
    cx: &mut gpui_kit::App,
) {
    if window.has_active_dialog(cx) {
        return;
    }
    let view = cx.new(|cx| QuickOpenView::new(pane, files, window, cx));
    let input = view.read(cx).input.clone();
    input.update(cx, |s, cx| s.focus(window, cx));
    window.open_dialog(cx, move |dialog, _, _| {
        dialog
            .w(px(620.))
            .close_button(false)
            // Enter opens the file and closes this, as in the palette.
            .on_ok(|_, _, _| false)
            .child(view.clone())
    });
}

pub struct QuickOpenView {
    input: Entity<InputState>,
    files: Arc<Vec<String>>,
    matches: Vec<usize>,
    selected: usize,
    pane: WeakEntity<FilesPane>,
    _subs: Vec<Subscription>,
}

impl QuickOpenView {
    fn new(
        pane: WeakEntity<FilesPane>,
        files: Arc<Vec<String>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Go to file…"));
        let matches = fuzzy::rank("", &files, MAX_ROWS);
        let subs = vec![cx.subscribe_in(
            &input,
            window,
            |this, state, ev: &InputEvent, window, cx| match ev {
                InputEvent::Change => {
                    let q = state.read(cx).value().to_string();
                    this.matches = fuzzy::rank(&q, &this.files, MAX_ROWS);
                    this.selected = 0;
                    cx.notify();
                }
                InputEvent::PressEnter { .. } => this.choose(this.selected, window, cx),
                _ => {}
            },
        )];
        Self {
            input,
            files,
            matches,
            selected: 0,
            pane,
            _subs: subs,
        }
    }

    fn step(&mut self, delta: isize, cx: &mut Context<Self>) {
        if self.matches.is_empty() {
            return;
        }
        let n = self.matches.len() as isize;
        self.selected = ((self.selected as isize + delta).rem_euclid(n)) as usize;
        cx.notify();
    }

    fn choose(&mut self, row: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(&ix) = self.matches.get(row) else {
            return;
        };
        let path = self.files[ix].clone();
        window.close_dialog(cx);
        self.pane
            .update(cx, |p, cx| p.open(path, None, window, cx))
            .ok();
    }
}

impl Render for QuickOpenView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let rows =
            self.matches.iter().enumerate().map(|(row, &ix)| {
                let path = &self.files[ix];
                let name = path.rsplit('/').next().unwrap_or(path).to_string();
                let dir = parent(path).to_string();
                let selected = row == self.selected;
                h_flex()
                    .id(("quick-open-row", ix))
                    .h(px(30.))
                    .px_2()
                    .gap_2()
                    .rounded_md()
                    .text_sm()
                    .when(selected, |d| d.bg(theme.list_active))
                    .when(!selected, |d| d.hover(|s| s.bg(theme.list_hover)))
                    .child(
                        Icon::new(file_icon(&name))
                            .size(px(14.))
                            .text_color(if selected {
                                theme.primary
                            } else {
                                theme.muted_foreground
                            }),
                    )
                    .child(
                        div()
                            .flex_none()
                            .font_weight(FontWeight::MEDIUM)
                            .child(name),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(dir),
                    )
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        this.choose(row, window, cx)
                    }))
            });
        let empty = self.matches.is_empty();
        v_flex()
            .gap_2()
            // ↑/↓ move through the results instead of the text field's caret.
            .capture_action(cx.listener(|this, _: &MoveUp, _, cx| {
                // While an input method composes, ↑/↓ pick its candidates.
                if this.input.read(cx).is_composing() {
                    return;
                }
                this.step(-1, cx);
                cx.stop_propagation();
            }))
            .capture_action(cx.listener(|this, _: &MoveDown, _, cx| {
                if this.input.read(cx).is_composing() {
                    return;
                }
                this.step(1, cx);
                cx.stop_propagation();
            }))
            .child(
                Input::new(&self.input).aria_label("Go to file").cleanable(true).prefix(
                    Icon::new(IconName::Search)
                        .size(px(16.))
                        .text_color(theme.muted_foreground),
                ),
            )
            .child(v_flex().gap_px().children(rows))
            .when(empty, |d| {
                d.child(
                    div()
                        .p_2()
                        .text_sm()
                        .text_color(theme.muted_foreground)
                        .child(SharedString::from(if self.files.is_empty() {
                            "No files"
                        } else {
                            "No matching files"
                        })),
                )
            })
            .child(
                h_flex()
                    .pt_2()
                    .gap_3()
                    .border_t_1()
                    .border_color(crate::theme::hairline(cx))
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(h_flex().gap_1().child(kbd("↑↓", cx)).child("move"))
                    .child(h_flex().gap_1().child(kbd("↵", cx)).child("open"))
                    .child(h_flex().gap_1().child(kbd("esc", cx)).child("close")),
            )
    }
}
