//! Fuji ▸ Settings… (⌘,): appearance, background fetch interval, default
//! clone directory and "Install command line tool".
//!
//! Every change applies at once (the workspace persists it in state.json);
//! Done closes the dialog. Text fields apply as you type when they hold a
//! valid value.

use std::cell::RefCell;
use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{ActiveTheme as _, Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, AppContext as _, Entity, ParentElement as _, PathPromptOptions, SharedString, Styled as _,
    Subscription, Window, div, px,
};

use crate::actions::InstallCommand;
use crate::state::{MAX_FETCH_MINUTES, ThemePref};
use crate::workspace::Workspace;

/// Parses the fetch interval field: whole minutes, 0 = off.
pub fn parse_minutes(text: &str) -> Option<u32> {
    let t = text.trim();
    let t = t.strip_suffix("min").unwrap_or(t).trim();
    t.parse::<u32>().ok().filter(|m| *m <= MAX_FETCH_MINUTES)
}

/// Human text for an interval.
pub fn interval_text(minutes: u32) -> String {
    match minutes {
        0 => "Off".into(),
        1 => "Every minute".into(),
        m => format!("Every {m} minutes"),
    }
}

/// Opens the Settings dialog for `workspace`.
pub fn open(workspace: Entity<Workspace>, window: &mut Window, cx: &mut App) {
    let (fetch, clone_dir) = {
        let ws = workspace.read(cx);
        let s = ws.settings();
        (
            s.fetch_interval_minutes,
            s.clone_dir
                .clone()
                .map(|d| d.display().to_string())
                .unwrap_or_default(),
        )
    };
    let default_clone = workspace.read(cx).settings().effective_clone_dir();
    let fetch_input = cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder("minutes, 0 = off")
            .default_value(fetch.to_string())
    });
    let clone_input = cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder(default_clone.display().to_string())
            .default_value(clone_dir)
    });
    let weak = workspace.downgrade();
    let subs: Rc<RefCell<Vec<Subscription>>> = Rc::new(RefCell::new(Vec::new()));
    {
        let w = weak.clone();
        subs.borrow_mut().push(window.subscribe(
            &fetch_input,
            cx,
            move |state, ev: &InputEvent, _, cx| {
                if matches!(ev, InputEvent::Change)
                    && let Some(m) = parse_minutes(&state.read(cx).value())
                {
                    w.update(cx, |ws, cx| ws.set_fetch_interval(m, cx)).ok();
                }
            },
        ));
        let w = weak.clone();
        subs.borrow_mut().push(window.subscribe(
            &clone_input,
            cx,
            move |state, ev: &InputEvent, _, cx| {
                if matches!(ev, InputEvent::Change) {
                    let text = state.read(cx).value().trim().to_string();
                    let dir = (!text.is_empty()).then(|| crate::clone::expand_home(&text));
                    if dir.as_ref().is_none_or(|d| d.is_absolute()) {
                        w.update(cx, |ws, cx| ws.set_clone_dir(dir, cx)).ok();
                    }
                }
            },
        ));
    }

    let target = crate::cli::launcher_target()
        .map(|p| p.display().to_string())
        .unwrap_or_default();
    window.open_dialog(cx, move |dialog, _window, cx| {
        let _keep = &subs;
        let muted = cx.theme().muted_foreground;
        let (theme, minutes) = weak
            .upgrade()
            .map(|ws| {
                let ws = ws.read(cx);
                (ws.theme_pref(), ws.settings().fetch_interval_minutes)
            })
            .unwrap_or((ThemePref::System, 0));
        let label = |t: &'static str| {
            div()
                .text_sm()
                .font_weight(gpui_kit::FontWeight::MEDIUM)
                .child(t)
        };
        let hint = |t: SharedString| div().text_xs().text_color(muted).child(t);

        let appearance = h_flex().gap_1().children(
            [
                (ThemePref::System, "System"),
                (ThemePref::Light, "Light"),
                (ThemePref::Dark, "Dark"),
            ]
            .into_iter()
            .map(|(pref, name)| {
                let w = weak.clone();
                Button::new(SharedString::from(format!("appearance-{name}")))
                    .small()
                    .label(if pref == theme {
                        format!("✓ {name}")
                    } else {
                        name.to_string()
                    })
                    .when(pref == theme, |b| b.primary())
                    .on_click(move |_, window, cx| {
                        w.update(cx, |ws, cx| ws.set_theme(pref, window, cx)).ok();
                    })
            }),
        );

        let choose = {
            let clone_input = clone_input.clone();
            Button::new("choose-clone-dir")
                .small()
                .label("Choose…")
                .on_click(move |_, window, cx| {
                    let paths = cx.prompt_for_paths(PathPromptOptions {
                        files: false,
                        directories: true,
                        multiple: false,
                        prompt: Some("Choose".into()),
                    });
                    let input = clone_input.clone();
                    window
                        .spawn(cx, async move |cx| {
                            if let Ok(Ok(Some(paths))) = paths.await
                                && let Some(p) = paths.into_iter().next()
                            {
                                cx.update(|window, cx| {
                                    input.update(cx, |s, cx| {
                                        s.set_value(p.display().to_string(), window, cx)
                                    })
                                })
                                .ok();
                            }
                        })
                        .detach();
                })
        };

        dialog
            .title("Settings")
            .w(px(520.))
            .child(
                v_flex()
                    .gap_4()
                    .child(
                        v_flex()
                            .gap_1()
                            .child(label("Appearance"))
                            .child(appearance),
                    )
                    .child(
                        v_flex()
                            .gap_1()
                            .child(label("Background fetch"))
                            .child(
                                h_flex()
                                    .gap_2()
                                    .items_center()
                                    .child(div().w(px(120.)).child(Input::new(&fetch_input)))
                                    .child(div().text_sm().child("minutes")),
                            )
                            .child(hint(
                                format!(
                                    "{} · fetches all remotes with prune, never asks for \
                                     credentials. 0 turns it off.",
                                    interval_text(minutes)
                                )
                                .into(),
                            )),
                    )
                    .child(
                        v_flex().gap_1().child(label("Default clone folder")).child(
                            h_flex()
                                .gap_2()
                                .child(div().flex_1().child(Input::new(&clone_input)))
                                .child(choose),
                        ),
                    )
                    .child(
                        v_flex()
                            .gap_1()
                            .child(label("Command line"))
                            .child(
                                h_flex().child(
                                    Button::new("install-cli")
                                        .small()
                                        .label("Install command line tool")
                                        .on_click(|_, window, cx| {
                                            window.dispatch_action(Box::new(InstallCommand), cx)
                                        }),
                                ),
                            )
                            .child(hint(
                                format!("Writes a `fuji` launcher to {target}.").into(),
                            )),
                    ),
            )
            .footer(
                h_flex().justify_end().child(
                    Button::new("settings-done")
                        .primary()
                        .label("Done")
                        .on_click(|_, window, cx| window.close_dialog(cx)),
                ),
            )
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn minutes_field() {
        assert_eq!(parse_minutes("5"), Some(5));
        assert_eq!(parse_minutes(" 15 min"), Some(15));
        assert_eq!(parse_minutes("0"), Some(0));
        assert_eq!(parse_minutes("-1"), None);
        assert_eq!(parse_minutes("abc"), None);
        assert_eq!(parse_minutes(""), None);
        assert_eq!(parse_minutes("99999"), None);
        assert_eq!(interval_text(0), "Off");
        assert_eq!(interval_text(1), "Every minute");
        assert_eq!(interval_text(10), "Every 10 minutes");
    }
}
