//! Small modal dialogs shared by every pane: confirm and text prompts.
//!
//! Both are thin wrappers over gpui-component's `WindowExt::open_dialog`.
//! Callbacks run on the UI thread after the dialog closed.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{ActiveTheme as _, Icon, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, AppContext as _, Entity, FontWeight, IntoElement, ParentElement as _, Pixels,
    SharedString, Styled as _, Subscription, Window, div, px,
};

use crate::icons::IconName;

/// Width of every small dialog.
const DIALOG_W: Pixels = px(440.);

/// The button row of a dialog: Cancel, then the primary action on the
/// right (macOS order).
fn footer(primary: Button) -> impl IntoElement {
    h_flex()
        .w_full()
        .justify_end()
        .gap_2()
        .child(
            Button::new("cancel")
                .label("Cancel")
                .on_click(|_, window, cx| window.close_dialog(cx)),
        )
        .child(primary)
}

/// One text field of [`prompt`].
#[derive(Debug, Clone, Default)]
pub struct Field {
    pub label: SharedString,
    pub initial: String,
    pub placeholder: SharedString,
}

impl Field {
    pub fn new(label: impl Into<SharedString>) -> Self {
        Self {
            label: label.into(),
            ..Default::default()
        }
    }
    pub fn initial(mut self, value: impl Into<String>) -> Self {
        self.initial = value.into();
        self
    }
    pub fn placeholder(mut self, value: impl Into<SharedString>) -> Self {
        self.placeholder = value.into();
        self
    }
}

type Submit = Rc<dyn Fn(Vec<String>, &mut Window, &mut App)>;

/// Asks for one or more lines of text. `on_submit` gets the trimmed values
/// in field order; it is not called on cancel.
pub fn prompt(
    window: &mut Window,
    cx: &mut App,
    title: impl Into<SharedString>,
    fields: Vec<Field>,
    ok_label: impl Into<SharedString>,
    on_submit: impl Fn(Vec<String>, &mut Window, &mut App) + 'static,
) {
    let title: SharedString = title.into();
    let ok_label: SharedString = ok_label.into();
    let inputs: Vec<(SharedString, Entity<InputState>)> = fields
        .into_iter()
        .map(|f| {
            let state = cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(f.placeholder.clone())
                    .default_value(f.initial.clone())
            });
            (f.label, state)
        })
        .collect();
    let on_submit: Submit = Rc::new(on_submit);
    let done = Rc::new(Cell::new(false));

    let submit: Rc<dyn Fn(&mut Window, &mut App)> = {
        let inputs = inputs.clone();
        let done = done.clone();
        Rc::new(move |window: &mut Window, cx: &mut App| {
            if done.replace(true) {
                return;
            }
            let values = inputs
                .iter()
                .map(|(_, s)| s.read(cx).value().trim().to_string())
                .collect();
            window.close_dialog(cx);
            on_submit(values, window, cx);
        })
    };

    // Enter in any field submits.
    let subs: Rc<RefCell<Vec<Subscription>>> = Rc::new(RefCell::new(Vec::new()));
    for (_, state) in &inputs {
        let submit = submit.clone();
        subs.borrow_mut().push(window.subscribe(
            state,
            cx,
            move |_, ev: &InputEvent, window, cx| {
                if matches!(ev, InputEvent::PressEnter { .. }) {
                    submit(window, cx);
                }
            },
        ));
    }

    let first_focus = Cell::new(true);
    window.open_dialog(cx, move |dialog, window, cx| {
        let _keep = &subs;
        if first_focus.replace(false)
            && let Some((_, s)) = inputs.first()
        {
            s.update(cx, |s, cx| s.focus(window, cx));
        }
        let ok = submit.clone();
        let ok_key = submit.clone();
        let fg = cx.theme().foreground;
        dialog
            .title(title.clone())
            .w(DIALOG_W)
            .child(
                v_flex()
                    .pt_1()
                    .pb_2()
                    .gap_4()
                    .children(inputs.iter().map(|(label, state)| {
                        v_flex()
                            .gap_1p5()
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(fg)
                                    .child(label.clone()),
                            )
                            .child(Input::new(state).aria_label(label.clone()))
                    })),
            )
            .on_ok(move |_, window, cx| {
                ok_key(window, cx);
                false
            })
            .footer(footer(
                Button::new("ok")
                    .primary()
                    .label(ok_label.clone())
                    .on_click(move |_, window, cx| ok(window, cx)),
            ))
    });
}

/// [`confirm`] for force push, hard reset and discarding changes: runs
/// `on_ok` straight away (after the current update) when Settings ▸ General
/// ▸ "Confirm dangerous actions" is off.
pub fn confirm_dangerous(
    window: &mut Window,
    cx: &mut App,
    title: impl Into<SharedString>,
    message: impl Into<SharedString>,
    ok_label: impl Into<SharedString>,
    on_ok: impl Fn(&mut Window, &mut App) + 'static,
) {
    if crate::state::ui_prefs(cx).general.confirm_dangerous {
        confirm(window, cx, title, message, ok_label, true, on_ok);
    } else {
        window.defer(cx, move |window, cx| on_ok(window, cx));
    }
}

/// Asks "are you sure?". `danger` styles the confirm button as destructive.
pub fn confirm(
    window: &mut Window,
    cx: &mut App,
    title: impl Into<SharedString>,
    message: impl Into<SharedString>,
    ok_label: impl Into<SharedString>,
    danger: bool,
    on_ok: impl Fn(&mut Window, &mut App) + 'static,
) {
    let title: SharedString = title.into();
    let message: SharedString = message.into();
    let ok_label: SharedString = ok_label.into();
    let on_ok = Rc::new(on_ok);
    let done = Rc::new(Cell::new(false));
    window.open_dialog(cx, move |dialog, _window, cx| {
        let accept = {
            let on_ok = on_ok.clone();
            let done = done.clone();
            move |window: &mut Window, cx: &mut App| {
                if done.replace(true) {
                    return;
                }
                window.close_dialog(cx);
                on_ok(window, cx);
            }
        };
        let accept = Rc::new(accept);
        let accept_key = accept.clone();
        let ok_button = Button::new("ok").label(ok_label.clone());
        let ok_button = if danger {
            ok_button.danger()
        } else {
            ok_button.primary()
        };
        let (fg, warn) = (cx.theme().foreground, crate::theme::removed(cx));
        dialog
            .title(title.clone())
            .w(DIALOG_W)
            .child(
                h_flex()
                    .items_start()
                    .gap_3()
                    .pt_1()
                    .pb_2()
                    .when(danger, |d| {
                        d.child(
                            div()
                                .size(px(28.))
                                .flex_none()
                                .rounded_full()
                                .bg(warn.opacity(0.14))
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(
                                    Icon::new(IconName::TriangleAlert)
                                        .size(px(15.))
                                        .text_color(warn),
                                ),
                        )
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_sm()
                            .text_color(fg)
                            .line_height(gpui_kit::relative(1.45))
                            .child(message.clone()),
                    ),
            )
            .on_ok(move |_, window, cx| {
                accept_key(window, cx);
                false
            })
            .footer(footer(
                ok_button.on_click(move |_, window, cx| accept(window, cx)),
            ))
    });
}
