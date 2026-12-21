//! The computer's numbers (CPU, GPU, memory, temperatures, disk, network)
//! in the status bar, with a popover of the last two minutes.
//!
//! One [`sysmon::Sampler`] for the whole app samples every
//! [`EVERY`] while Settings ▸ General ▸ "Show system stats" is on, or while
//! the macOS widgets need the numbers (`crate::widgets`).

use std::time::Duration;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::popover::Popover;
use gpui_kit::component::{ActiveTheme as _, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, BorrowAppContext as _, Context, Global, Hsla, IntoElement, ParentElement as _,
    Render, Styled as _, Subscription, Task, Window, div, px, relative,
};
use sysmon::{Snapshot, fmt_bytes, fmt_percent, fmt_rate, fmt_temp};

/// How often the numbers refresh.
pub const EVERY: Duration = Duration::from_secs(2);

#[derive(Default)]
pub struct SysStats {
    sampler: Option<sysmon::Sampler>,
    seen: u64,
    latest: Option<Snapshot>,
    history: Vec<Snapshot>,
    _timer: Option<Task<()>>,
}

impl Global for SysStats {}

pub fn init(cx: &mut App) {
    cx.set_global(SysStats::default());
    let timer = cx.spawn(async move |cx| {
        loop {
            cx.update(tick);
            cx.background_executor().timer(EVERY).await;
        }
    });
    cx.update_global::<SysStats, _>(|s, _| s._timer = Some(timer));
}

/// The status bar shows the numbers.
pub fn shown(cx: &App) -> bool {
    crate::state::ui_prefs(cx).general.system_stats
}

fn wanted(cx: &App) -> bool {
    shown(cx) || crate::widgets::wants_stats(cx)
}

fn tick(cx: &mut App) {
    if cx.try_global::<SysStats>().is_none() {
        return;
    }
    let want = wanted(cx);
    let running = cx.global::<SysStats>().sampler.is_some();
    if want != running {
        cx.update_global::<SysStats, _>(|s, _| {
            if want {
                s.sampler = Some(sysmon::Sampler::start(EVERY));
            } else {
                *s = SysStats {
                    _timer: s._timer.take(),
                    ..SysStats::default()
                };
            }
        });
    }
    let fresh = cx.global::<SysStats>().sampler.as_ref().and_then(|s| {
        let g = s.generation();
        (g != cx.global::<SysStats>().seen).then(|| (g, s.latest(), s.history()))
    });
    if let Some((g, latest, history)) = fresh {
        cx.update_global::<SysStats, _>(|s, _| {
            s.seen = g;
            s.latest = latest;
            s.history = history;
        });
    }
}

/// The newest numbers, once sampling runs.
pub fn latest(cx: &App) -> Option<Snapshot> {
    cx.try_global::<SysStats>().and_then(|s| s.latest.clone())
}

fn history(cx: &App) -> Vec<Snapshot> {
    cx.try_global::<SysStats>()
        .map(|s| s.history.clone())
        .unwrap_or_default()
}

/// The status bar's short line: `CPU 23% · GPU 4% · RAM 61% · 54°C`.
pub fn compact_text(s: &Snapshot, tight: bool) -> String {
    let mut parts = Vec::new();
    if tight {
        parts.push(format!("CPU {}", fmt_percent(s.cpu)));
        parts.push(format!("RAM {}", fmt_percent(s.mem_percent())));
    } else {
        parts.push(format!("CPU {}", fmt_percent(s.cpu)));
        if let Some(g) = s.gpu {
            parts.push(format!("GPU {}", fmt_percent(g)));
        }
        parts.push(format!("RAM {}", fmt_percent(s.mem_percent())));
    }
    if let Some(t) = s.hottest() {
        parts.push(fmt_temp(Some(t)));
    }
    parts.join(" · ")
}

/// The status bar item: the short line, and the details on click.
pub struct StatsItem {
    open: bool,
    tight: bool,
    _observe: Vec<Subscription>,
}

impl StatsItem {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self {
            open: false,
            tight: false,
            _observe: vec![
                cx.observe_global::<SysStats>(|_, cx| cx.notify()),
                cx.observe_global::<crate::state::UiPrefsStore>(|_, cx| cx.notify()),
            ],
        }
    }

    /// Shorter text in narrow windows.
    pub fn set_tight(&mut self, tight: bool, cx: &mut Context<Self>) {
        if self.tight != tight {
            self.tight = tight;
            cx.notify();
        }
    }
}

impl Render for StatsItem {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !shown(cx) {
            return div().into_any_element();
        }
        let Some(snap) = latest(cx) else {
            return div().into_any_element();
        };
        let text = compact_text(&snap, self.tight);
        let weak = cx.entity().downgrade();
        Popover::new("system-stats")
            .anchor(gpui_kit::Anchor::BottomRight)
            .trigger(
                Button::new("system-stats-button")
                    .ghost()
                    .xsmall()
                    .label(text.clone())
                    .tooltip("Show CPU, GPU, memory, temperature, disk and network"),
            )
            .open(self.open)
            .on_open_change(move |open, _, cx| {
                let open = *open;
                weak.update(cx, |this, cx| {
                    this.open = open;
                    cx.notify();
                })
                .ok();
            })
            .content(|_, _, cx| details(cx))
            .into_any_element()
    }
}

/// The popover: every value with a bar and its last two minutes.
fn details(cx: &App) -> AnyElement {
    let Some(s) = latest(cx) else {
        return div().child("Reading…").into_any_element();
    };
    let hist = history(cx);
    let muted = cx.theme().muted_foreground;
    let series =
        |f: &dyn Fn(&Snapshot) -> Option<f32>| -> Vec<Option<f32>> { hist.iter().map(f).collect() };
    let net_max = hist
        .iter()
        .map(|h| h.net_rx.max(h.net_tx))
        .max()
        .unwrap_or(0)
        .max(1);
    let mut rows: Vec<AnyElement> = vec![
        stat_row(
            "CPU",
            fmt_percent(s.cpu),
            format!("{} cores", s.cpu_cores),
            Some(s.cpu / 100.),
            series(&|h| Some(h.cpu / 100.)),
            cx,
        ),
        stat_row(
            "GPU",
            s.gpu.map(fmt_percent).unwrap_or_else(|| "—".into()),
            if s.gpu.is_some() {
                String::new()
            } else {
                "not given by this computer".into()
            },
            s.gpu.map(|g| g / 100.),
            series(&|h| h.gpu.map(|g| g / 100.)),
            cx,
        ),
        stat_row(
            "Memory",
            fmt_percent(s.mem_percent()),
            format!(
                "{} of {}{}",
                fmt_bytes(s.mem_used),
                fmt_bytes(s.mem_total),
                if s.swap_used > 0 {
                    format!(" · swap {}", fmt_bytes(s.swap_used))
                } else {
                    String::new()
                }
            ),
            Some(s.mem_percent() / 100.),
            series(&|h| Some(h.mem_percent() / 100.)),
            cx,
        ),
        stat_row(
            "CPU temp",
            fmt_temp(s.cpu_temp),
            if s.cpu_temp.is_some() {
                String::new()
            } else {
                "not given by this computer".into()
            },
            s.cpu_temp.map(|t| t / 110.),
            series(&|h| h.cpu_temp.map(|t| t / 110.)),
            cx,
        ),
        stat_row(
            "GPU temp",
            fmt_temp(s.gpu_temp),
            if s.gpu_temp.is_some() {
                String::new()
            } else {
                "not given by this computer".into()
            },
            s.gpu_temp.map(|t| t / 110.),
            series(&|h| h.gpu_temp.map(|t| t / 110.)),
            cx,
        ),
        stat_row(
            "Disk",
            fmt_percent(s.disk_percent()),
            format!(
                "{} of {} used on {}",
                fmt_bytes(s.disk_used),
                fmt_bytes(s.disk_total),
                s.disk_mount
            ),
            Some(s.disk_percent() / 100.),
            Vec::new(),
            cx,
        ),
        stat_row(
            "Network",
            format!("↓ {}", fmt_rate(s.net_rx)),
            format!("↑ {}", fmt_rate(s.net_tx)),
            None,
            hist.iter()
                .map(|h| Some(h.net_rx.max(h.net_tx) as f32 / net_max as f32))
                .collect(),
            cx,
        ),
    ];
    rows.push(
        div()
            .pt_1()
            .text_xs()
            .text_color(muted)
            .child(format!(
                "Every {} s · the graphs show the last {} s. Settings ▸ General turns this off.",
                EVERY.as_secs(),
                EVERY.as_secs() as usize * sysmon::HISTORY
            ))
            .into_any_element(),
    );
    v_flex()
        .w(px(400.))
        .gap_2()
        .text_sm()
        .children(rows)
        .into_any_element()
}

/// Colour for a share: the accent, orange past 85% (never red/green).
fn level_color(frac: f32, cx: &App) -> Hsla {
    if frac >= 0.85 {
        crate::theme::modified(cx)
    } else {
        crate::theme::accent(cx)
    }
}

fn stat_row(
    label: &'static str,
    value: String,
    note: String,
    frac: Option<f32>,
    series: Vec<Option<f32>>,
    cx: &App,
) -> AnyElement {
    let muted = cx.theme().muted_foreground;
    let track = crate::theme::hairline(cx);
    let fg = cx.theme().foreground;
    h_flex()
        .gap_3()
        .items_center()
        .child(
            v_flex()
                .w(px(170.))
                .flex_none()
                .child(
                    h_flex()
                        .gap_2()
                        .child(div().w(px(70.)).text_color(muted).child(label))
                        .child(div().text_color(fg).child(value)),
                )
                .when(!note.is_empty(), |d| {
                    d.child(
                        div()
                            .text_xs()
                            .text_color(muted)
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .text_ellipsis()
                            .child(note),
                    )
                })
                .when_some(frac, |d, f| {
                    let f = f.clamp(0., 1.);
                    d.child(
                        div()
                            .mt_1()
                            .h(px(4.))
                            .w_full()
                            .rounded(px(2.))
                            .bg(track)
                            .child(
                                div()
                                    .h_full()
                                    .w(relative(f))
                                    .rounded(px(2.))
                                    .bg(level_color(f, cx)),
                            ),
                    )
                }),
        )
        .child(sparkline(&series, cx))
        .into_any_element()
}

/// One thin bar per sample, newest on the right.
fn sparkline(series: &[Option<f32>], cx: &App) -> AnyElement {
    const H: f32 = 28.;
    let accent = crate::theme::accent(cx);
    let empty = crate::theme::hairline(cx);
    let pad = sysmon::HISTORY.saturating_sub(series.len());
    h_flex()
        .flex_1()
        .h(px(H))
        .items_end()
        .gap(px(1.))
        .children((0..pad).map(|_| div().w(px(2.)).h(px(1.)).bg(empty).into_any_element()))
        .children(series.iter().map(|v| {
            match v {
                Some(v) => div()
                    .w(px(2.))
                    .h(px((v.clamp(0., 1.) * H).max(1.)))
                    .bg(accent.opacity(0.8))
                    .into_any_element(),
                None => div().w(px(2.)).h(px(1.)).bg(empty).into_any_element(),
            }
        }))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_line() {
        let s = Snapshot {
            cpu: 23.4,
            gpu: Some(4.0),
            mem_used: 61,
            mem_total: 100,
            cpu_temp: Some(54.2),
            gpu_temp: Some(48.0),
            ..Default::default()
        };
        assert_eq!(compact_text(&s, false), "CPU 23% · GPU 4% · RAM 61% · 54°C");
        assert_eq!(compact_text(&s, true), "CPU 23% · RAM 61% · 54°C");
        let none = Snapshot {
            mem_total: 1,
            ..Default::default()
        };
        assert_eq!(compact_text(&none, false), "CPU 0% · RAM 0%");
    }
}
