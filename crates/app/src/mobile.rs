//! Phone access (Settings ▸ Mobile): runs the iroh host that the fuji phone
//! app pairs with ([`remote::host::Host`]), shares the open and recent
//! repositories' Worktrees boards with paired phones, and keeps the computer
//! awake while agents work.
//!
//! The host runs on threads of its own; this global polls it once a second
//! and notifies observers (the Settings page) only when something changed.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, BorrowAppContext as _, ClipboardItem, Global, Hsla, InteractiveElement as _,
    IntoElement, ParentElement as _, SharedString, StatefulInteractiveElement as _, Styled as _,
    Task, TestSupportExt as _, black, div, px, white,
};
use remote::host::{Host, HostConfig, Pairing};
use remote::net::Network;
use remote::store::Device;

use crate::commit_details::{now_secs, relative_time};
use crate::icons::IconName;
use crate::keep_awake::Awake;
use crate::settings;
use crate::state::{ui_prefs, update_ui_prefs};
use crate::theme;

/// How often the host is polled.
const TICK: Duration = Duration::from_secs(1);
/// At most this many repositories are shared (open tabs first, then recent).
const MAX_REPOS: usize = 40;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum HostState {
    #[default]
    Off,
    Starting,
    On,
    Failed(String),
}

/// What the Settings page shows.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct View {
    pub host: HostState,
    pub pairing: Option<Pairing>,
    /// Asking for a pairing code (waits while the network comes up).
    pub pairing_busy: bool,
    pub pairing_error: Option<String>,
    pub devices: Vec<Device>,
    /// An agent works or waits for an answer in a shared repository.
    pub agents_working: bool,
    /// The computer is being kept awake now.
    pub awake: bool,
    /// Phones looking at a terminal now, and shells opened from phones.
    pub terminals: (usize, usize),
    /// The name phones see.
    pub computer: String,
}

#[derive(Default)]
pub struct Mobile {
    host: Option<Arc<Host>>,
    view: View,
    generation: Option<u64>,
    repos: Vec<PathBuf>,
    awake: Option<Awake>,
    /// The host was told to allow terminals.
    terminal: bool,
    _timer: Option<Task<()>>,
}

impl Global for Mobile {}

/// Starts polling. The host itself starts when phone access is on.
pub fn init(cx: &mut App) {
    cx.set_global(Mobile::default());
    let timer = cx.spawn(async move |cx| {
        loop {
            cx.update(tick);
            cx.background_executor().timer(TICK).await;
        }
    });
    cx.update_global::<Mobile, _>(|m, _| m._timer = Some(timer));
}

/// Where phone access stands.
pub fn view(cx: &App) -> View {
    cx.try_global::<Mobile>()
        .map(|m| m.view.clone())
        .unwrap_or_default()
}

fn host(cx: &App) -> Option<Arc<Host>> {
    cx.try_global::<Mobile>().and_then(|m| m.host.clone())
}

fn set_view(cx: &mut App, f: impl FnOnce(&mut View)) {
    let mut next = view(cx);
    f(&mut next);
    if cx.try_global::<Mobile>().is_some_and(|m| m.view != next) {
        cx.update_global::<Mobile, _>(|m, _| m.view = next);
    }
}

/// Tells paired phones about an agent that needs the user or finished
/// (while phone access is on). `repo` is the repository tab's folder,
/// `branch` the agent's worktree branch (its board key).
pub fn agent_alert(
    repo: &std::path::Path,
    branch: Option<String>,
    alert: &crate::agent_alerts::AgentAlert,
    cx: &App,
) {
    let Some(host) = host(cx) else { return };
    let repo_name = repo
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    host.agent_event(
        repo,
        remote::host::AgentEvent {
            key: branch,
            agent: alert.agent.clone(),
            place: alert.location(&repo_name),
            needs_you: alert.kind == crate::agent_alerts::AlertKind::NeedsYou,
            text: alert.short_text(),
        },
    );
}

/// Opens a pairing window; the Settings page shows its QR code.
pub fn pair(cx: &mut App) {
    let Some(host) = host(cx) else { return };
    if view(cx).pairing_busy {
        return;
    }
    set_view(cx, |v| {
        v.pairing_busy = true;
        v.pairing_error = None;
    });
    cx.spawn(async move |cx| {
        let res = cx
            .background_executor()
            .spawn(async move { host.start_pairing() })
            .await;
        cx.update(|cx| {
            set_view(cx, |v| {
                v.pairing_busy = false;
                v.pairing_error = res.err().map(|e| e.to_string());
            });
            tick(cx);
        });
    })
    .detach();
}

/// Closes the pairing window (or dismisses "Paired with …").
pub fn stop_pairing(cx: &mut App) {
    if let Some(host) = host(cx) {
        host.stop_pairing();
    }
    set_view(cx, |v| v.pairing_error = None);
    tick(cx);
}

/// Unpairs a phone: it can't connect again until it pairs anew.
pub fn remove_device(id: String, cx: &mut App) {
    let Some(host) = host(cx) else { return };
    cx.spawn(async move |cx| {
        let res = cx
            .background_executor()
            .spawn(async move { host.remove_device(&id) })
            .await;
        if let Err(e) = res {
            log::warn!("mobile: remove device: {e}");
        }
        cx.update(tick);
    })
    .detach();
}

fn tick(cx: &mut App) {
    if cx.try_global::<Mobile>().is_none() {
        return;
    }
    let prefs = ui_prefs(cx).mobile;
    let state = view(cx).host;
    if !prefs.phone_access {
        if let Some(host) = cx.update_global::<Mobile, _>(|m, _| {
            m.awake = None;
            m.repos.clear();
            m.generation = None;
            m.terminal = false;
            m.host.take()
        }) {
            stop(host, cx);
        }
        set_view(cx, |v| *v = View::default());
        return;
    }
    let Some(host) = host(cx) else {
        if state == HostState::Off {
            start(cx);
        }
        return;
    };

    // Share the open tabs' and recent repositories' boards.
    let repos = shared_repos(cx);
    if cx.try_global::<Mobile>().is_some_and(|m| m.repos != repos) {
        cx.update_global::<Mobile, _>(|m, _| m.repos = repos.clone());
        let host = host.clone();
        cx.background_executor()
            .spawn(async move { host.set_repos(&repos) })
            .detach();
    }

    if cx
        .try_global::<Mobile>()
        .is_some_and(|m| m.terminal != prefs.terminal)
    {
        cx.update_global::<Mobile, _>(|m, _| m.terminal = prefs.terminal);
        host.allow_terminals(prefs.terminal.then(|| {
            crate::terminal::phone_shell(crate::terminal::terminal_config(cx).scrollback)
        }));
    }
    if prefs.terminal {
        host.set_terminal_tabs(phone_tabs(cx));
    }
    let terminals = host.terminal_counts();

    let generation = host.generation();
    let devices = if cx
        .try_global::<Mobile>()
        .is_some_and(|m| m.generation != Some(generation))
    {
        cx.update_global::<Mobile, _>(|m, _| m.generation = Some(generation));
        Some(host.devices())
    } else {
        None
    };

    let working = host.agents_working();
    // A phone in a terminal would lose it when the computer sleeps.
    let hold = prefs.keep_awake && (working || terminals.0 > 0);
    let holding = cx.try_global::<Mobile>().is_some_and(|m| m.awake.is_some());
    if hold != holding {
        cx.update_global::<Mobile, _>(|m, _| m.awake = hold.then(Awake::start));
    }

    let pairing = host.pairing();
    set_view(cx, |v| {
        v.pairing = Some(pairing);
        if let Some(d) = devices {
            v.devices = d;
        }
        v.agents_working = working;
        v.awake = hold;
        v.terminals = terminals;
    });
}

fn start(cx: &mut App) {
    let computer = computer_name();
    set_view(cx, |v| {
        v.host = HostState::Starting;
        v.computer = computer.clone();
    });
    let Some(dir) = git_core::board_agent::config_dir().map(|d| d.join("fuji")) else {
        set_view(cx, |v| {
            v.host = HostState::Failed("Fuji has no settings folder.".into())
        });
        return;
    };
    let cfg = HostConfig {
        dir,
        computer,
        fuji_version: env!("CARGO_PKG_VERSION").into(),
        // The UI tests' phone is on this machine; nothing goes out.
        network: if cfg!(feature = "ui-tests") && std::env::var_os("FUJI_MOBILE_LOCAL").is_some() {
            Network::Local
        } else {
            Network::Internet
        },
    };
    cx.spawn(async move |cx| {
        let res = cx
            .background_executor()
            .spawn(async move { Host::start(cfg) })
            .await;
        cx.update(|cx| match res {
            Ok(host) => {
                let host = Arc::new(host);
                if ui_prefs(cx).mobile.phone_access {
                    cx.update_global::<Mobile, _>(|m, _| m.host = Some(host));
                    set_view(cx, |v| v.host = HostState::On);
                    tick(cx);
                } else {
                    stop(host, cx);
                    set_view(cx, |v| v.host = HostState::Off);
                }
            }
            Err(e) => {
                log::warn!("mobile: start: {e}");
                set_view(cx, |v| v.host = HostState::Failed(e.to_string()));
            }
        });
    })
    .detach();
}

/// Phone access was turned off and back on after a failure: try again.
pub fn retry(cx: &mut App) {
    if matches!(view(cx).host, HostState::Failed(_)) {
        set_view(cx, |v| v.host = HostState::Off);
        tick(cx);
    }
}

/// The terminal tabs of every open repository.
fn phone_tabs(cx: &App) -> Vec<remote::terminal::Tab> {
    crate::workspace::open_repos(cx)
        .into_iter()
        .flat_map(|r| {
            let name = r
                .path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            let panel = r.view.read(cx).terminal_panel().clone();
            panel.read(cx).phone_tabs(&name, cx)
        })
        .collect()
}

fn stop(host: Arc<Host>, cx: &mut App) {
    // Now, not once nothing holds the host any more.
    host.allow_terminals(None);
    cx.background_executor()
        .spawn(async move {
            // A pairing request may still hold a reference; it drops soon.
            match Arc::try_unwrap(host) {
                Ok(host) => host.shutdown(),
                Err(host) => drop(host),
            }
        })
        .detach();
}

/// Open tabs first, then recent repositories, without repeats.
pub(crate) fn shared_repos(cx: &App) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    let open = crate::workspace::open_repos(cx).into_iter().map(|r| r.path);
    let recent = cx
        .try_global::<crate::pickers::RecentRepos>()
        .map(|r| r.0.clone())
        .unwrap_or_default();
    for p in open.chain(recent) {
        if out.len() >= MAX_REPOS {
            break;
        }
        if !out.contains(&p) {
            out.push(p);
        }
    }
    out
}

/// The computer's name, as phones list it.
pub(crate) fn computer_name() -> String {
    let named = |s: String| {
        let s = s.trim().trim_end_matches(".local").trim().to_string();
        (!s.is_empty()).then_some(s)
    };
    let run = |cmd: &str, args: &[&str]| {
        std::process::Command::new(cmd)
            .args(args)
            .output()
            .ok()
            .filter(|o| o.status.success())
            .and_then(|o| named(String::from_utf8_lossy(&o.stdout).into_owned()))
    };
    if cfg!(target_os = "macos")
        && let Some(n) = run("/usr/sbin/scutil", &["--get", "ComputerName"])
    {
        return n;
    }
    std::env::var("COMPUTERNAME")
        .ok()
        .and_then(named)
        .or_else(|| {
            std::fs::read_to_string("/etc/hostname")
                .ok()
                .and_then(named)
        })
        .or_else(|| run("hostname", &[]))
        .unwrap_or_else(|| "Computer".into())
}

// ── Settings ▸ Mobile ───────────────────────────────────────────────────

/// The rows of Settings ▸ Mobile.
pub fn settings_rows(cx: &App) -> Vec<AnyElement> {
    let prefs = ui_prefs(cx).mobile;
    let v = view(cx);
    let muted = cx.theme().muted_foreground;
    let mut rows = vec![
        settings::group("Phone access", cx),
        settings::switch_row(
            "mobile-access",
            "Phone access",
            "Paired phones see the Worktrees boards of your open and recent \
             repositories, answer agents that wait for you, and review diffs. \
             The link is end-to-end encrypted, peer to peer (iroh).",
            prefs.phone_access,
            |on, cx| {
                update_ui_prefs(cx, |p| p.mobile.phone_access = on);
                retry(cx);
                tick(cx);
            },
            cx,
        ),
    ];
    if !prefs.phone_access {
        return rows;
    }

    let (mark, text, color): (&str, String, Hsla) = match &v.host {
        HostState::Off | HostState::Starting => ("…", "Starting".into(), muted),
        HostState::On => (
            "●",
            format!("On · phones see this computer as “{}”", v.computer),
            theme::accent(cx),
        ),
        HostState::Failed(e) => ("!", format!("Couldn't start: {e}"), theme::modified(cx)),
    };
    let failed = matches!(v.host, HostState::Failed(_));
    rows.push(settings::row(
        "Status",
        "",
        h_flex()
            .gap_2()
            .items_center()
            .text_sm()
            .child(div().flex_none().text_color(color).child(mark))
            .child(div().flex_1().min_w_0().child(text))
            .when(failed, |d| {
                d.child(
                    Button::new("mobile-retry")
                        .small()
                        .label("Try Again")
                        .on_click(|_, _, cx| retry(cx)),
                )
            })
            .into_any_element(),
        cx,
    ));
    if v.host != HostState::On {
        return rows;
    }

    rows.push(settings::group("Pair a phone", cx));
    rows.push(pairing(&v, cx));

    rows.push(settings::group("Paired phones", cx));
    if v.devices.is_empty() {
        rows.push(
            div()
                .py_2p5()
                .text_sm()
                .text_color(muted)
                .child("No phones yet.")
                .into_any_element(),
        );
    }
    let now = now_secs();
    for d in &v.devices {
        let seen = match d.last_seen {
            Some(t) => format!("last seen {}", relative_time(t, now)),
            None => "not connected yet".into(),
        };
        let push = if d.push.is_some() {
            "notifications on"
        } else {
            "notifications off"
        };
        let id = d.id.clone();
        rows.push(
            h_flex()
                .py_2p5()
                .gap_3()
                .items_center()
                .border_b_1()
                .border_color(theme::hairline(cx))
                .child(
                    Icon::new(IconName::Smartphone)
                        .size(px(15.))
                        .text_color(muted),
                )
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .child(div().text_sm().truncate().child(d.name.clone()))
                        .child(div().text_xs().text_color(muted).truncate().child(format!(
                            "Paired {} · {seen} · {push}",
                            relative_time(d.paired_at, now)
                        ))),
                )
                .child(
                    Button::new(SharedString::from(format!("mobile-remove-{}", d.id)))
                        .small()
                        .label("Remove")
                        .on_click(move |_, _, cx| remove_device(id.clone(), cx)),
                )
                .into_any_element(),
        );
    }

    rows.push(settings::group("Terminal", cx));
    rows.push(settings::switch_row(
        "mobile-terminal",
        "Terminal",
        "Paired phones can open shells on this computer and use the terminals \
         open in Fuji, agents included. Anyone holding a paired phone can then \
         run any command here as you. Turning this off, or removing a phone, \
         ends its terminals at once.",
        prefs.terminal,
        |on, cx| {
            update_ui_prefs(cx, |p| p.mobile.terminal = on);
            tick(cx);
        },
        cx,
    ));
    if prefs.terminal {
        let (mark, text) = terminal_status(v.terminals);
        rows.push(
            h_flex()
                .py_2p5()
                .gap_2()
                .text_sm()
                .text_color(muted)
                .child(mark)
                .child(text)
                .into_any_element(),
        );
    }

    rows.push(settings::group("While agents work", cx));
    rows.push(settings::switch_row(
        "mobile-awake",
        "Keep this computer awake",
        "While an agent works or waits for an answer, or a phone uses a \
         terminal, the computer doesn't go to sleep, so your phone can still \
         reach it. The screen can still turn off.",
        prefs.keep_awake,
        |on, cx| {
            update_ui_prefs(cx, |p| p.mobile.keep_awake = on);
            tick(cx);
        },
        cx,
    ));
    let (mark, text) = match (v.awake, v.agents_working) {
        (true, true) => ("☾", "Keeping awake: agents are working"),
        (true, false) => ("☾", "Keeping awake: a phone uses a terminal"),
        (false, true) => ("○", "Agents are working; sleep is allowed"),
        (false, false) => ("○", "No agent is working"),
    };
    rows.push(
        h_flex()
            .py_2p5()
            .gap_2()
            .text_sm()
            .text_color(muted)
            .child(mark)
            .child(text)
            .into_any_element(),
    );
    rows
}

/// Whether phones use terminals now, as a glyph and words.
fn terminal_status((phones, shells): (usize, usize)) -> (&'static str, String) {
    let shells = match shells {
        0 => String::new(),
        1 => " · 1 shell opened from a phone".into(),
        n => format!(" · {n} shells opened from phones"),
    };
    match phones {
        0 => ("○", format!("No phone is in a terminal now{shells}")),
        1 => ("●", format!("A phone is in a terminal now{shells}")),
        n => ("●", format!("Phones are in {n} terminals now{shells}")),
    }
}

fn pairing(v: &View, cx: &App) -> AnyElement {
    let muted = cx.theme().muted_foreground;
    match &v.pairing {
        Some(Pairing::Waiting { ticket, left }) => {
            let secs = left.as_secs();
            let code = ticket.clone();
            v_flex()
                .py_2p5()
                .gap_3()
                .child(div().text_sm().child(
                    "Open Fuji on your phone, tap Pair, and scan this code. \
                     It works once.",
                ))
                .child(qr(ticket))
                .child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .child(
                            div()
                                .id("mobile-code")
                                .aria_label(ticket.clone())
                                .test_support()
                                .flex_1()
                                .min_w_0()
                                .text_xs()
                                .text_color(muted)
                                .truncate()
                                .child(ticket.clone()),
                        )
                        .child(
                            Button::new("mobile-copy-code")
                                .small()
                                .label("Copy Code")
                                .on_click(move |_, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(code.clone()))
                                }),
                        ),
                )
                .child(
                    h_flex()
                        .gap_3()
                        .items_center()
                        .child(div().flex_1().text_sm().text_color(muted).child(format!(
                            "… Expires in {}:{:02}",
                            secs / 60,
                            secs % 60
                        )))
                        .child(
                            Button::new("mobile-cancel-pairing")
                                .small()
                                .label("Cancel")
                                .on_click(|_, _, cx| stop_pairing(cx)),
                        ),
                )
                .into_any_element()
        }
        Some(Pairing::Paired { device }) => h_flex()
            .py_2p5()
            .gap_3()
            .items_center()
            .child(
                div()
                    .flex_1()
                    .text_sm()
                    .child(format!("✓ Paired with {device}")),
            )
            .child(
                Button::new("mobile-paired-done")
                    .small()
                    .label("Done")
                    .on_click(|_, _, cx| stop_pairing(cx)),
            )
            .into_any_element(),
        _ => {
            let busy = v.pairing_busy;
            v_flex()
                .py_2p5()
                .gap_2()
                .child(
                    h_flex().child(
                        Button::new("mobile-pair")
                            .small()
                            .primary()
                            .icon(IconName::Smartphone)
                            .label(if busy {
                                "Getting a Code…"
                            } else {
                                "Pair a Phone"
                            })
                            .disabled(busy)
                            .on_click(|_, _, cx| pair(cx)),
                    ),
                )
                .when_some(v.pairing_error.clone(), |d, e| {
                    d.child(
                        div()
                            .text_sm()
                            .text_color(theme::modified(cx))
                            .child(format!("! Couldn't make a code: {e}")),
                    )
                })
                .into_any_element()
        }
    }
}

/// The pairing code as a QR code: dark on light with a quiet zone, whatever
/// the theme, so phone cameras read it. Low error correction keeps it to as
/// few, large modules as it can be: a screen doesn't get scratched, and a
/// dense code is what a photo of a screen fails on.
fn qr(ticket: &str) -> AnyElement {
    let Ok(code) =
        qrcode::QrCode::with_error_correction_level(ticket.as_bytes(), qrcode::EcLevel::L)
    else {
        return div()
            .child("! The code is too long for a QR code.")
            .into_any_element();
    };
    let w = code.width();
    const QUIET: usize = 4;
    let module = (320.0 / (w + 2 * QUIET) as f32).floor().max(4.0);
    let colors = code.to_colors();
    v_flex()
        .flex_none()
        .self_start()
        .p(px(module * QUIET as f32))
        .bg(white())
        .rounded(px(6.))
        .children(colors.chunks(w).map(|line| {
            // One div per run of same-coloured modules keeps this small.
            let mut runs: Vec<(bool, usize)> = Vec::new();
            for c in line {
                let dark = *c == qrcode::Color::Dark;
                match runs.last_mut() {
                    Some((d, n)) if *d == dark => *n += 1,
                    _ => runs.push((dark, 1)),
                }
            }
            h_flex()
                .h(px(module))
                .children(runs.into_iter().map(move |(dark, n)| {
                    div()
                        .h_full()
                        .w(px(module * n as f32))
                        .when(dark, |d| d.bg(black()))
                }))
        }))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn computer_has_a_name() {
        assert!(!computer_name().is_empty());
    }

    #[test]
    fn phones_get_no_terminal_unless_it_was_turned_on() {
        use crate::state::MobilePrefs;
        assert!(!MobilePrefs::default().terminal);
        // Settings saved by a Fuji from before the switch, with phone
        // access on.
        let p: MobilePrefs =
            serde_json::from_str(r#"{"phone_access":true,"keep_awake":true}"#).unwrap();
        assert!(p.phone_access && !p.terminal);
    }

    #[test]
    fn terminal_status_says_what_phones_do() {
        assert_eq!(terminal_status((0, 0)).1, "No phone is in a terminal now");
        assert_eq!(
            terminal_status((1, 1)).1,
            "A phone is in a terminal now · 1 shell opened from a phone"
        );
        assert!(terminal_status((2, 3)).1.contains("3 shells"));
    }
}
