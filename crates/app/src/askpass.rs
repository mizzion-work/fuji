//! Credential prompts from git/ssh, answered in a modal dialog.
//!
//! [`AskpassBridge::start`] runs git-core's `AskpassServer`. Its handler runs
//! on a server thread: it forwards each prompt to the UI over a channel and
//! blocks (the git process waits) until the dialog is answered or cancelled.
//! The workspace drains the channel and calls [`open_prompt`] per request.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

use futures::channel::{mpsc, oneshot};
use git_core::askpass::{AskpassKind, AskpassRequest, AskpassServer};
use git_core::remote::NetOptions;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{ActiveTheme as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::{
    App, AppContext as _, ParentElement as _, SharedString, Styled as _, Window, div, px,
};
use parking_lot::Mutex;

/// One prompt waiting for the user.
pub struct PendingPrompt {
    pub request: AskpassRequest,
    reply: oneshot::Sender<Option<String>>,
}

impl PendingPrompt {
    /// Answers the prompt (`None` = cancelled). Consumes the prompt.
    pub fn answer(self, answer: Option<String>) {
        let _ = self.reply.send(answer);
    }
}

/// The running askpass server plus the environment network ops need.
pub struct AskpassBridge {
    /// Keeps the socket open; `None` when askpass is unavailable.
    _server: Option<AskpassServer>,
    /// Pass to every network operation (`OpContext::net`).
    pub net: Arc<NetOptions>,
}

impl AskpassBridge {
    /// Starts the server. On failure (e.g. non-unix) git falls back to its
    /// own prompting, which fails fast because `GIT_TERMINAL_PROMPT=0` is not
    /// set then either; the error is returned for logging.
    pub fn start() -> (Self, mpsc::UnboundedReceiver<PendingPrompt>, Option<String>) {
        let (tx, rx) = mpsc::unbounded::<PendingPrompt>();
        let tx = Mutex::new(tx);
        let handler = Arc::new(move |request: AskpassRequest| -> Option<String> {
            let (reply, answer) = oneshot::channel();
            tx.lock()
                .unbounded_send(PendingPrompt { request, reply })
                .ok()?;
            // Blocks this server thread (and git) until the dialog answers.
            futures::executor::block_on(answer).ok().flatten()
        });
        match AskpassServer::start(handler) {
            Ok(server) => {
                let net = Arc::new(NetOptions { env: server.env() });
                (
                    Self {
                        _server: Some(server),
                        net,
                    },
                    rx,
                    None,
                )
            }
            Err(e) => (
                Self {
                    _server: None,
                    net: Arc::new(NetOptions::default()),
                },
                rx,
                Some(e.to_string()),
            ),
        }
    }
}

/// Title, hint and whether the answer is secret, for a prompt kind.
pub fn describe(kind: AskpassKind) -> (&'static str, bool) {
    match kind {
        AskpassKind::Username => ("Username required", false),
        AskpassKind::Password => ("Password required", true),
        AskpassKind::Passphrase => ("Key passphrase required", true),
        AskpassKind::HostKey => ("Unknown host key", false),
        AskpassKind::Other => ("Git needs input", true),
    }
}

/// Shows the modal for one prompt. Every way of closing it answers the
/// prompt exactly once (Cancel / Escape / close button answer `None`).
pub fn open_prompt(prompt: PendingPrompt, window: &mut Window, cx: &mut App) {
    let kind = prompt.request.kind;
    let text: SharedString = prompt.request.prompt.trim().to_string().into();
    let (title, secret) = describe(kind);
    let slot: Rc<Cell<Option<PendingPrompt>>> = Rc::new(Cell::new(Some(prompt)));
    let reply = {
        let slot = slot.clone();
        Rc::new(move |answer: Option<String>| {
            if let Some(p) = slot.take() {
                p.answer(answer);
            }
        })
    };

    if kind == AskpassKind::HostKey {
        window.open_dialog(cx, move |dialog, _, cx| {
            let (yes, no, closed) = (reply.clone(), reply.clone(), reply.clone());
            let muted = cx.theme().muted_foreground;
            dialog
                .title(title)
                .w(px(520.))
                .child(
                    v_flex()
                        .gap_2()
                        .child(div().text_sm().child(text.clone()))
                        .child(div().text_xs().text_color(muted).child(
                            "Only trust the key if its fingerprint matches the one your host publishes.",
                        )),
                )
                .on_close(move |_, _, _| closed(None))
                .footer(
                    h_flex()
                        .justify_end()
                        .gap_2()
                        .child(Button::new("no").label("Don't Trust").on_click(move |_, window, cx| {
                            no(Some("no".into()));
                            window.close_dialog(cx);
                        }))
                        .child(Button::new("yes").primary().label("Trust Host").on_click(move |_, window, cx| {
                            yes(Some("yes".into()));
                            window.close_dialog(cx);
                        })),
                )
        });
        return;
    }

    let input = cx.new(|cx| InputState::new(window, cx).masked(secret));
    let submit = {
        let input = input.clone();
        let reply = reply.clone();
        Rc::new(move |window: &mut Window, cx: &mut App| {
            let value = input.read(cx).value().to_string();
            reply(Some(value));
            window.close_dialog(cx);
        })
    };
    let sub = {
        let submit = submit.clone();
        window.subscribe(&input, cx, move |_, ev: &InputEvent, window, cx| {
            if matches!(ev, InputEvent::PressEnter { .. }) {
                submit(window, cx);
            }
        })
    };
    let first = Cell::new(true);
    window.open_dialog(cx, move |dialog, window, cx| {
        let _keep = &sub;
        if first.replace(false) {
            input.update(cx, |s, cx| s.focus(window, cx));
        }
        let (ok, ok_key, cancel, closed) =
            (submit.clone(), submit.clone(), reply.clone(), reply.clone());
        let muted = cx.theme().muted_foreground;
        let field = if secret {
            Input::new(&input).aria_label(title).mask_toggle()
        } else {
            Input::new(&input).aria_label(title)
        };
        dialog
            .title(title)
            .w(px(460.))
            .keyboard(true)
            .child(
                v_flex()
                    .gap_2()
                    .child(div().text_sm().child(text.clone()))
                    .child(field)
                    .child(
                        div()
                            .text_xs()
                            .text_color(muted)
                            .child("Git is waiting for this answer."),
                    ),
            )
            .on_ok(move |_, window, cx| {
                ok_key(window, cx);
                false
            })
            .on_close(move |_, _, _| closed(None))
            .footer(
                h_flex()
                    .justify_end()
                    .gap_2()
                    .child(
                        Button::new("cancel")
                            .label("Cancel")
                            .on_click(move |_, window, cx| {
                                cancel(None);
                                window.close_dialog(cx);
                            }),
                    )
                    .child(
                        Button::new("ok")
                            .primary()
                            .label("OK")
                            .on_click(move |_, window, cx| ok(window, cx)),
                    ),
            )
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secrets_are_masked() {
        assert!(describe(AskpassKind::Password).1);
        assert!(describe(AskpassKind::Passphrase).1);
        assert!(!describe(AskpassKind::Username).1);
    }

    #[test]
    #[cfg(unix)]
    fn bridge_forwards_prompts_and_blocks_for_answer() {
        let (bridge, mut rx, err) = AskpassBridge::start();
        if err.is_some() {
            return; // platform without askpass
        }
        let socket = bridge
            .net
            .env
            .iter()
            .find(|(k, _)| k == git_core::askpass::SOCKET_ENV)
            .map(|(_, v)| std::path::PathBuf::from(v))
            .unwrap();
        let client = std::thread::spawn(move || {
            git_core::askpass::client_request(&socket, "Password for 'https://me@host': ").unwrap()
        });
        let prompt = futures::executor::block_on(futures::StreamExt::next(&mut rx)).unwrap();
        assert_eq!(prompt.request.kind, AskpassKind::Password);
        prompt.answer(Some("s3cret".into()));
        assert_eq!(client.join().unwrap(), Some("s3cret".into()));
    }
}
