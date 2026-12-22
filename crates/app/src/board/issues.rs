//! Issue cards: GitHub Issues and Linear issues on the worktree board.
//!
//! "Issues" (header button, palette) opens a dialog that lists open issues
//! of the repository's GitHub remote or of the Linear workspace (assigned
//! to you by default) and puts the ones you tick on the board as cards in
//! the Issues group (`BoardData::issues`). A card's Start agent opens the
//! Start Agent dialog filled in from the issue; once started, the card
//! leaves the board and the worktree remembers the issue
//! (`ItemMeta::issue`). Landing that worktree can close the issue (the
//! land dialog asks).
//!
//! GitHub uses the same credentials as the Pull Requests pane. Linear takes
//! a personal API key: `LINEAR_API_KEY`, or one pasted here (kept in the
//! system's secret store, like forge tokens).

use std::collections::BTreeSet;
use std::sync::Arc;

use forge::RemoteRepo;
use forge::auth::Credentials;
use forge::issues::{GitHubIssues, IssueQuery, Linear};
use git_core::board_store::{self, IssueRef, IssueSource};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Selectable as _, Sizable as _, WindowExt as _, h_flex,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, AppContext as _, ClickEvent, Context, Entity, FontWeight,
    InteractiveElement as _, IntoElement, ParentElement as _, Render, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, WeakEntity, Window, div, px,
};

use super::WorktreeBoard;
use crate::icons::IconName;
use crate::pr::token_store;
use crate::theme;

/// The repository's GitHub remote and how to sign in to it.
#[derive(Clone)]
struct GitHubLink {
    repo: RemoteRepo,
    creds: Credentials,
}

/// The first GitHub remote of `repo` with its credentials (none when not
/// signed in: public repositories still list). Blocking.
fn github_link(repo: &git_core::Repo) -> Option<GitHubLink> {
    let overrides = crate::pr::git_ops::read_overrides(repo);
    let target = forge::detect::detect_all(repo, &overrides)
        .into_iter()
        .find(|r| r.kind == forge::ProviderKind::GitHub)?;
    let saved = token_store::load(target.kind, &target.host);
    let creds = forge::auth::find(
        target.kind,
        &target.host,
        saved.as_deref(),
        Some(&repo.workdir),
    )
    .ok()
    .flatten()
    .map_or(Credentials::None, |(c, _)| c);
    Some(GitHubLink {
        repo: target,
        creds,
    })
}

/// The API base of a GitHub host.
fn github_api(host: &str) -> String {
    if host.eq_ignore_ascii_case("github.com") {
        "https://api.github.com".into()
    } else {
        format!("https://{host}/api/v3")
    }
}

/// Closes `issue` as done. Blocking.
fn close_issue(issue: &IssueRef, repo: Option<&git_core::Repo>) -> Result<(), String> {
    match issue.source {
        IssueSource::GitHub => {
            let (owner, name) = issue
                .repo
                .split_once('/')
                .ok_or_else(|| format!("{} has no repository", issue.ident))?;
            let saved = token_store::load(forge::ProviderKind::GitHub, &issue.host);
            let creds = forge::auth::find(
                forge::ProviderKind::GitHub,
                &issue.host,
                saved.as_deref(),
                repo.map(|r| r.workdir.as_path()),
            )
            .ok()
            .flatten()
            .map(|(c, _)| c)
            .ok_or_else(|| {
                format!(
                    "not signed in to {} (sign in from the Pull Requests pane)",
                    issue.host
                )
            })?;
            // The API of the remote it was listed from (keeps an Enterprise
            // server's scheme and port), else the host's usual one.
            let api_base = repo
                .and_then(|r| {
                    let overrides = crate::pr::git_ops::read_overrides(r);
                    forge::detect::detect_all(r, &overrides)
                        .into_iter()
                        .find(|d| {
                            d.kind == forge::ProviderKind::GitHub
                                && d.host.eq_ignore_ascii_case(&issue.host)
                        })
                        .map(|d| d.api_base)
                })
                .unwrap_or_else(|| github_api(&issue.host));
            let remote = RemoteRepo {
                kind: forge::ProviderKind::GitHub,
                host: issue.host.clone(),
                api_base,
                owner: owner.into(),
                name: name.into(),
                remote: String::new(),
            };
            GitHubIssues::new(remote, creds)
                .close(&issue.repo, &issue.id)
                .map_err(|e| e.to_string())
        }
        IssueSource::Linear => {
            let key = token_store::linear_key()
                .ok_or("no Linear API key (add one in Worktrees ▸ Issues)")?;
            Linear::new(&key)
                .close(&issue.id)
                .map_err(|e| e.to_string())
        }
    }
}

/// `#12 Fix login` as a link to the issue.
pub(super) fn issue_link(issue: &IssueRef, cx: &App) -> AnyElement {
    let url = issue.url.clone();
    div()
        .id(SharedString::from(format!(
            "issue-link-{}",
            issue.card_key()
        )))
        .truncate()
        .text_color(theme::accent(cx))
        .cursor_pointer()
        .hover(|d| d.underline())
        .child(format!("{} · {}", issue.display(), issue.source.label()))
        .when(!url.is_empty(), |d| {
            d.on_click(move |_: &ClickEvent, _, cx| cx.open_url(&url))
        })
        .into_any_element()
}

// ---------------------------------------------------------------- dialog

/// What the dialog is doing.
enum Phase {
    /// Looking up the GitHub remote / the Linear key.
    Starting,
    Searching,
    Ready,
}

struct AddIssues {
    board: WeakEntity<WorktreeBoard>,
    source: IssueSource,
    mine: bool,
    phase: Phase,
    github: Option<GitHubLink>,
    /// Linear's key, once found or typed.
    linear: Option<String>,
    /// The key came from `LINEAR_API_KEY` (can't be forgotten here).
    linear_from_env: bool,
    search: Entity<InputState>,
    key_input: Entity<InputState>,
    results: Vec<IssueRef>,
    picked: BTreeSet<String>,
    /// Issues already on the board (cards or the issues of worktrees).
    on_board: Vec<IssueRef>,
    error: Option<String>,
    /// Bumped per search; late answers to older searches are dropped.
    generation: u64,
    _subs: Vec<Subscription>,
}

impl AddIssues {
    fn query(&self, cx: &App) -> IssueQuery {
        IssueQuery {
            mine: self.mine,
            text: self.search.read(cx).value().trim().to_string(),
        }
    }

    fn on_board(&self, i: &IssueRef) -> bool {
        self.on_board.iter().any(|b| b.same(i))
    }

    fn set_source(&mut self, source: IssueSource, cx: &mut Context<Self>) {
        if self.source == source {
            return;
        }
        self.source = source;
        self.results.clear();
        self.picked.clear();
        self.error = None;
        self.run_search(cx);
    }

    fn run_search(&mut self, cx: &mut Context<Self>) {
        let q = self.query(cx);
        self.generation += 1;
        let generation = self.generation;
        self.error = None;
        let job: Box<dyn FnOnce() -> Result<Vec<IssueRef>, String> + Send> = match self.source {
            IssueSource::GitHub => {
                let Some(link) = self.github.clone() else {
                    self.phase = Phase::Ready;
                    self.results.clear();
                    cx.notify();
                    return;
                };
                if q.mine && link.creds == Credentials::None {
                    self.phase = Phase::Ready;
                    self.results.clear();
                    self.error = Some(format!(
                        "Not signed in to {}: sign in from the Pull Requests pane to list \
                         issues assigned to you, or untick “Assigned to me”.",
                        link.repo.host
                    ));
                    cx.notify();
                    return;
                }
                Box::new(move || {
                    GitHubIssues::new(link.repo, link.creds)
                        .search(&q)
                        .map_err(|e| e.to_string())
                })
            }
            IssueSource::Linear => {
                let Some(key) = self.linear.clone() else {
                    self.phase = Phase::Ready;
                    self.results.clear();
                    cx.notify();
                    return;
                };
                Box::new(move || Linear::new(&key).search(&q).map_err(|e| e.to_string()))
            }
        };
        self.phase = Phase::Searching;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx.background_spawn(async move { job() }).await;
            this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                this.phase = Phase::Ready;
                match result {
                    Ok(found) => {
                        let keys: Vec<String> = found.iter().map(IssueRef::card_key).collect();
                        this.picked.retain(|k| keys.contains(k));
                        this.results = found;
                    }
                    Err(e) => {
                        this.results.clear();
                        this.error = Some(e);
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Checks and keeps a typed Linear key.
    fn save_key(&mut self, cx: &mut Context<Self>) {
        let key = self.key_input.read(cx).value().trim().to_string();
        if key.is_empty() {
            return;
        }
        self.phase = Phase::Searching;
        self.error = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let k = key.clone();
            let result = cx
                .background_spawn(async move {
                    Linear::new(&k).viewer().map_err(|e| e.to_string())?;
                    if let Err(e) = token_store::save_linear_key(&k) {
                        log::warn!("couldn't keep the Linear key: {e}");
                    }
                    Ok::<_, String>(())
                })
                .await;
            this.update(cx, |this, cx| {
                this.phase = Phase::Ready;
                match result {
                    Ok(()) => {
                        this.linear = Some(key);
                        this.linear_from_env = false;
                        this.run_search(cx);
                    }
                    Err(e) => this.error = Some(format!("Linear didn't take the key: {e}")),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn forget_key(&mut self, cx: &mut Context<Self>) {
        self.linear = None;
        self.results.clear();
        self.picked.clear();
        cx.background_spawn(async move { token_store::delete_linear_key() })
            .detach();
        cx.notify();
    }

    /// Puts the ticked issues on the board. Returns how many were ticked.
    fn add(&mut self, cx: &mut Context<Self>) -> usize {
        let picked: Vec<IssueRef> = self
            .results
            .iter()
            .filter(|i| self.picked.contains(&i.card_key()))
            .cloned()
            .collect();
        let n = picked.len();
        if n == 0 {
            return 0;
        }
        self.board
            .update(cx, |b, cx| b.add_issue_cards(picked, cx))
            .ok();
        n
    }

    fn render_results(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.theme().clone();
        let muted = t.muted_foreground;
        let rows: Vec<AnyElement> = self
            .results
            .iter()
            .map(|i| {
                let key = i.card_key();
                let there = self.on_board(i);
                let on = there || self.picked.contains(&key);
                let k = key.clone();
                h_flex()
                    .id(SharedString::from(format!("ai-row-{key}")))
                    .px_2()
                    .py_1()
                    .gap_2()
                    .items_center()
                    .rounded_sm()
                    .when(!there, |d| {
                        d.cursor_pointer()
                            .hover(|d| d.bg(t.list_hover))
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                if !this.picked.remove(&k) {
                                    this.picked.insert(k.clone());
                                }
                                cx.notify();
                            }))
                    })
                    // The glyph, not colour, says ticked.
                    .child(
                        div()
                            .flex_none()
                            .w(px(14.))
                            .text_xs()
                            .text_color(if on { theme::accent(cx) } else { muted })
                            .child(if on { "■" } else { "□" }),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_xs()
                            .font_family(t.mono_font_family.clone())
                            .text_color(muted)
                            .child(i.ident.clone()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_sm()
                            .child(i.title.clone()),
                    )
                    .children(i.labels.iter().take(2).map(|l| {
                        div()
                            .flex_none()
                            .px_1()
                            .rounded(px(3.))
                            .border_1()
                            .border_color(theme::hairline(cx))
                            .text_xs()
                            .text_color(muted)
                            .child(l.clone())
                    }))
                    .when(there, |d| {
                        d.child(
                            div()
                                .flex_none()
                                .text_xs()
                                .text_color(muted)
                                .child("on the board"),
                        )
                    })
                    .into_any_element()
            })
            .collect();
        div()
            .id("ai-results")
            .h(px(300.))
            .border_1()
            .border_color(theme::hairline(cx))
            .rounded(px(6.))
            .overflow_y_scrollbar()
            .child(v_flex().p_1().children(rows))
            .into_any_element()
    }
}

impl Render for AddIssues {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme().clone();
        let muted = t.muted_foreground;
        let busy = matches!(self.phase, Phase::Starting | Phase::Searching);
        let source_btn = |s: IssueSource, cx: &mut Context<Self>| {
            Button::new(SharedString::from(format!("ai-src-{}", s.key())))
                .small()
                .label(s.label())
                .selected(self.source == s)
                .on_click(cx.listener(move |this, _, _, cx| this.set_source(s, cx)))
        };
        let needs_key = self.source == IssueSource::Linear && self.linear.is_none();
        let where_text: Option<String> = match self.source {
            IssueSource::GitHub => match (&self.github, &self.phase) {
                (Some(g), _) => Some(format!(
                    "Open issues of {}/{} on {}{}",
                    g.repo.owner,
                    g.repo.name,
                    g.repo.host,
                    if g.creds == Credentials::None {
                        " (not signed in: public issues only)"
                    } else {
                        ""
                    }
                )),
                (None, Phase::Starting) => None,
                (None, _) => {
                    Some("This repository has no GitHub remote. Add one, or use Linear.".into())
                }
            },
            IssueSource::Linear if needs_key => None,
            IssueSource::Linear => Some(if self.linear_from_env {
                "Open Linear issues (key from LINEAR_API_KEY)".into()
            } else {
                "Open Linear issues".into()
            }),
        };
        let picked = self.picked.len();
        v_flex()
            .gap_3()
            .child(
                h_flex()
                    .gap_1()
                    .items_center()
                    .child(source_btn(IssueSource::GitHub, cx))
                    .child(source_btn(IssueSource::Linear, cx))
                    .child(div().flex_1())
                    .when(
                        self.source == IssueSource::Linear
                            && self.linear.is_some()
                            && !self.linear_from_env,
                        |d| {
                            d.child(
                                Button::new("ai-forget")
                                    .xsmall()
                                    .ghost()
                                    .label("Forget Linear key")
                                    .on_click(cx.listener(|this, _, _, cx| this.forget_key(cx))),
                            )
                        },
                    ),
            )
            .when_some(where_text, |d, w| {
                d.child(div().text_xs().text_color(muted).child(w))
            })
            .when(needs_key, |d| {
                d.child(
                    v_flex()
                        .gap_1()
                        .child(div().text_sm().child(
                            "Paste a Linear personal API key (Linear ▸ Settings ▸ Security & \
                             access ▸ Personal API keys). Read access to issues lists them; \
                             closing an issue on land needs write access.",
                        ))
                        .child(
                            h_flex()
                                .gap_2()
                                .child(
                                    div().flex_1().child(
                                        Input::new(&self.key_input)
                                            .aria_label("Linear API key")
                                            .small(),
                                    ),
                                )
                                .child(
                                    Button::new("ai-key-save")
                                        .small()
                                        .primary()
                                        .label("Connect")
                                        .loading(busy)
                                        .disabled(busy)
                                        .on_click(cx.listener(|this, _, _, cx| this.save_key(cx))),
                                ),
                        )
                        .child(div().text_xs().text_color(muted).child(format!(
                            "Kept in {}. LINEAR_API_KEY in the environment works too.",
                            token_store::storage_name()
                        ))),
                )
            })
            .when(!needs_key, |d| {
                d.child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .child(
                            div().flex_1().child(
                                Input::new(&self.search)
                                    .aria_label("Search issues")
                                    .small()
                                    .cleanable(true),
                            ),
                        )
                        .child(
                            Checkbox::new("ai-mine")
                                .label("Assigned to me")
                                .checked(self.mine)
                                .on_click(cx.listener(|this, v: &bool, _, cx| {
                                    this.mine = *v;
                                    this.run_search(cx);
                                })),
                        )
                        .child(
                            Button::new("ai-search")
                                .small()
                                .outline()
                                .icon(IconName::Search)
                                .label("Search")
                                .loading(busy)
                                .disabled(busy)
                                .on_click(cx.listener(|this, _, _, cx| this.run_search(cx))),
                        ),
                )
                .child(if self.results.is_empty() {
                    div()
                        .h(px(300.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_sm()
                        .text_color(muted)
                        .child(if busy {
                            "Looking for issues…"
                        } else if self.error.is_some() {
                            ""
                        } else {
                            "No open issues match."
                        })
                        .into_any_element()
                } else {
                    self.render_results(cx)
                })
                .child(
                    div()
                        .min_h(px(34.))
                        .text_xs()
                        .text_color(muted)
                        .child(if picked == 0 {
                            "Click issues to pick them. They go on the board as cards; start \
                             an agent from a card, and landing its work can close the issue."
                                .to_string()
                        } else {
                            format!(
                                "{picked} issue{} picked.",
                                if picked == 1 { "" } else { "s" }
                            )
                        }),
                )
            })
            .when_some(self.error.clone(), |d, e| {
                d.child(
                    div()
                        .text_sm()
                        .text_color(theme::removed(cx))
                        .child(format!("! {e}")),
                )
            })
    }
}

impl WorktreeBoard {
    /// The Issues dialog. Nothing changes until Add to board is pressed.
    pub(crate) fn open_add_issues(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let repo = self.repo_view.read(cx).repo().clone();
        let mut on_board: Vec<IssueRef> = self.data.issues.clone();
        on_board.extend(self.data.items.values().filter_map(|m| m.issue.clone()));
        let board = cx.entity().downgrade();
        let state = cx.new(|cx| {
            let search =
                cx.new(|cx| InputState::new(window, cx).placeholder("Words, or ENG-123 on Linear"));
            let key_input = cx.new(|cx| {
                InputState::new(window, cx)
                    .masked(true)
                    .placeholder("lin_api_…")
            });
            let subs = vec![
                cx.subscribe(&search, |this: &mut AddIssues, _, ev: &InputEvent, cx| {
                    if let InputEvent::PressEnter { .. } = ev {
                        this.run_search(cx);
                    }
                }),
                cx.subscribe(
                    &key_input,
                    |this: &mut AddIssues, _, ev: &InputEvent, cx| {
                        if let InputEvent::PressEnter { .. } = ev {
                            this.save_key(cx);
                        }
                    },
                ),
            ];
            AddIssues {
                board,
                source: IssueSource::GitHub,
                mine: true,
                phase: Phase::Starting,
                github: None,
                linear: None,
                linear_from_env: false,
                search,
                key_input,
                results: Vec::new(),
                picked: BTreeSet::new(),
                on_board,
                error: None,
                generation: 0,
                _subs: subs,
            }
        });
        // Look up the GitHub remote and the Linear key, then list.
        let weak = state.downgrade();
        cx.spawn(async move |_, cx| {
            let found = cx
                .background_spawn(async move {
                    let gh = github_link(&repo);
                    let from_env = std::env::var(forge::issues::LINEAR_ENV)
                        .is_ok_and(|k| !k.trim().is_empty());
                    (gh, token_store::linear_key(), from_env)
                })
                .await;
            weak.update(cx, |s, cx| {
                let (gh, linear, from_env) = found;
                // No GitHub remote but a Linear key: start on Linear.
                if gh.is_none() && linear.is_some() {
                    s.source = IssueSource::Linear;
                }
                s.github = gh;
                s.linear = linear;
                s.linear_from_env = from_env;
                s.phase = Phase::Ready;
                s.run_search(cx);
            })
            .ok();
        })
        .detach();
        let add = {
            let state = state.clone();
            Arc::new(move |window: &mut Window, cx: &mut App| {
                if state.update(cx, |s, cx| s.add(cx)) > 0 {
                    window.close_dialog(cx);
                }
            })
        };
        window.open_dialog(cx, move |dialog, _window, _cx| {
            let add_ok = add.clone();
            let add_btn = add.clone();
            dialog
                .title("Add Issues to the Board")
                .w(px(640.))
                .child(state.clone())
                .on_ok(move |_, window, cx| {
                    add_ok(window, cx);
                    false
                })
                .footer(
                    h_flex()
                        .justify_end()
                        .gap_2()
                        .child(
                            Button::new("ai-cancel")
                                .label("Cancel")
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        )
                        .child(
                            Button::new("ai-add")
                                .primary()
                                .label("Add to board")
                                .on_click(move |_, window, cx| add_btn(window, cx)),
                        ),
                )
        });
    }

    /// Puts issues on the board as cards and selects the first.
    fn add_issue_cards(&mut self, issues: Vec<IssueRef>, cx: &mut Context<Self>) {
        let first = issues.first().map(IssueRef::card_key);
        let n = issues.len();
        let now = board_store::now();
        self.mutate(
            move |d| {
                let _ = d.add_issues(issues.clone(), now);
            },
            cx,
        );
        if let Some(k) = first {
            self.selected = Some(k);
        }
        self.notify_info(
            if n == 1 {
                "Put 1 issue on the board. Press Enter on it to start an agent.".to_string()
            } else {
                format!("Put {n} issues on the board. Press Enter on one to start an agent.")
            },
            cx,
        );
    }

    /// Takes an issue card off the board (the issue itself is untouched).
    pub(crate) fn remove_issue_card(&mut self, card_key: &str, cx: &mut Context<Self>) {
        let k = card_key.to_string();
        self.mutate(
            move |d| {
                let _ = d.remove_issue(&k);
            },
            cx,
        );
        if self.selected.as_deref() == Some(card_key) {
            self.selected = None;
            self.panel = false;
        }
    }

    /// Closes the issues of work that just landed, off the UI thread.
    pub(super) fn close_issues(&mut self, issues: Vec<IssueRef>, cx: &mut Context<Self>) {
        let repo = self.repo_view.read(cx).repo().clone();
        cx.spawn(async move |this, cx| {
            let results = cx
                .background_spawn(async move {
                    let mut seen: Vec<IssueRef> = Vec::new();
                    let mut out = Vec::new();
                    for i in issues {
                        if seen.iter().any(|s| s.same(&i)) {
                            continue;
                        }
                        let r = close_issue(&i, Some(&repo));
                        seen.push(i.clone());
                        out.push((i, r));
                    }
                    out
                })
                .await;
            this.update(cx, |this, cx| {
                let mut closed = Vec::new();
                for (i, r) in results {
                    match r {
                        Ok(()) => closed.push(format!("{} on {}", i.ident, i.source.label())),
                        Err(e) => this.notify_error(
                            &format!("Couldn't close {}", i.ident),
                            format!("{e}. The work landed; close the issue by hand."),
                            cx,
                        ),
                    }
                }
                if !closed.is_empty() {
                    this.notify_info(format!("Closed {}.", closed.join(", ")), cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// The side panel of an issue card.
    pub(super) fn render_issue_panel(
        &self,
        issue: &IssueRef,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = cx.theme().clone();
        let muted = t.muted_foreground;
        let card = issue.clone();
        let key = issue.card_key();
        let url = issue.url.clone();
        let body = issue.body.trim().to_string();
        let header = h_flex()
            .h(theme::HEADER_H)
            .flex_none()
            .px(theme::PAD_X)
            .gap_2()
            .items_center()
            .border_b_1()
            .border_color(theme::hairline(cx))
            .child(div().text_color(muted).child("◇"))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(issue.display()),
            )
            .child(
                Button::new("bip-close")
                    .xsmall()
                    .ghost()
                    .icon(IconName::X)
                    .tooltip("Close (Esc)")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.panel = false;
                        cx.notify()
                    })),
            );
        let prop = |label: &'static str, value: AnyElement| {
            h_flex()
                .min_h(px(24.))
                .gap_2()
                .items_center()
                .text_xs()
                .child(div().flex_none().w(px(96.)).text_color(muted).child(label))
                .child(div().flex_1().min_w_0().child(value))
                .into_any_element()
        };
        let mut props = vec![
            prop("Issue", issue_link(issue, cx)),
            prop(
                "Suggested branch",
                div()
                    .font_family(t.mono_font_family.clone())
                    .truncate()
                    .child(issue.suggested_branch())
                    .into_any_element(),
            ),
        ];
        if !issue.labels.is_empty() {
            props.push(prop(
                "Labels",
                div().child(issue.labels.join(", ")).into_any_element(),
            ));
        }
        if issue.priority != board_store::Priority::None {
            props.push(prop(
                "Priority",
                div().child(issue.priority.label()).into_any_element(),
            ));
        }
        let actions = h_flex()
            .gap_1()
            .flex_wrap()
            .child(
                Button::new("bip-start")
                    .small()
                    .primary()
                    .icon(IconName::Play)
                    .label("Start agent")
                    .tooltip("Enter")
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_start_agent_for(Some(card.clone()), window, cx)
                    })),
            )
            .when(!url.is_empty(), |d| {
                d.child(
                    Button::new("bip-open")
                        .small()
                        .outline()
                        .icon(IconName::ExternalLink)
                        .label(format!("Open on {}", issue.source.label()))
                        .tooltip("O")
                        .on_click(move |_, _, cx| cx.open_url(&url)),
                )
            })
            .child(
                Button::new("bip-remove")
                    .small()
                    .ghost()
                    .icon(IconName::Trash)
                    .label("Remove card")
                    .tooltip("D: takes the card off the board; the issue stays open")
                    .on_click(cx.listener(move |this, _, _, cx| this.remove_issue_card(&key, cx))),
            );
        v_flex()
            .flex_none()
            .w(px(440.))
            .h_full()
            .border_l_1()
            .border_color(theme::hairline(cx))
            .bg(theme::surface_side(cx))
            .child(header)
            .child(
                div()
                    .id("bip-body")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scrollbar()
                    .child(
                        v_flex()
                            .p(theme::PAD_X)
                            .gap_3()
                            .child(actions)
                            .child(v_flex().gap_0p5().children(props))
                            .child(div().text_xs().text_color(muted).child(
                                "Start agent opens Start Agent with the issue as the task. \
                                     When that worktree lands, the land dialog offers to close \
                                     the issue.",
                            ))
                            .when(!body.is_empty(), |d| {
                                d.child(
                                    v_flex()
                                        .gap_1()
                                        .child(
                                            div().text_xs().text_color(muted).child("Description"),
                                        )
                                        .child(div().text_sm().whitespace_normal().child(body)),
                                )
                            }),
                    ),
            )
            .into_any_element()
    }
}
