//! Each running agent's tokens and time, and which ones look stuck.
//!
//! Every [`EVERY`] the store lists the agents of all open repository tabs
//! (terminal tabs that run one, and agent chats that started), finds each
//! one's own session log ([`logs`]) and reads what was added to it, off the
//! main thread. The status bar's agents item, its popover, the terminal's
//! Agents overview and the chat's composer show the result; an agent that
//! starts to look stuck notifies once (Settings ▸ Terminal ▸
//! Notifications).
//!
//! Tokens come only from the agents' own logs (and, in the chat, from ACP
//! `usage_update`, which gives the context and, when the agent sends it,
//! the cost). Where neither exists, the figures say "unknown" and why.

pub mod clock;
pub mod logs;
mod view;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use gpui_kit::{App, BorrowAppContext as _, Global, Task};
use parking_lot::Mutex;

use crate::agent_alerts::AgentTarget;
pub use clock::{AgentClock, Phase, fmt_duration, fmt_tokens};
pub use logs::{AgentKind, LogFacts, Match, Usage};
pub use view::UsageItem;

/// How often logs are read again.
pub const EVERY: Duration = Duration::from_secs(3);

/// How often a log that wasn't found is looked for again.
const FIND_AGAIN: Duration = Duration::from_secs(15);

/// The context and cost an ACP agent reported (`usage_update`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct AcpUsage {
    /// Tokens in the context now.
    pub used: u64,
    /// The context window.
    pub size: u64,
    /// What the session cost so far, and in what (`USD`, `credits`).
    pub cost: Option<(f64, String)>,
}

impl AcpUsage {
    /// The `update` of a `session/update` notification, when it is a
    /// `usage_update`.
    pub fn from_update(update: &serde_json::Value) -> Option<Self> {
        if update.get("sessionUpdate")?.as_str()? != "usage_update" {
            return None;
        }
        let cost = update.get("cost").and_then(|c| {
            Some((
                c.get("amount")?.as_f64()?,
                c.get("currency")?.as_str()?.to_string(),
            ))
        });
        Some(Self {
            used: update.get("used").and_then(|v| v.as_u64()).unwrap_or(0),
            size: update.get("size").and_then(|v| v.as_u64()).unwrap_or(0),
            cost,
        })
    }
}

/// `$0.05`, `12.40 credits`.
pub fn fmt_cost(amount: f64, currency: &str) -> String {
    match currency {
        "USD" => format!("${amount:.2}"),
        "EUR" => format!("€{amount:.2}"),
        "GBP" => format!("£{amount:.2}"),
        c => format!("{amount:.2} {c}"),
    }
}

/// One running agent, as its tab or chat sees it.
#[derive(Debug, Clone)]
pub struct LiveAgent {
    pub key: String,
    /// The repository tab it belongs to.
    pub repo_path: PathBuf,
    /// The repository's folder name.
    pub repo: String,
    /// Its worktree's branch or folder.
    pub place: String,
    /// `Claude Code`, `Codex`.
    pub agent: String,
    pub target: AgentTarget,
    pub clock: AgentClock,
    pub probe: logs::Probe,
    pub acp: Option<AcpUsage>,
}

/// What its log said.
#[derive(Debug, Clone)]
pub struct LogStatus {
    pub path: PathBuf,
    pub matched: Match,
    pub facts: LogFacts,
    pub modified: Option<SystemTime>,
}

/// One agent's line in the views.
#[derive(Debug, Clone)]
pub struct Row {
    pub live: LiveAgent,
    pub log: Option<LogStatus>,
    /// It has worked this long without progress.
    pub stuck: Option<Duration>,
}

impl Row {
    pub fn usage(&self) -> Option<Usage> {
        self.log.as_ref().map(|l| l.facts.usage)
    }

    /// `1.2M tokens`, or why it isn't known.
    pub fn tokens_text(&self) -> String {
        match (&self.log, self.live.probe.kind) {
            (Some(l), _) => fmt_tokens(l.facts.usage.total()),
            (None, AgentKind::Other) => "unknown".into(),
            (None, _) => "no log yet".into(),
        }
    }

    /// Why the tokens are unknown, or where they came from.
    pub fn source_text(&self) -> String {
        match (&self.log, self.live.probe.kind) {
            (Some(l), _) => {
                let how = match l.matched {
                    Match::Exact => "its session log",
                    Match::ByFolder => "the newest session log of its folder",
                };
                format!("From {how}: {}", l.path.display())
            }
            (None, AgentKind::Other) => {
                "Fuji reads tokens from the session logs of Claude Code, Codex and Gemini CLI; \
                 this agent keeps none Fuji knows."
                    .into()
            }
            (None, kind) => format!(
                "No session log of this agent found under {} since it started.",
                kind.log_place()
            ),
        }
    }

    /// The last sign of progress fuji can watch, if any.
    fn progress(&self, now: Instant) -> Option<Instant> {
        let log = self
            .log
            .as_ref()
            .and_then(|l| l.modified)
            .map(|m| clock::instant_of(m, now));
        match (self.live.clock.progress(), log) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (a, b) => a.or(b),
        }
    }

    /// Whether fuji has something to watch for "stuck".
    pub fn watchable(&self) -> bool {
        self.live.clock.progress().is_some() || self.log.is_some()
    }
}

/// The key of an agent: its repository tab and which agent there.
pub fn key(repo: &Path, target: AgentTarget) -> String {
    match target {
        AgentTarget::Terminal(id) => format!("{}#terminal-{id}", repo.display()),
        AgentTarget::Chat => format!("{}#chat", repo.display()),
    }
}

/// A log reader kept between refreshes.
struct Tracked {
    probe: logs::Probe,
    reader: Option<(logs::LogReader, Match)>,
    looked: Option<Instant>,
}

#[derive(Default)]
pub struct AgentUsage {
    rows: Vec<Row>,
    readers: Arc<Mutex<HashMap<String, Tracked>>>,
    /// Agents that were told about as stuck (until they move again).
    told: HashSet<String>,
    reading: bool,
    _timer: Option<Task<()>>,
}

impl Global for AgentUsage {}

pub fn init(cx: &mut App) {
    cx.set_global(AgentUsage::default());
    let timer = cx.spawn(async move |cx| {
        loop {
            cx.background_executor().timer(EVERY).await;
            cx.update(tick);
        }
    });
    cx.update_global::<AgentUsage, _>(|s, _| s._timer = Some(timer));
}

/// Every agent's row, in tab order.
pub fn rows(cx: &App) -> Vec<Row> {
    cx.try_global::<AgentUsage>()
        .map(|s| s.rows.clone())
        .unwrap_or_default()
}

/// The row of one agent.
pub fn row(cx: &App, key: &str) -> Option<Row> {
    cx.try_global::<AgentUsage>()?
        .rows
        .iter()
        .find(|r| r.live.key == key)
        .cloned()
}

/// How long an agent may work without progress before it looks stuck
/// (Settings ▸ Terminal); zero: never.
pub fn threshold(cx: &App) -> Duration {
    Duration::from_secs(u64::from(crate::state::ui_prefs(cx).general.agent_stuck_minutes) * 60)
}

/// The agents of every open repository tab.
fn live_agents(cx: &App) -> Vec<LiveAgent> {
    let mut out = Vec::new();
    for r in crate::workspace::open_repos(cx) {
        let rv = r.view.read(cx);
        let model = rv.model();
        let repo_path = rv.repo().workdir.clone();
        let repo = repo_path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let worktrees = &model.worktrees;
        let panel = rv.terminal_panel().read(cx);
        for a in panel.agent_details(cx) {
            let target = AgentTarget::Terminal(a.id);
            out.push(LiveAgent {
                key: key(&repo_path, target),
                repo_path: repo_path.clone(),
                repo: repo.clone(),
                place: crate::terminal::worktree_label(worktrees, &a.cwd),
                agent: a.name,
                target,
                probe: logs::Probe {
                    kind: AgentKind::guess(&a.program),
                    cwd: a.cwd,
                    since: a.clock.started_at,
                    session: a.session,
                    log: a.log,
                },
                clock: a.clock,
                acp: None,
            });
        }
        let chat = rv.agent_chat().read(cx);
        if let Some(c) = chat.usage_details() {
            let target = AgentTarget::Chat;
            out.push(LiveAgent {
                key: key(&repo_path, target),
                repo_path: repo_path.clone(),
                repo: repo.clone(),
                place: crate::terminal::worktree_label(worktrees, &c.workdir),
                agent: c.name,
                target,
                probe: logs::Probe {
                    kind: AgentKind::guess(&c.command),
                    cwd: c.workdir,
                    since: c.clock.started_at,
                    session: c.session,
                    log: None,
                },
                clock: c.clock,
                acp: c.acp,
            });
        }
    }
    out
}

fn tick(cx: &mut App) {
    let Some(store) = cx.try_global::<AgentUsage>() else {
        return;
    };
    if store.reading {
        return;
    }
    let live = live_agents(cx);
    if live.is_empty() && store.rows.is_empty() {
        store.readers.lock().clear();
        return;
    }
    let readers = store.readers.clone();
    cx.update_global::<AgentUsage, _>(|s, _| s.reading = true);
    let probes: Vec<(String, logs::Probe)> = live
        .iter()
        .map(|a| (a.key.clone(), a.probe.clone()))
        .collect();
    let work = cx
        .background_executor()
        .spawn(async move { read_logs(&readers, probes) });
    cx.spawn(async move |cx| {
        let logs = work.await;
        cx.update(|cx| finish(live, logs, cx));
    })
    .detach();
}

/// Finds and reads each agent's log (off the main thread).
fn read_logs(
    readers: &Mutex<HashMap<String, Tracked>>,
    probes: Vec<(String, logs::Probe)>,
) -> HashMap<String, LogStatus> {
    let now = Instant::now();
    let mut map = readers.lock();
    let keys: HashSet<&String> = probes.iter().map(|(k, _)| k).collect();
    map.retain(|k, _| keys.contains(k));
    let mut out = HashMap::new();
    for (key, probe) in probes {
        let t = map.entry(key.clone()).or_insert_with(|| Tracked {
            probe: probe.clone(),
            reader: None,
            looked: None,
        });
        // A new session (another chat, a resumed one): find its log again.
        let changed = t.probe.session != probe.session
            || t.probe.log != probe.log
            || t.probe.since != probe.since
            || t.probe.kind != probe.kind;
        if changed {
            *t = Tracked {
                probe: probe.clone(),
                reader: None,
                looked: None,
            };
        }
        // A log matched by folder may be replaced by the exact one later.
        let exact = matches!(t.reader, Some((_, Match::Exact)));
        let due = t.looked.is_none_or(|l| now.duration_since(l) >= FIND_AGAIN);
        if !exact && due {
            t.looked = Some(now);
            if let Some((path, matched)) = logs::find_log(&probe) {
                let same = t.reader.as_ref().is_some_and(|(r, _)| r.path == path);
                if !same && let Some(reader) = logs::LogReader::new(probe.kind, path) {
                    t.reader = Some((reader, matched));
                } else if same && let Some((_, m)) = t.reader.as_mut() {
                    *m = matched;
                }
            }
        }
        if let Some((reader, matched)) = t.reader.as_mut() {
            if reader.refresh() {
                out.insert(
                    key,
                    LogStatus {
                        path: reader.path.clone(),
                        matched: *matched,
                        facts: reader.facts.clone(),
                        modified: reader.modified,
                    },
                );
            } else {
                t.reader = None;
            }
        }
    }
    out
}

fn finish(live: Vec<LiveAgent>, mut logs: HashMap<String, LogStatus>, cx: &mut App) {
    let now = Instant::now();
    let threshold = threshold(cx);
    let rows: Vec<Row> = live
        .into_iter()
        .map(|live| {
            let log = logs.remove(&live.key);
            let mut row = Row {
                live,
                log,
                stuck: None,
            };
            row.stuck = clock::stuck_for(
                row.live.clock.phase(),
                row.live.clock.phase_since(),
                row.progress(now),
                now,
                threshold,
            );
            row
        })
        .collect();
    let mut newly = Vec::new();
    cx.update_global::<AgentUsage, _>(|s, _| {
        s.reading = false;
        for r in &rows {
            if r.stuck.is_some() {
                if s.told.insert(r.live.key.clone()) {
                    newly.push(r.clone());
                }
            } else {
                s.told.remove(&r.live.key);
            }
        }
        let keys: HashSet<&String> = rows.iter().map(|r| &r.live.key).collect();
        s.told.retain(|k| keys.contains(k));
        s.rows = rows;
    });
    if crate::state::ui_prefs(cx).general.notify_agent_stuck {
        for r in newly {
            tell_stuck(&r, cx);
        }
    }
}

/// `Claude Code may be stuck`.
pub fn stuck_title(r: &Row) -> String {
    format!("{} may be stuck", r.live.agent)
}

/// `fuji · agent/fix: working 12 m with no progress (Bash: cargo test)`.
pub fn stuck_body(r: &Row) -> String {
    let place = if r.live.place.is_empty() || r.live.place == r.live.repo {
        r.live.repo.clone()
    } else {
        format!("{} · {}", r.live.repo, r.live.place)
    };
    let quiet = r.stuck.map(fmt_duration).unwrap_or_default();
    let step = r
        .log
        .as_ref()
        .and_then(|l| l.facts.last_step.clone())
        .map(|s| format!(" (last step: {s})"))
        .unwrap_or_default();
    format!("{place}: working {quiet} with no progress{step}")
}

fn tell_stuck(r: &Row, cx: &mut App) {
    let Some(repo) = crate::workspace::open_repos(cx)
        .into_iter()
        .find(|o| o.view.read(cx).repo().workdir == r.live.repo_path)
    else {
        return;
    };
    crate::workspace::notify_agent(
        &repo,
        r.live.target,
        &stuck_title(r),
        &stuck_body(r),
        &format!("stuck:{}", r.live.key),
        cx,
    );
}

/// Shows the agent of `row` (its repository tab first), once the current
/// event is done (it may come from inside that window).
pub fn show(row: &Row, cx: &mut App) {
    let repo_path = row.live.repo_path.clone();
    let target = row.live.target;
    cx.defer(move |cx| {
        let Some(repo) = crate::workspace::open_repos(cx)
            .into_iter()
            .find(|o| o.view.read(cx).repo().workdir == repo_path)
        else {
            return;
        };
        crate::workspace::show_agent_in(&repo, target, cx);
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn row(kind: AgentKind, log: Option<LogStatus>) -> Row {
        let now = Instant::now();
        Row {
            live: LiveAgent {
                key: "k".into(),
                repo_path: "/r/fuji".into(),
                repo: "fuji".into(),
                place: "agent/fix".into(),
                agent: "Claude Code".into(),
                target: AgentTarget::Terminal(2),
                clock: AgentClock::new(now),
                probe: logs::Probe {
                    kind,
                    cwd: "/r/fuji".into(),
                    since: SystemTime::now(),
                    session: None,
                    log: None,
                },
                acp: None,
            },
            log,
            stuck: None,
        }
    }

    #[test]
    fn reads_acp_usage_updates() {
        let u = AcpUsage::from_update(&json!({
            "sessionUpdate": "usage_update", "used": 53000, "size": 200000,
            "cost": {"amount": 0.045, "currency": "USD"}
        }))
        .unwrap();
        assert_eq!((u.used, u.size), (53000, 200000));
        assert_eq!(u.cost, Some((0.045, "USD".into())));
        assert!(AcpUsage::from_update(&json!({"sessionUpdate": "plan"})).is_none());
        let bare =
            AcpUsage::from_update(&json!({"sessionUpdate": "usage_update", "used": 1, "size": 2}))
                .unwrap();
        assert_eq!(bare.cost, None);
        assert_eq!(fmt_cost(0.05, "USD"), "$0.05");
        assert_eq!(fmt_cost(12.4, "credits"), "12.40 credits");
    }

    #[test]
    fn texts() {
        let none = row(AgentKind::Other, None);
        assert_eq!(none.tokens_text(), "unknown");
        assert!(none.source_text().contains("keeps none"));
        let waiting = row(AgentKind::Codex, None);
        assert_eq!(waiting.tokens_text(), "no log yet");
        assert!(waiting.source_text().contains("~/.codex/sessions"));
        let mut facts = LogFacts::default();
        facts.usage.output = 1_500;
        facts.last_step = Some("Bash: cargo test".into());
        let mut with = row(
            AgentKind::Claude,
            Some(LogStatus {
                path: "/h/.claude/projects/x/s.jsonl".into(),
                matched: Match::ByFolder,
                facts,
                modified: None,
            }),
        );
        assert_eq!(with.tokens_text(), "1.5k");
        assert!(
            with.source_text()
                .starts_with("From the newest session log of its folder")
        );
        with.stuck = Some(Duration::from_secs(12 * 60));
        assert_eq!(stuck_title(&with), "Claude Code may be stuck");
        assert_eq!(
            stuck_body(&with),
            "fuji · agent/fix: working 12 m with no progress (last step: Bash: cargo test)"
        );
        assert_eq!(key(Path::new("/r/fuji"), AgentTarget::Chat), "/r/fuji#chat");
    }
}
