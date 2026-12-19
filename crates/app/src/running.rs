//! "Stop what's still running?" before a repository tab, a window or Fuji
//! closes while terminal tabs still run a program (an agent, a build, a
//! dev server) or the agent chat is in the middle of a turn: closing hangs
//! them up. Asked after the unsaved-files questions, once for everything
//! being closed, when Settings ▸ Terminal ▸ "Ask before closing a running
//! terminal" is on (`confirm_close_running`).
//!
//! The text is plain functions (unit tested); [`ask`] shows the dialog and
//! returns a future with the answer.

use std::cell::Cell;
use std::future::Future;
use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::{App, ParentElement as _, SharedString, Styled as _, Window, div, px};

/// How many lines the dialog lists before "and N more".
pub const LIST_LIMIT: usize = 10;

/// What is closing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Closing {
    /// This many repository tabs.
    Tabs(usize),
    Window,
    Quit,
}

/// One repository and what still runs in it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BusyRepo {
    pub repo: String,
    /// `Claude Code · main`, `Agent chat · Codex`.
    pub items: Vec<String>,
}

/// `Close fuji?`, `Close 3 tabs?`, `Close this window?`, `Quit Fuji?`.
pub fn title(closing: Closing, repos: &[BusyRepo]) -> String {
    match closing {
        Closing::Tabs(1) => match repos {
            [one] if !one.repo.is_empty() => format!("Close {}?", one.repo),
            _ => "Close this tab?".into(),
        },
        Closing::Tabs(n) => format!("Close {n} tabs?"),
        Closing::Window => "Close this window?".into(),
        Closing::Quit => "Quit Fuji?".into(),
    }
}

/// The sentence over the list.
pub fn intro(repos: &[BusyRepo]) -> String {
    let n: usize = repos.iter().map(|r| r.items.len()).sum();
    if n == 1 {
        "This is still running and will be stopped:".into()
    } else {
        format!("These {n} are still running and will be stopped:")
    }
}

/// The confirm button.
pub fn ok_label(closing: Closing) -> &'static str {
    match closing {
        Closing::Tabs(1) => "Close Tab",
        Closing::Tabs(_) => "Close Tabs",
        Closing::Window => "Close Window",
        Closing::Quit => "Quit",
    }
}

/// One listed line: a repository name (when several) or what runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Line {
    Repo(String),
    Item(String),
    More(usize),
}

/// The list: items under their repository's name when there are several
/// repositories, at most [`LIST_LIMIT`] items, then "and N more".
pub fn lines(repos: &[BusyRepo]) -> Vec<Line> {
    let several = repos.len() > 1;
    let total: usize = repos.iter().map(|r| r.items.len()).sum();
    let mut out = Vec::new();
    let mut shown = 0;
    for r in repos {
        if shown >= LIST_LIMIT {
            break;
        }
        if several {
            out.push(Line::Repo(r.repo.clone()));
        }
        for item in &r.items {
            if shown >= LIST_LIMIT {
                break;
            }
            out.push(Line::Item(item.clone()));
            shown += 1;
        }
    }
    if total > shown {
        out.push(Line::More(total - shown));
    }
    out
}

/// Shows the question; the future yields true to close (and stop them).
/// Escape or the dialog's close button answers no.
pub fn ask(
    closing: Closing,
    repos: &[BusyRepo],
    window: &mut Window,
    cx: &mut App,
) -> impl Future<Output = bool> + use<> {
    let (tx, rx) = futures::channel::oneshot::channel::<bool>();
    let tx = Rc::new(Cell::new(Some(tx)));
    let title: SharedString = title(closing, repos).into();
    let intro: SharedString = intro(repos).into();
    let ok: SharedString = ok_label(closing).into();
    let lines = lines(repos);
    window.open_dialog(cx, move |dialog, _, cx| {
        let reply = {
            let tx = tx.clone();
            move |yes: bool| {
                if let Some(tx) = tx.take() {
                    let _ = tx.send(yes);
                }
            }
        };
        let (on_close, on_cancel, on_ok) = (reply.clone(), reply.clone(), reply);
        let muted = cx.theme().muted_foreground;
        let mono = cx.theme().mono_font_family.clone();
        dialog
            .title(title.clone())
            .w(px(480.))
            .child(
                v_flex()
                    .gap_2()
                    .child(div().text_sm().child(intro.clone()))
                    .child(
                        v_flex()
                            .gap_0p5()
                            .pl_2()
                            .text_xs()
                            .children(lines.iter().map(|l| {
                                match l {
                                    Line::Repo(name) => div()
                                        .pt_1()
                                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                        .child(name.clone()),
                                    Line::Item(text) => {
                                        div().font_family(mono.clone()).child(format!("• {text}"))
                                    }
                                    Line::More(n) => {
                                        div().text_color(muted).child(format!("and {n} more"))
                                    }
                                }
                            })),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(muted)
                            .child("You can resume them when you open the repository again."),
                    ),
            )
            .on_close(move |_, _, _| on_close(false))
            .footer(
                h_flex()
                    .justify_end()
                    .gap_2()
                    .child(Button::new("running-cancel").label("Cancel").on_click(
                        move |_, window, cx| {
                            on_cancel(false);
                            window.close_dialog(cx);
                        },
                    ))
                    .child(
                        Button::new("running-ok")
                            .danger()
                            .label(ok.clone())
                            .on_click(move |_, window, cx| {
                                on_ok(true);
                                window.close_dialog(cx);
                            }),
                    ),
            )
    });
    async move { rx.await.unwrap_or(false) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn busy(repo: &str, n: usize) -> BusyRepo {
        BusyRepo {
            repo: repo.into(),
            items: (1..=n).map(|i| format!("Claude Code · wt{i}")).collect(),
        }
    }

    #[test]
    fn titles_and_buttons() {
        assert_eq!(title(Closing::Tabs(1), &[busy("fuji", 1)]), "Close fuji?");
        assert_eq!(title(Closing::Tabs(2), &[busy("fuji", 1)]), "Close 2 tabs?");
        assert_eq!(title(Closing::Window, &[]), "Close this window?");
        assert_eq!(title(Closing::Quit, &[]), "Quit Fuji?");
        assert_eq!(ok_label(Closing::Tabs(1)), "Close Tab");
        assert_eq!(ok_label(Closing::Tabs(3)), "Close Tabs");
        assert_eq!(ok_label(Closing::Quit), "Quit");
        assert_eq!(
            intro(&[busy("a", 1)]),
            "This is still running and will be stopped:"
        );
        assert_eq!(
            intro(&[busy("a", 2), busy("b", 1)]),
            "These 3 are still running and will be stopped:"
        );
    }

    #[test]
    fn one_repository_lists_items_only() {
        assert_eq!(
            lines(&[busy("fuji", 2)]),
            vec![
                Line::Item("Claude Code · wt1".into()),
                Line::Item("Claude Code · wt2".into()),
            ]
        );
    }

    #[test]
    fn several_repositories_are_headed_and_capped() {
        let l = lines(&[busy("a", 1), busy("b", 2)]);
        assert_eq!(
            l,
            vec![
                Line::Repo("a".into()),
                Line::Item("Claude Code · wt1".into()),
                Line::Repo("b".into()),
                Line::Item("Claude Code · wt1".into()),
                Line::Item("Claude Code · wt2".into()),
            ]
        );
        let l = lines(&[busy("a", 8), busy("b", 5)]);
        assert_eq!(
            l.iter().filter(|x| matches!(x, Line::Item(_))).count(),
            LIST_LIMIT
        );
        assert_eq!(l.last(), Some(&Line::More(3)));
        assert_eq!(l.iter().filter(|x| matches!(x, Line::Repo(_))).count(), 2);
    }
}
