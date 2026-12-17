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
use gpui_kit::{
    App, AppContext as _, Entity, IntoElement as _, ParentElement as _, PathPromptOptions,
    SharedString, StatefulInteractiveElement as _, Styled as _, Subscription, Window, div, px,
};

use crate::actions::InstallCommand;
use crate::icons::IconName;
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

/// Opens the Settings dialog for `workspace`. Safe to call from inside a
/// `Workspace` update (the action handler): the dialog opens on the next
/// effect cycle, when the workspace can be read.
pub fn open(workspace: Entity<Workspace>, window: &mut Window, cx: &mut App) {
    window.defer(cx, move |window, cx| show(workspace, window, cx));
}

fn show(workspace: Entity<Workspace>, window: &mut Window, cx: &mut App) {
    if window.has_active_dialog(cx) {
        return;
    }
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
        let hairline = crate::theme::hairline(cx);
        // One settings row: name + hint on the left, the control on the right.
        let row = |title: &'static str, hint: SharedString, control: gpui_kit::AnyElement| {
            h_flex()
                .py_3()
                .gap_4()
                .items_start()
                .child(
                    v_flex()
                        .w(px(200.))
                        .flex_none()
                        .gap_0p5()
                        .child(
                            div()
                                .text_sm()
                                .font_weight(gpui_kit::FontWeight::MEDIUM)
                                .child(title),
                        )
                        .child(div().text_xs().text_color(muted).child(hint)),
                )
                .child(div().flex_1().min_w_0().child(control))
        };
        let rule = || div().h(px(1.)).bg(hairline);

        let prefs = [
            (ThemePref::System, "System", IconName::Monitor),
            (ThemePref::Light, "Light", IconName::Sun),
            (ThemePref::Dark, "Dark", IconName::Moon),
        ];
        let appearance = crate::ui::shell_segment_track("appearance", cx).children(
            prefs.iter().map(|(pref, name, icon)| {
                let w = weak.clone();
                let pref = *pref;
                crate::ui::shell_segment(
                    SharedString::from(format!("appearance-{name}")),
                    *icon,
                    *name,
                    pref == theme,
                    cx,
                )
                .on_click(move |_, window, cx| {
                    w.update(cx, |ws, cx| ws.set_theme(pref, window, cx)).ok();
                })
            }),
        );

        let choose = {
            let clone_input = clone_input.clone();
            Button::new("choose-clone-dir")
                .small()
                .icon(IconName::FolderOpen)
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
            .w(px(640.))
            .child(
                v_flex()
                    .child(row(
                        "Appearance",
                        "Follow the system or pick a theme.".into(),
                        h_flex().child(appearance).into_any_element(),
                    ))
                    .child(rule())
                    .child(row(
                        "Background fetch",
                        format!(
                            "{}. Fetches all remotes with prune and never asks for \
                             credentials. 0 turns it off.",
                            interval_text(minutes)
                        )
                        .into(),
                        h_flex()
                            .gap_2()
                            .items_center()
                            .child(div().w(px(96.)).child(Input::new(&fetch_input).small()))
                            .child(div().text_sm().text_color(muted).child("minutes"))
                            .into_any_element(),
                    ))
                    .child(rule())
                    .child(row(
                        "Default clone folder",
                        "Where Clone Repository… puts new clones.".into(),
                        h_flex()
                            .gap_2()
                            .items_center()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .child(Input::new(&clone_input).small()),
                            )
                            .child(choose)
                            .into_any_element(),
                    ))
                    .child(rule())
                    .child(row(
                        "Command line",
                        format!("Writes a `fuji` launcher to {target}.").into(),
                        h_flex()
                            .child(
                                Button::new("install-cli")
                                    .small()
                                    .icon(IconName::SquareTerminal)
                                    .label("Install Command Line Tool")
                                    .on_click(|_, window, cx| {
                                        window.dispatch_action(Box::new(InstallCommand), cx)
                                    }),
                            )
                            .into_any_element(),
                    )),
            )
            .footer(
                h_flex().w_full().justify_end().child(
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
