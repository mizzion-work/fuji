//! macOS desktop and Notification Center widgets (the WidgetKit extension
//! in `macos/widgets`, bundled as `Fuji.app/Contents/PlugIns`).
//!
//! Fuji writes `widget.json` into the app group container the extension
//! can read (`~/Library/Group Containers/<team>.com.mizzion-work.fuji`):
//! the agents of the open tabs (working, needs you, done), the board cards
//! of the shared repositories, and the system stats. When what agents do
//! changes it asks WidgetKit to reload at once; stats alone reload at most
//! every [`STATS_RELOAD`] (WidgetKit limits reloads per day).
//!
//! A widget's link (`fuji://agent?…`, `fuji://board?…`) comes back through
//! [`open_url`] and shows that agent or card.
//!
//! Only release builds know the team (`FUJI_TEAM_ID`); other builds write
//! nothing.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use gpui_kit::{App, BorrowAppContext as _, Global, Task};
use remote::proto::{Overview, State as CardState};
use serde::{Deserialize, Serialize};

/// How often Fuji looks at the agents.
const TICK: Duration = Duration::from_secs(3);
/// How often the board cards are read again (sooner when they change).
const BOARD_EVERY: Duration = Duration::from_secs(20);
/// Stats-only reloads: no more often than this.
const STATS_RELOAD: Duration = Duration::from_secs(15 * 60);
/// Stats-only file writes (the widget reads the file when it reloads).
const STATS_WRITE: Duration = Duration::from_secs(30);

pub const FILE_NAME: &str = "widget.json";

/// What the widget extension reads.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WidgetData {
    pub version: u32,
    /// Unix seconds when Fuji wrote it.
    pub at: i64,
    /// False once Fuji quit.
    pub running: bool,
    pub computer: String,
    pub counts: Counts,
    pub items: Vec<Item>,
    #[serde(default)]
    pub stats: Option<sysmon::Snapshot>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Counts {
    pub needs_you: usize,
    pub done: usize,
    pub working: usize,
    pub review: usize,
}

/// One agent or board card.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Item {
    pub id: String,
    /// The repository's folder name.
    pub repo: String,
    /// The worktree's branch or folder.
    pub place: String,
    pub title: String,
    /// "Claude Code", or empty.
    pub agent: String,
    pub state: ItemState,
    /// "? needs you", "✓ done" …: a glyph and a word, never colour alone.
    pub label: String,
    /// The question, or the last thing it said.
    pub detail: String,
    /// Unix seconds of the last change, when known.
    pub updated: i64,
    /// `fuji://…`: what a click shows.
    pub url: String,
}

/// Most urgent first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemState {
    NeedsYou,
    Done,
    Review,
    ChangesRequested,
    Working,
    Approved,
    Idle,
}

impl ItemState {
    pub fn label(self) -> &'static str {
        match self {
            ItemState::NeedsYou => "? needs you",
            ItemState::Done => "✓ done",
            ItemState::Review => "◉ in review",
            ItemState::ChangesRequested => "↺ changes requested",
            ItemState::Working => "◐ working",
            ItemState::Approved => "✓ approved",
            ItemState::Idle => "◦ idle",
        }
    }

    fn from_card(s: CardState) -> Option<ItemState> {
        Some(match s {
            CardState::NeedsInput => ItemState::NeedsYou,
            CardState::InReview => ItemState::Review,
            CardState::Approved => ItemState::Approved,
            CardState::ChangesRequested => ItemState::ChangesRequested,
            CardState::InProgress => ItemState::Working,
            CardState::NoChanges => return None,
        })
    }
}

/// An agent in an open tab, as the terminal panel or the chat reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveAgent {
    /// The repository tab's folder (what a click opens).
    pub tab_path: PathBuf,
    pub repo: String,
    /// The worktree's branch (the board key), when it has one.
    pub branch: Option<String>,
    pub place: String,
    pub agent: String,
    pub state: ItemState,
    /// `tab=<id>` or `chat=1`.
    pub target: String,
}

/// The board's cards with the folders their repositories live in.
pub struct Board {
    pub overview: Overview,
    /// Repository id → main worktree.
    pub workdirs: HashMap<String, PathBuf>,
}

/// Live agents first, then the board cards no live agent stands for,
/// most urgent first; a live agent takes its card's title.
pub fn merge(live: &[LiveAgent], board: Option<&Board>) -> Vec<Item> {
    let mut items: Vec<Item> = Vec::new();
    let mut covered: Vec<(String, String)> = Vec::new();
    let cards: HashMap<(String, String), &remote::proto::ItemSummary> = board
        .map(|b| {
            b.overview
                .repos
                .iter()
                .flat_map(|r| {
                    r.items
                        .iter()
                        .map(move |i| ((r.name.clone(), i.key.clone()), i))
                })
                .collect()
        })
        .unwrap_or_default();
    for (n, a) in live.iter().enumerate() {
        let card = a
            .branch
            .as_ref()
            .and_then(|b| cards.get(&(a.repo.clone(), b.clone())));
        if let Some(b) = &a.branch {
            covered.push((a.repo.clone(), b.clone()));
        }
        let (title, detail, updated) = match card {
            Some(c) => (
                c.title.clone(),
                c.question.clone().unwrap_or_else(|| first_line(&c.summary)),
                c.updated,
            ),
            None => (a.agent.clone(), String::new(), 0),
        };
        items.push(Item {
            id: format!("live-{n}-{}", a.target),
            repo: a.repo.clone(),
            place: a.place.clone(),
            title,
            agent: a.agent.clone(),
            state: a.state,
            label: a.state.label().into(),
            detail,
            updated,
            url: format!(
                "fuji://agent?repo={}&{}",
                encode(&a.tab_path.to_string_lossy()),
                a.target
            ),
        });
    }
    if let Some(b) = board {
        for r in &b.overview.repos {
            let Some(workdir) = b.workdirs.get(&r.id) else {
                continue;
            };
            for c in &r.items {
                if covered.contains(&(r.name.clone(), c.key.clone())) {
                    continue;
                }
                let Some(state) = ItemState::from_card(c.state) else {
                    continue;
                };
                items.push(Item {
                    id: format!("card-{}-{}", r.id, c.key),
                    repo: r.name.clone(),
                    place: c.key.clone(),
                    title: c.title.clone(),
                    agent: c.agent.clone(),
                    state,
                    label: state.label().into(),
                    detail: c.question.clone().unwrap_or_else(|| first_line(&c.summary)),
                    updated: c.updated,
                    url: format!(
                        "fuji://board?repo={}&key={}",
                        encode(&workdir.to_string_lossy()),
                        encode(&c.key)
                    ),
                });
            }
        }
    }
    items.sort_by_key(|i| (i.state, std::cmp::Reverse(i.updated)));
    items
}

pub fn counts(items: &[Item]) -> Counts {
    let n = |s: ItemState| items.iter().filter(|i| i.state == s).count();
    Counts {
        needs_you: n(ItemState::NeedsYou),
        done: n(ItemState::Done),
        working: n(ItemState::Working),
        review: n(ItemState::Review),
    }
}

fn first_line(s: &str) -> String {
    let line = s
        .lines()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("")
        .trim();
    if line.chars().count() > 160 {
        let cut: String = line.chars().take(159).collect();
        format!("{cut}…")
    } else {
        line.to_string()
    }
}

/// Percent-encodes everything but unreserved characters.
pub fn encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~' | b'/') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

pub fn decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && i + 2 < b.len()
            && let (Some(h), Some(l)) = (hex(b[i + 1]), hex(b[i + 2]))
        {
            out.push(h * 16 + l);
            i += 3;
            continue;
        }
        out.push(if b[i] == b'+' { b' ' } else { b[i] });
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex(c: u8) -> Option<u8> {
    (c as char).to_digit(16).map(|d| d as u8)
}

/// What a widget link asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Link {
    /// Just bring Fuji forward.
    Open,
    Agent {
        repo: PathBuf,
        target: crate::agent_alerts::AgentTarget,
    },
    Card {
        repo: PathBuf,
        key: String,
    },
}

pub fn parse_link(url: &str) -> Option<Link> {
    let rest = url.strip_prefix("fuji://")?;
    let (kind, query) = rest.split_once('?').unwrap_or((rest, ""));
    let params: HashMap<&str, String> = query
        .split('&')
        .filter_map(|kv| kv.split_once('='))
        .map(|(k, v)| (k, decode(v)))
        .collect();
    let repo = || {
        params
            .get("repo")
            .filter(|r| !r.is_empty())
            .map(PathBuf::from)
    };
    match kind.trim_end_matches('/') {
        "" | "open" => Some(Link::Open),
        "agent" => {
            let target = if params.contains_key("chat") {
                crate::agent_alerts::AgentTarget::Chat
            } else {
                crate::agent_alerts::AgentTarget::Terminal(params.get("tab")?.parse().ok()?)
            };
            Some(Link::Agent {
                repo: repo()?,
                target,
            })
        }
        "board" => Some(Link::Card {
            repo: repo()?,
            key: params.get("key").filter(|k| !k.is_empty())?.clone(),
        }),
        _ => None,
    }
}

/// Shows what a widget link points at.
pub fn open_url(url: &str, cx: &mut App) {
    match parse_link(url) {
        Some(Link::Open) => cx.activate(true),
        Some(Link::Agent { repo, target }) => crate::workspace::show_repo_at(
            repo,
            move |rv, window, cx| rv.show_agent(target, window, cx),
            cx,
        ),
        Some(Link::Card { repo, key }) => {
            crate::workspace::show_repo_at(repo, move |rv, _, cx| rv.show_board_item(key, cx), cx)
        }
        None => log::warn!("widgets: unknown link {url}"),
    }
}

// ── Writing the file ────────────────────────────────────────────────────

/// The app group the extension shares (release builds only).
pub fn app_group() -> Option<String> {
    let team = option_env!("FUJI_TEAM_ID")?.trim();
    (!team.is_empty() && cfg!(target_os = "macos")).then(|| format!("{team}.com.mizzion-work.fuji"))
}

/// The app group's container, as macOS hands it out (creating it the way
/// the sandboxed extension expects).
fn group_dir() -> Option<PathBuf> {
    static DIR: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();
    DIR.get_or_init(|| {
        let group = app_group()?;
        #[cfg(target_os = "macos")]
        {
            use objc2_foundation::{NSFileManager, NSString};
            let fm = NSFileManager::defaultManager();
            let url =
                fm.containerURLForSecurityApplicationGroupIdentifier(&NSString::from_str(&group))?;
            url.path().map(|p| PathBuf::from(p.to_string()))
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = group;
            None
        }
    })
    .clone()
}

/// The widgets need numbers: Fuji writes the file and the setting is on.
pub fn wants_stats(cx: &App) -> bool {
    group_dir().is_some() && crate::state::ui_prefs(cx).general.widgets
}

#[derive(Default)]
pub struct Widgets {
    board: Option<std::sync::Arc<Board>>,
    board_read: Option<Instant>,
    board_fp: Option<u64>,
    board_busy: bool,
    /// What the last file said about agents (stats left out).
    last_items: Option<(Counts, Vec<Item>)>,
    last_write: Option<Instant>,
    last_reload: Option<Instant>,
    _timer: Option<Task<()>>,
}

impl Global for Widgets {}

pub fn init(cx: &mut App) {
    if group_dir().is_none() {
        return;
    }
    cx.set_global(Widgets::default());
    let timer = cx.spawn(async move |cx| {
        loop {
            cx.background_executor().timer(TICK).await;
            cx.update(tick);
        }
    });
    cx.update_global::<Widgets, _>(|w, _| w._timer = Some(timer));
    cx.on_app_quit(|cx| {
        if cx.try_global::<Widgets>().is_some() && crate::state::ui_prefs(cx).general.widgets {
            write(&data(cx, false));
            reload();
        }
        async {}
    })
    .detach();
}

/// The agents of every open tab.
fn live_agents(cx: &App) -> Vec<LiveAgent> {
    let mut out = Vec::new();
    for r in crate::workspace::open_repos(cx) {
        let rv = r.view.read(cx);
        let model = rv.model();
        let repo = model
            .repo
            .workdir
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let worktrees = &model.worktrees;
        let home = |dir: &Path| crate::terminal::worktree_root(worktrees, dir);
        let branch_of = |root: &Path| {
            worktrees
                .iter()
                .find(|w| w.path == root)
                .and_then(|w| w.branch.clone())
        };
        let attention = rv.agent_attention();
        let panel = rv.terminal_panel().read(cx);
        for (id, name, cwd, status) in panel.agents(cx) {
            use crate::terminal::TabStatus;
            let state = match status {
                TabStatus::NeedsYou => ItemState::NeedsYou,
                TabStatus::Done => ItemState::Done,
                TabStatus::Running => ItemState::Working,
                _ => ItemState::Idle,
            };
            let root = home(&cwd);
            out.push(LiveAgent {
                tab_path: r.path.clone(),
                repo: repo.clone(),
                branch: branch_of(&root),
                place: crate::terminal::worktree_label(worktrees, &cwd),
                agent: name,
                state,
                target: format!("tab={id}"),
            });
        }
        let chat = rv.agent_chat().read(cx);
        if !chat.is_idle() {
            let has = attention
                .iter()
                .find(|a| a.target == crate::agent_alerts::AgentTarget::Chat)
                .map(|a| a.kind);
            let state = match has {
                Some(crate::agent_alerts::AlertKind::NeedsYou) => ItemState::NeedsYou,
                Some(crate::agent_alerts::AlertKind::Finished) => ItemState::Done,
                None if chat.is_working() => ItemState::Working,
                None => ItemState::Idle,
            };
            let root = home(chat.workdir());
            out.push(LiveAgent {
                tab_path: r.path.clone(),
                repo: repo.clone(),
                branch: branch_of(&root),
                place: crate::terminal::worktree_label(worktrees, chat.workdir()),
                agent: chat.agent_name().to_string(),
                state,
                target: "chat=1".into(),
            });
        }
    }
    out
}

fn data(cx: &App, running: bool) -> WidgetData {
    let board = cx.try_global::<Widgets>().and_then(|w| w.board.clone());
    let items = if running {
        merge(&live_agents(cx), board.as_deref())
    } else {
        Vec::new()
    };
    WidgetData {
        version: 1,
        at: chrono::Utc::now().timestamp(),
        running,
        computer: crate::mobile::computer_name(),
        counts: counts(&items),
        items,
        stats: if running {
            crate::sysstats::latest(cx)
        } else {
            None
        },
    }
}

fn tick(cx: &mut App) {
    if cx.try_global::<Widgets>().is_none() || !crate::state::ui_prefs(cx).general.widgets {
        return;
    }
    refresh_board(cx);
    let d = data(cx, true);
    let now = Instant::now();
    let w = cx.global::<Widgets>();
    let agents_changed = w.last_items.as_ref() != Some(&(d.counts.clone(), d.items.clone()));
    let stats_due = w
        .last_write
        .is_none_or(|t| now.duration_since(t) >= STATS_WRITE);
    if !agents_changed && !stats_due {
        return;
    }
    let reload_due = agents_changed
        || w.last_reload
            .is_none_or(|t| now.duration_since(t) >= STATS_RELOAD);
    let items = (d.counts.clone(), d.items.clone());
    cx.background_executor()
        .spawn(async move {
            if write(&d) && reload_due {
                reload();
            }
        })
        .detach();
    cx.update_global::<Widgets, _>(|w, _| {
        w.last_items = Some(items);
        w.last_write = Some(now);
        if reload_due {
            w.last_reload = Some(now);
        }
    });
}

/// Reads the board cards again in the background when they changed or
/// [`BOARD_EVERY`] passed.
fn refresh_board(cx: &mut App) {
    let w = cx.global::<Widgets>();
    if w.board_busy {
        return;
    }
    let due = w.board_read.is_none_or(|t| t.elapsed() >= BOARD_EVERY);
    let prev_fp = w.board_fp;
    let paths = crate::mobile::shared_repos(cx);
    let computer = crate::mobile::computer_name();
    cx.update_global::<Widgets, _>(|w, _| w.board_busy = true);
    cx.spawn(async move |cx| {
        let result = cx
            .background_executor()
            .spawn(async move {
                let repos = remote::backend::resolve(&paths);
                let fp = remote::backend::fingerprint(&repos);
                if !due && prev_fp == Some(fp) {
                    return (fp, None);
                }
                let overview = remote::backend::overview(&repos, &computer);
                let workdirs = repos
                    .iter()
                    .map(|r| (r.id.clone(), r.workdir.clone()))
                    .collect();
                (fp, Some(Board { overview, workdirs }))
            })
            .await;
        cx.update(|cx| {
            cx.update_global::<Widgets, _>(|w, _| {
                w.board_busy = false;
                w.board_fp = Some(result.0);
                if let Some(b) = result.1 {
                    w.board = Some(std::sync::Arc::new(b));
                    w.board_read = Some(Instant::now());
                }
            })
        });
    })
    .detach();
}

/// Writes the file whole (a temporary file renamed over it).
fn write(d: &WidgetData) -> bool {
    let Some(dir) = group_dir() else { return false };
    let res = (|| -> std::io::Result<()> {
        std::fs::create_dir_all(&dir)?;
        let tmp = dir.join(format!("{FILE_NAME}.tmp"));
        std::fs::write(&tmp, serde_json::to_vec(d).map_err(std::io::Error::other)?)?;
        std::fs::rename(&tmp, dir.join(FILE_NAME))
    })();
    if let Err(e) = &res {
        log::warn!("widgets: write {}: {e}", dir.display());
    }
    res.is_ok()
}

#[cfg(fuji_widget_reload)]
unsafe extern "C" {
    /// `WidgetCenter.shared.reloadAllTimelines()` (macos/widget_reload.swift).
    fn fuji_reload_widgets();
}

/// Asks WidgetKit to read the file again.
fn reload() {
    #[cfg(fuji_widget_reload)]
    unsafe {
        fuji_reload_widgets()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use remote::proto::{ItemSummary, RepoSummary};

    fn card(key: &str, state: CardState, updated: i64) -> ItemSummary {
        ItemSummary {
            key: key.into(),
            title: format!("Card {key}"),
            state,
            glyph: state.glyph().into(),
            label: state.label().into(),
            question: (state == CardState::NeedsInput).then(|| "Which port?".into()),
            summary: "First line\nsecond".into(),
            agent: "Codex".into(),
            assignee: None,
            priority: "none".into(),
            labels: vec![],
            head: String::new(),
            ahead: 0,
            behind: 0,
            files: 0,
            insertions: 0,
            deletions: 0,
            open_comments: 0,
            conflicts: 0,
            dirty: 0,
            unread: false,
            updated,
        }
    }

    fn board() -> Board {
        Board {
            overview: Overview {
                computer: "Mac".into(),
                repos: vec![RepoSummary {
                    id: "r1".into(),
                    name: "fuji".into(),
                    base: "main".into(),
                    items: vec![
                        card("agent/a", CardState::InProgress, 10),
                        card("agent/b", CardState::NeedsInput, 5),
                        card("agent/c", CardState::NoChanges, 20),
                        card("agent/d", CardState::InReview, 30),
                    ],
                    error: None,
                }],
                at: 0,
            },
            workdirs: HashMap::from([("r1".to_string(), PathBuf::from("/src/fuji"))]),
        }
    }

    #[test]
    fn merges_live_agents_and_cards() {
        let live = vec![LiveAgent {
            tab_path: "/src/fuji".into(),
            repo: "fuji".into(),
            branch: Some("agent/a".into()),
            place: "agent/a".into(),
            agent: "Claude Code".into(),
            state: ItemState::Done,
            target: "tab=3".into(),
        }];
        let b = board();
        let items = merge(&live, Some(&b));
        let ids: Vec<(&str, ItemState)> =
            items.iter().map(|i| (i.place.as_str(), i.state)).collect();
        assert_eq!(
            ids,
            vec![
                ("agent/b", ItemState::NeedsYou),
                ("agent/a", ItemState::Done),
                ("agent/d", ItemState::Review),
            ]
        );
        assert_eq!(items[0].detail, "Which port?");
        assert_eq!(items[0].url, "fuji://board?repo=/src/fuji&key=agent/b");
        // The live agent takes its card's title.
        assert_eq!(items[1].title, "Card agent/a");
        assert_eq!(items[1].agent, "Claude Code");
        assert_eq!(items[1].url, "fuji://agent?repo=/src/fuji&tab=3");
        assert_eq!(items[2].detail, "First line");
        let c = counts(&items);
        assert_eq!(
            c,
            Counts {
                needs_you: 1,
                done: 1,
                working: 0,
                review: 1
            }
        );
    }

    #[test]
    fn links_round_trip() {
        let path = "/Users/mee/My Code/fuji&co";
        let url = format!("fuji://agent?repo={}&tab=12", encode(path));
        assert_eq!(
            parse_link(&url),
            Some(Link::Agent {
                repo: PathBuf::from(path),
                target: crate::agent_alerts::AgentTarget::Terminal(12)
            })
        );
        let url = format!("fuji://agent?repo={}&chat=1", encode(path));
        assert_eq!(
            parse_link(&url),
            Some(Link::Agent {
                repo: PathBuf::from(path),
                target: crate::agent_alerts::AgentTarget::Chat
            })
        );
        let url = format!(
            "fuji://board?repo={}&key={}",
            encode(path),
            encode("agent/ไทย")
        );
        assert_eq!(
            parse_link(&url),
            Some(Link::Card {
                repo: PathBuf::from(path),
                key: "agent/ไทย".into()
            })
        );
        assert_eq!(parse_link("fuji://open"), Some(Link::Open));
        assert_eq!(parse_link("fuji://"), Some(Link::Open));
        assert_eq!(parse_link("fuji://agent?tab=1"), None);
        assert_eq!(parse_link("fuji://board?repo=/x"), None);
        assert_eq!(parse_link("https://example.com"), None);
        assert_eq!(decode("%zz%41"), "%zzA");
        assert_eq!(decode("100%"), "100%");
    }

    #[test]
    fn data_round_trips() {
        let d = WidgetData {
            version: 1,
            at: 5,
            running: true,
            computer: "Mac".into(),
            counts: Counts::default(),
            items: merge(&[], Some(&board())),
            stats: Some(sysmon::Snapshot::default()),
        };
        let json = serde_json::to_string(&d).unwrap();
        assert!(json.contains("\"state\":\"needs_you\""));
        let back: WidgetData = serde_json::from_str(&json).unwrap();
        assert_eq!(back, d);
    }
}
