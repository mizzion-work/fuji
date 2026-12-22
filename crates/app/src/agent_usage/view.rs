//! The status bar's agents item and its popover: every running agent of
//! every open repository, with its time, tokens and whether it looks
//! stuck.

use std::time::Instant;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::popover::Popover;
use gpui_kit::component::{ActiveTheme as _, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, Context, InteractiveElement as _, IntoElement, ParentElement as _, Render,
    StatefulInteractiveElement as _, Styled as _, Subscription, WeakEntity, Window, div, px,
};

use super::{AgentUsage, Phase, Row, fmt_cost, fmt_duration, fmt_tokens, rows};

/// The status bar shows the item (while agents run).
pub fn shown(cx: &App) -> bool {
    crate::state::ui_prefs(cx).general.agent_usage_in_status_bar
}

/// `◐ 3 agents · 1.2M tok · ⚠ 1 may be stuck`.
pub fn compact_text(rows: &[Row], tight: bool) -> String {
    let n = rows.len();
    let mut parts = vec![if tight {
        format!("◐ {n}")
    } else if n == 1 {
        "◐ 1 agent".to_string()
    } else {
        format!("◐ {n} agents")
    }];
    let known: Vec<u64> = rows
        .iter()
        .filter_map(|r| r.usage().map(|u| u.total()))
        .collect();
    if !known.is_empty() {
        parts.push(format!("{} tok", fmt_tokens(known.iter().sum())));
    }
    let stuck = rows.iter().filter(|r| r.stuck.is_some()).count();
    if stuck > 0 {
        parts.push(if tight {
            format!("⚠ {stuck}")
        } else {
            format!("⚠ {stuck} may be stuck")
        });
    }
    parts.join(" · ")
}

/// The popover's first line.
pub fn summary(rows: &[Row]) -> String {
    let count = |p: Phase| rows.iter().filter(|r| r.live.clock.phase() == p).count();
    let mut parts = vec![format!(
        "{} running",
        if rows.len() == 1 {
            "1 agent".to_string()
        } else {
            format!("{} agents", rows.len())
        }
    )];
    for (n, word) in [
        (count(Phase::Working), "working"),
        (count(Phase::NeedsYou), "need you"),
        (
            rows.iter().filter(|r| r.stuck.is_some()).count(),
            "may be stuck",
        ),
    ] {
        if n > 0 {
            parts.push(format!("{n} {word}"));
        }
    }
    parts.join(" · ")
}

/// `◐ working 4 m`, `? needs you 2 m`, `⚠ may be stuck: no progress 12 m`.
pub fn state_text(r: &Row, now: Instant) -> String {
    if let Some(quiet) = r.stuck {
        return format!("⚠ may be stuck: no progress {}", fmt_duration(quiet));
    }
    let phase = r.live.clock.phase();
    let since = fmt_duration(now.saturating_duration_since(r.live.clock.phase_since()));
    format!("{} {} {since}", phase.glyph(), phase.word())
}

/// `worked 12 m of 40 m`.
pub fn time_text(r: &Row, now: Instant) -> String {
    format!(
        "worked {} of {}",
        fmt_duration(r.live.clock.working(now)),
        fmt_duration(r.live.clock.running(now))
    )
}

/// `in 12k · cache 1.1M · out 40k · 32 requests`, the model, the context
/// and the cost; or why the tokens are unknown.
pub fn token_detail(r: &Row) -> String {
    let mut parts = Vec::new();
    if let Some(l) = &r.log {
        let u = l.facts.usage;
        parts.push(format!("in {}", fmt_tokens(u.input)));
        if u.cache_read + u.cache_write > 0 {
            parts.push(format!(
                "cache {}",
                fmt_tokens(u.cache_read + u.cache_write)
            ));
        }
        parts.push(format!("out {}", fmt_tokens(u.output)));
        if u.requests > 0 {
            parts.push(format!(
                "{} request{}",
                u.requests,
                if u.requests == 1 { "" } else { "s" }
            ));
        }
        if let Some(m) = &l.facts.model {
            parts.push(m.clone());
        }
    }
    let ctx = match (&r.live.acp, &r.log) {
        (Some(a), _) if a.size > 0 => Some((a.used, Some(a.size))),
        (_, Some(l)) => l.facts.context.map(|c| (c, l.facts.context_window)),
        _ => None,
    };
    match ctx {
        Some((used, Some(size))) => {
            parts.push(format!("context {}/{}", fmt_tokens(used), fmt_tokens(size)))
        }
        Some((used, None)) => parts.push(format!("context {}", fmt_tokens(used))),
        None => {}
    }
    if let Some((amount, currency)) = r.live.acp.as_ref().and_then(|a| a.cost.as_ref()) {
        parts.push(fmt_cost(*amount, currency));
    }
    if parts.is_empty() {
        return r.source_text();
    }
    parts.join(" · ")
}

/// The status bar item: the short line, and every agent on click.
pub struct UsageItem {
    open: bool,
    tight: bool,
    _observe: Vec<Subscription>,
}

impl UsageItem {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self {
            open: false,
            tight: false,
            _observe: vec![
                cx.observe_global::<AgentUsage>(|_, cx| cx.notify()),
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

impl Render for UsageItem {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let all = rows(cx);
        if !shown(cx) || all.is_empty() {
            return div().into_any_element();
        }
        let text = compact_text(&all, self.tight);
        let stuck = all.iter().any(|r| r.stuck.is_some());
        let weak = cx.entity().downgrade();
        let button = Button::new("agent-usage-button")
            .ghost()
            .xsmall()
            .label(text)
            .tooltip("Each agent's time and tokens, and which ones look stuck");
        Popover::new("agent-usage")
            .anchor(gpui_kit::Anchor::BottomRight)
            .trigger(if stuck {
                button.text_color(crate::theme::modified(cx))
            } else {
                button
            })
            .open(self.open)
            .on_open_change(move |open, _, cx| {
                let open = *open;
                weak.update(cx, |this, cx| {
                    this.open = open;
                    cx.notify();
                })
                .ok();
            })
            .content({
                let weak = cx.entity().downgrade();
                move |_, _, cx| details(weak.clone(), cx)
            })
            .into_any_element()
    }
}

/// The popover: one block per agent; a click shows that agent and closes
/// the popover.
fn details(item: WeakEntity<UsageItem>, cx: &App) -> AnyElement {
    let all = rows(cx);
    let now = Instant::now();
    let theme = cx.theme();
    let muted = theme.muted_foreground;
    let fg = theme.foreground;
    let warn = crate::theme::modified(cx);
    let threshold = super::threshold(cx);
    let mut list = v_flex().gap_1();
    for (ix, r) in all.iter().enumerate() {
        let place = if r.live.place.is_empty() || r.live.place == r.live.repo {
            r.live.repo.clone()
        } else {
            format!("{} · {}", r.live.repo, r.live.place)
        };
        let step = r
            .log
            .as_ref()
            .and_then(|l| l.facts.last_step.clone())
            .map(|s| {
                let open = r.log.as_ref().is_some_and(|l| l.facts.step_open);
                format!("{} {s}", if open { "running" } else { "last step" })
            });
        let state_color = if r.stuck.is_some() { warn } else { muted };
        let watch_note = (!r.watchable() && !threshold.is_zero()).then(|| {
            "Can't tell whether it's stuck: no session log or hooks to watch.".to_string()
        });
        let row = r.clone();
        let item = item.clone();
        list = list.child(
            v_flex()
                .id(("agent-usage-row", ix))
                .gap_0p5()
                .py_1p5()
                .px_1()
                .rounded_md()
                .border_b_1()
                .border_color(crate::theme::hairline(cx))
                .cursor_pointer()
                .hover(|s| s.bg(cx.theme().list_hover))
                .on_click(move |_, _, cx| {
                    item.update(cx, |this, cx| {
                        this.open = false;
                        cx.notify();
                    })
                    .ok();
                    super::show(&row, cx);
                })
                .child(
                    h_flex()
                        .gap_2()
                        .child(
                            div()
                                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                .text_color(fg)
                                .child(r.live.agent.clone()),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .text_color(muted)
                                .child(place),
                        )
                        .child(div().flex_none().text_color(fg).child(r.tokens_text())),
                )
                .child(
                    h_flex()
                        .gap_2()
                        .text_xs()
                        .child(div().text_color(state_color).child(state_text(r, now)))
                        .child(div().text_color(muted).child(time_text(r, now))),
                )
                .child(div().text_xs().text_color(muted).child(token_detail(r)))
                .when_some(step, |d, s| {
                    d.child(
                        div()
                            .text_xs()
                            .text_color(muted)
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .child(s),
                    )
                })
                .when_some(watch_note, |d, n| {
                    d.child(div().text_xs().text_color(muted).child(n))
                }),
        );
    }
    let foot = if threshold.is_zero() {
        "Stuck check is off (Settings ▸ Terminal). Click an agent to show it.".to_string()
    } else {
        format!(
            "“May be stuck” = working {} with nothing new in its session log or hooks. \
             Tokens come from each agent's own session log. Click an agent to show it.",
            fmt_duration(threshold)
        )
    };
    v_flex()
        .w(px(460.))
        .gap_2()
        .text_sm()
        .child(
            div()
                .font_weight(gpui_kit::FontWeight::MEDIUM)
                .child(summary(&all)),
        )
        .child(
            div()
                .id("agent-usage-list")
                .max_h(px(420.))
                .overflow_y_scroll()
                .child(list),
        )
        .child(div().text_xs().text_color(muted).child(foot))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent_alerts::AgentTarget;
    use crate::agent_usage::{AgentClock, AgentKind, LiveAgent, LogFacts, LogStatus, Match, logs};
    use std::time::{Duration, SystemTime};

    fn row(phase: Phase, tokens: Option<u64>, stuck: Option<u64>) -> Row {
        let t0 = Instant::now();
        let mut clock = AgentClock::new(t0);
        clock.set_phase(phase, t0);
        Row {
            live: LiveAgent {
                key: "k".into(),
                repo_path: "/r".into(),
                repo: "r".into(),
                place: "main".into(),
                agent: "Codex".into(),
                target: AgentTarget::Terminal(1),
                clock,
                probe: logs::Probe {
                    kind: AgentKind::Codex,
                    cwd: "/r".into(),
                    since: SystemTime::now(),
                    session: None,
                    log: None,
                },
                acp: None,
            },
            log: tokens.map(|t| {
                let mut facts = LogFacts::default();
                facts.usage.output = t;
                LogStatus {
                    path: "/x".into(),
                    matched: Match::Exact,
                    facts,
                    modified: None,
                }
            }),
            stuck: stuck.map(|m| Duration::from_secs(m * 60)),
        }
    }

    #[test]
    fn status_bar_text() {
        let rows = vec![
            row(Phase::Working, Some(1_000_000), None),
            row(Phase::Working, Some(200_000), Some(12)),
            row(Phase::Idle, None, None),
        ];
        assert_eq!(
            compact_text(&rows, false),
            "◐ 3 agents · 1.2M tok · ⚠ 1 may be stuck"
        );
        assert_eq!(compact_text(&rows, true), "◐ 3 · 1.2M tok · ⚠ 1");
        assert_eq!(compact_text(&rows[2..], false), "◐ 1 agent");
        assert_eq!(
            summary(&rows),
            "3 agents running · 2 working · 1 may be stuck"
        );
        let now = Instant::now();
        assert!(state_text(&rows[1], now).starts_with("⚠ may be stuck: no progress 12 m"));
        assert!(state_text(&rows[0], now).starts_with("◐ working"));
        assert!(token_detail(&rows[2]).contains("~/.codex/sessions"));
        assert_eq!(token_detail(&rows[0]), "in 0 · out 1.0M");
    }
}
