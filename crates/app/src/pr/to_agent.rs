//! Send to Agent: hands the review threads picked in a pull request's
//! Files changed tab to a coding agent working on the PR's branch. The
//! agent can be one already running in the PR's worktree (a terminal tab,
//! or the agent chat pane), or a new one started in a worktree on the PR's
//! branch (made first when there is none).
//!
//! The prompt lists each thread as `path:line` with every comment and who
//! wrote it, and asks the agent to fix and commit. It is editable in the
//! dialog before it goes. Nothing is posted to the forge.
//!
//! Pure parts ([`agent_branch`], [`pr_worktree`], [`review_prompt`],
//! [`prepare_worktree`]) are unit-tested; the dialog is in [`open`].

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use forge::{FetchSpec, PullRequest, ReviewThread};
use git_core::Repo;
use git_core::board_agent::{self, Launcher, Mcp, ShellKind};
use git_core::board_store::StartedAgent;
use git_core::remote::NetOptions;
use git_core::worktree::{Worktree, WorktreeTarget};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Textarea, TextareaState};
use gpui_kit::component::{ActiveTheme as _, Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, AppContext as _, Context, Entity, FontWeight, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, SharedString, StatefulInteractiveElement as _, Styled as _, Window,
    div, px,
};

use super::{PullRequestsPane, git_ops, logic};
use crate::repo_view::{GitOp, RefreshScope, RepoView};
use crate::terminal as profiles;

// ------------------------------------------------------------ pure parts

/// The local branch an agent works on: the PR's own branch when it lives in
/// the same repository (so the agent's commits can be pushed to the PR),
/// else `pr/<n>` like Check Out does.
pub fn agent_branch(pr: &PullRequest) -> String {
    if pr.head_repo_clone_url.is_none() && !pr.head_ref.is_empty() {
        pr.head_ref.clone()
    } else {
        git_ops::branch_name(pr.number)
    }
}

/// A worktree already on the PR: on [`agent_branch`] or on `pr/<n>`.
pub fn pr_worktree<'a>(worktrees: &'a [Worktree], pr: &PullRequest) -> Option<&'a Worktree> {
    let own = agent_branch(pr);
    let checked_out = git_ops::branch_name(pr.number);
    let on = |w: &&Worktree, b: &str| w.branch.as_deref() == Some(b) && !w.is_bare;
    worktrees
        .iter()
        .find(|w| on(w, &own))
        .or_else(|| worktrees.iter().find(|w| on(w, &checked_out)))
}

/// The message the agent gets: the PR, then each thread (where, then every
/// comment with its author), then what to do.
pub fn review_prompt(pr: &PullRequest, threads: &[&ReviewThread]) -> String {
    let mut out = format!(
        "Please address {} on pull request #{} \"{}\" (branch {} into {}):\n",
        if threads.len() == 1 {
            "this review comment".to_string()
        } else {
            format!("these {} review comments", threads.len())
        },
        pr.number,
        pr.title.trim(),
        pr.head_ref,
        pr.base_ref,
    );
    for (i, t) in threads.iter().enumerate() {
        let mut place = logic::location_text(&t.path, t.side, t.line);
        if t.outdated {
            place.push_str(" (outdated: the code has moved since)");
        }
        out.push_str(&format!("\n{}. {place}\n", i + 1));
        for c in &t.comments {
            let mut lines = c.body.trim().lines();
            let first = lines.next().unwrap_or("");
            out.push_str(&format!("   {}: {first}\n", c.author.login));
            for l in lines {
                if l.trim().is_empty() {
                    out.push('\n');
                } else {
                    out.push_str(&format!("   {l}\n"));
                }
            }
        }
    }
    out.push_str(
        "\nMake the changes in this worktree, run the relevant tests, and commit the fixes on \
         this branch. Say which comments you didn't change anything for, and why.",
    );
    out
}

/// Fetches the PR and adds a worktree for it at `path` (blocking; run in a
/// git op). Same-repository PRs get their own branch, tracking the remote
/// one (an existing local branch is fast-forwarded when it can be); forks
/// get `pr/<n>`. Returns the worktree's folder.
pub fn prepare_worktree(
    repo: &Repo,
    net: &NetOptions,
    spec: &FetchSpec,
    base_remote: &str,
    pr: &PullRequest,
    path: &Path,
) -> anyhow::Result<PathBuf> {
    if pr.head_repo_clone_url.is_some() || pr.head_ref.is_empty() {
        git_ops::fetch_pr(repo, net, spec, base_remote, &pr.base_ref, pr.number)?;
        return git_ops::add_worktree(repo, path, &spec.local_ref, pr.number);
    }
    prepare_branch_worktree(repo, net, base_remote, &pr.head_ref, path)
}

/// Fetches `name` from `base_remote` and adds a worktree for it at `path`:
/// on the local branch when there is one (fast-forwarded when it can be),
/// else on a new one tracking the remote branch. Blocking.
pub fn prepare_branch_worktree(
    repo: &Repo,
    net: &NetOptions,
    base_remote: &str,
    name: &str,
    path: &Path,
) -> anyhow::Result<PathBuf> {
    let name = name.to_string();
    let tracking = format!("refs/remotes/{base_remote}/{name}");
    git_ops::fetch_refspecs(
        repo,
        net,
        base_remote,
        &[format!("+refs/heads/{name}:{tracking}")],
    )?;
    let exists = repo.rev_parse(&format!("refs/heads/{name}"))?.is_some();
    let target = if exists {
        // Behind the PR: catch up. Diverged: leave it, the agent sees it.
        let _ = git_core::branch::fast_forward_branch(repo, &name, &tracking);
        WorktreeTarget::ExistingBranch(name.clone())
    } else {
        WorktreeTarget::NewBranch {
            name: name.clone(),
            start: Some(tracking),
        }
    };
    let wt = git_core::worktree::add_worktree(repo, path, target)?;
    if !exists {
        let _ = repo
            .git()
            .args(["branch", "--quiet", "--set-upstream-to"])
            .arg(format!("{base_remote}/{name}"))
            .arg(&name)
            .run();
    }
    Ok(wt.path)
}

/// Starts `command` as an agent in the worktree at `path` (on `branch`)
/// with `text` as its first prompt, gives it Fuji's MCP server when it is
/// a known agent, and records it on the worktree board under `task`.
/// Blocking: run it in a git op. With [`Launcher::Terminal`] nothing is
/// launched here; open the returned command line in a terminal tab
/// (`crate::terminal::open_agent_tab`). Returns the agent's name, its
/// command line and what the launcher said.
#[allow(clippy::too_many_arguments)]
pub(crate) fn launch_agent(
    repo: &Repo,
    path: &Path,
    branch: &str,
    command: &str,
    text: String,
    task: &str,
    profile_name: String,
    launcher: Launcher,
    custom: &str,
    shell: ShellKind,
) -> (String, String, Result<String, String>) {
    let agent = board_agent::plans(path, branch, 1, command)
        .into_iter()
        .next()
        .map(|p| p.agent)
        .unwrap_or_else(|| "agent".into());
    let mcp = board_agent::mcp_program()
        .filter(|_| board_agent::agent_kind(command).is_some())
        .and_then(|fuji| {
            let dir = board_agent::agents_dir(&repo.common_dir);
            let config = dir.join(format!("{agent}.mcp.json"));
            std::fs::create_dir_all(&dir)
                .and_then(|_| std::fs::write(&config, board_agent::mcp_json(&fuji, &agent)))
                .ok()
                .map(|_| Mcp { fuji, config })
        });
    let line = board_agent::agent_command(command, &text, &agent, mcp.as_ref(), shell);
    let me = repo
        .config_get("user.name")
        .ok()
        .flatten()
        .filter(|n| !n.trim().is_empty())
        .unwrap_or_else(|| "You".into());
    let started = StartedAgent {
        agent: agent.clone(),
        profile: profile_name,
        launcher: launcher.label().to_string(),
        task: board_agent::task_title(task),
        prompt: text,
        by: me,
        at: git_core::board_store::now(),
    };
    // The board is a nicety: a failure there doesn't stop the agent.
    let _ = board_agent::record_started(&repo.common_dir, branch, started);
    let outcome = match launcher {
        Launcher::Terminal => Ok(String::new()),
        l => board_agent::launch(l, custom, path, branch, &agent, &line),
    };
    (agent, line, outcome)
}

// ---------------------------------------------------------------- dialog

/// Where the message goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Target {
    /// A terminal tab (by id) where an agent runs.
    Terminal(u64),
    /// The repository tab's agent chat (running in the PR worktree, or not
    /// started yet).
    Chat,
    /// A new agent from terminal profile `usize`.
    New(usize),
}

/// An agent profile that takes a first prompt.
pub(crate) struct NewProfile {
    pub name: String,
    pub command: String,
}

/// The Send to Agent dialog's body: where to send (agents running in the
/// worktree, the agent chat, or a new agent from a profile) and the
/// editable message. Shared by pull request review comments and failed CI
/// (`crate::ci`).
pub(crate) struct SendDialog {
    /// The branch a new agent works on.
    branch: String,
    /// The branch's worktree, when there is one.
    worktree: Option<PathBuf>,
    terminals: Vec<(u64, String)>,
    /// `Some(agent name, running)` when the chat can take the message.
    chat: Option<(String, bool)>,
    profiles: Vec<NewProfile>,
    launcher: Launcher,
    target: Option<Target>,
    prompt: Entity<TextareaState>,
    error: Option<String>,
}

/// What the dialog's Send picked.
pub(crate) struct SendChoice {
    pub target: Target,
    pub text: String,
    pub worktree: Option<PathBuf>,
    /// The profile's name and command, for [`Target::New`].
    pub profile: Option<(String, String)>,
    pub launcher: Launcher,
}

/// The places a message can go, gathered by [`SendTargets::gather`].
pub(crate) struct SendTargets {
    worktree: Option<PathBuf>,
    terminals: Vec<(u64, String)>,
    chat: Option<(String, bool)>,
    profiles: Vec<NewProfile>,
    launcher: Launcher,
}

impl SendTargets {
    /// Agents running in `worktree` inside Fuji, the agent chat, and
    /// profiles that take a first prompt.
    pub(crate) fn gather(rv: &RepoView, worktree: Option<PathBuf>, cx: &App) -> Self {
        let terminals = worktree
            .as_deref()
            .map(|w| running_terminals(rv, w, cx))
            .unwrap_or_default();
        let chat = {
            let c = rv.agent_chat().read(cx);
            match &worktree {
                Some(w) if c.workdir() == w && !c.is_idle() => {
                    Some((c.agent_name().to_string(), true))
                }
                Some(_) if c.is_idle() => Some((c.agent_name().to_string(), false)),
                _ => None,
            }
        };
        let cfg = profiles::terminal_config(cx);
        let new_profiles: Vec<NewProfile> =
            cfg.profiles
                .iter()
                .filter_map(|p| {
                    let command = p.command()?;
                    (board_agent::agent_kind(&command).is_some() || command.contains("{prompt}"))
                        .then(|| NewProfile {
                            name: p.name.clone(),
                            command,
                        })
                })
                .collect();
        let launcher = cfg
            .board_launcher
            .filter(|l| l.available())
            .unwrap_or(Launcher::Terminal);
        SendTargets {
            worktree,
            terminals,
            chat,
            profiles: new_profiles,
            launcher,
        }
    }
}

impl SendDialog {
    /// The dialog for a message about `branch`; the first running agent is
    /// picked.
    pub(crate) fn new(
        targets: SendTargets,
        branch: String,
        text: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let SendTargets {
            worktree,
            terminals,
            chat,
            profiles,
            launcher,
        } = targets;
        let target = terminals
            .first()
            .map(|(id, _)| Target::Terminal(*id))
            .or_else(|| chat.as_ref().filter(|c| c.1).map(|_| Target::Chat))
            .or_else(|| (!profiles.is_empty()).then_some(Target::New(0)))
            .or_else(|| chat.as_ref().map(|_| Target::Chat));
        SendDialog {
            branch,
            worktree,
            terminals,
            chat,
            profiles,
            launcher,
            target,
            prompt: cx.new(|cx| {
                let mut s = TextareaState::new(window, cx).auto_grow(8, 16);
                s.set_value(text, window, cx);
                s
            }),
            error: None,
        }
    }

    /// The pick and the message, or why Send can't go yet (shown in the
    /// dialog).
    pub(crate) fn choice(&mut self, cx: &mut Context<Self>) -> Option<SendChoice> {
        let text = self.prompt.read(cx).value().trim().to_string();
        let fail = |this: &mut Self, msg: &str, cx: &mut Context<Self>| {
            this.error = Some(msg.to_string());
            cx.notify();
            None
        };
        let Some(target) = self.target.clone() else {
            return fail(self, "Pick where to send it.", cx);
        };
        if text.is_empty() {
            return fail(self, "The message is empty.", cx);
        }
        let profile = match target {
            Target::New(i) => self
                .profiles
                .get(i)
                .map(|p| (p.name.clone(), p.command.clone())),
            _ => None,
        };
        Some(SendChoice {
            target,
            text,
            worktree: self.worktree.clone(),
            profile,
            launcher: self.launcher,
        })
    }

    fn row(
        &self,
        id: String,
        target: Target,
        title: String,
        detail: Option<String>,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        let t = cx.theme().clone();
        let on = self.target.as_ref() == Some(&target);
        let accent = crate::theme::accent(cx);
        h_flex()
            .id(gpui_kit::ElementId::Name(SharedString::from(id)))
            .gap_2()
            .px_2()
            .py_1p5()
            .items_start()
            .rounded_md()
            .border_1()
            .border_color(if on {
                accent
            } else {
                crate::theme::hairline(cx)
            })
            .when(on, |d| d.bg(accent.opacity(0.08)))
            .cursor_pointer()
            .hover(|s| s.bg(t.list_hover))
            .child(
                div()
                    .flex_none()
                    .text_sm()
                    .text_color(if on { accent } else { t.muted_foreground })
                    .child(if on { "◉" } else { "○" }),
            )
            .child(
                v_flex()
                    .min_w_0()
                    .child(div().text_sm().child(title))
                    .when_some(detail, |d, s| {
                        d.child(div().text_xs().text_color(t.muted_foreground).child(s))
                    }),
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                this.target = Some(target.clone());
                this.error = None;
                cx.notify();
            }))
            .into_any_element()
    }
}

impl Render for SendDialog {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme().clone();
        let section = |s: &'static str| {
            div()
                .pt_1()
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(t.muted_foreground)
                .child(s)
        };
        let where_new = match &self.worktree {
            Some(p) => format!("In {}", p.display()),
            None => format!(
                "In a new worktree on {}, next to this repository",
                self.branch
            ),
        };
        let launcher = self.launcher.label();
        let mut rows: Vec<gpui_kit::AnyElement> = Vec::new();
        for (id, label) in self.terminals.clone() {
            rows.push(self.row(
                format!("sa-term-{id}"),
                Target::Terminal(id),
                format!("Terminal: {label}"),
                Some("Pasted into the agent, then Enter".into()),
                cx,
            ));
        }
        if let Some((name, running)) = self.chat.clone() {
            rows.push(self.row(
                "sa-chat".into(),
                Target::Chat,
                format!("Agent chat: {name}"),
                Some(if running {
                    "Running in this worktree".into()
                } else {
                    "Starts in this worktree".into()
                }),
                cx,
            ));
        }
        for (i, p) in self.profiles.iter().enumerate() {
            let name = p.name.clone();
            rows.push(self.row(
                format!("sa-new-{i}"),
                Target::New(i),
                format!("New agent: {name}"),
                Some(format!("{where_new}, in {launcher}")),
                cx,
            ));
        }
        v_flex()
            .gap_2()
            .child(section("Send to"))
            .when(rows.is_empty(), |d| {
                d.child(div().text_sm().text_color(t.muted_foreground).child(
                    "No agent runs in this branch's worktree, and no agent profile \
                         takes a prompt (Claude Code or Codex, or a command with {prompt}). Add \
                         one in Settings ▸ Terminal.",
                ))
            })
            .child(
                div()
                    .id("sa-targets")
                    .max_h(px(220.))
                    .overflow_y_scroll()
                    .child(v_flex().gap_1().children(rows)),
            )
            .child(section("Message"))
            .child(
                Textarea::new(&self.prompt)
                    .aria_label("Message to the agent")
                    .small(),
            )
            .when_some(self.error.clone(), |d, e| {
                d.child(
                    div()
                        .text_sm()
                        .text_color(crate::theme::removed(cx))
                        .child(e),
                )
            })
    }
}

/// Terminal tabs in `worktree` where an agent runs.
fn running_terminals(rv: &RepoView, worktree: &Path, cx: &App) -> Vec<(u64, String)> {
    rv.terminal_panel().read(cx).agent_tabs_in(worktree, cx)
}

impl PullRequestsPane {
    /// Opens Send to Agent for the picked threads.
    pub(super) fn open_send_to_agent(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(d) = self.detail.as_ref() else {
            return;
        };
        let Some(pr) = d.detail.as_ref().map(|d| d.pr.clone()) else {
            return;
        };
        let threads: Vec<&ReviewThread> = d
            .threads
            .iter()
            .filter(|t| self.picked.contains(&t.id))
            .collect();
        if threads.is_empty() {
            self.notify_info("Pick review threads to send first.".into(), cx);
            return;
        }
        let text = review_prompt(&pr, &threads);
        let rv = self.repo_view.read(cx);
        let worktree = pr_worktree(&rv.model().worktrees, &pr).map(|w| w.path.clone());
        let targets = SendTargets::gather(rv, worktree, cx);
        let branch = agent_branch(&pr);
        let count = threads.len();
        let state = cx.new(|cx| SendDialog::new(targets, branch, text, window, cx));
        let pane = cx.entity().downgrade();
        let done = Rc::new(Cell::new(false));
        let submit = {
            let state = state.clone();
            Rc::new(move |window: &mut Window, cx: &mut App| {
                if done.get() {
                    return;
                }
                let Some(c) = state.update(cx, |s, cx| s.choice(cx)) else {
                    return;
                };
                done.set(true);
                window.close_dialog(cx);
                pane.update(cx, |this, cx| {
                    this.send_to_agent(
                        c.target, c.text, c.worktree, c.profile, c.launcher, window, cx,
                    )
                })
                .ok();
            })
        };
        window.open_dialog(cx, move |dialog, _window, _cx| {
            let ok = submit.clone();
            dialog
                .title(if count == 1 {
                    "Send 1 Review Comment to an Agent".to_string()
                } else {
                    format!("Send {count} Review Comments to an Agent")
                })
                .w(px(640.))
                .child(state.clone())
                .footer(
                    h_flex()
                        .justify_end()
                        .gap_2()
                        .child(
                            Button::new("sa-cancel")
                                .label("Cancel")
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        )
                        .child(
                            Button::new("sa-send")
                                .primary()
                                .label("Send")
                                .on_click(move |_, window, cx| ok(window, cx)),
                        ),
                )
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn send_to_agent(
        &mut self,
        target: Target,
        text: String,
        worktree: Option<PathBuf>,
        profile: Option<(String, String)>,
        launcher: Launcher,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let n = self.picked.len();
        let what = if n == 1 {
            "1 review comment".to_string()
        } else {
            format!("{n} review comments")
        };
        match target {
            Target::Terminal(id) => {
                let sent = self.repo_view.update(cx, |rv, cx| {
                    rv.set_terminal_visible(true, cx);
                    rv.terminal_panel()
                        .clone()
                        .update(cx, |p, cx| p.send_to_tab(id, &text, cx))
                });
                if sent {
                    self.notify_info(format!("Sent {what} to the agent's terminal."), cx);
                    self.picked.clear();
                } else {
                    self.notify_error(
                        "Couldn't send to the agent",
                        "Its terminal tab has closed.".into(),
                        cx,
                    );
                }
            }
            Target::Chat => {
                let Some(worktree) = worktree else {
                    return;
                };
                let sent = self.repo_view.update(cx, |rv, cx| {
                    let chat = rv.agent_chat().clone();
                    let sent = chat.update(cx, |c, cx| {
                        c.set_workdir(worktree, cx);
                        c.send_message(text, cx)
                    });
                    if sent && !rv.agent_chat_shown() {
                        rv.toggle_agent_chat(window, cx);
                    }
                    sent
                });
                if sent {
                    self.notify_info(format!("Sent {what} to the agent chat."), cx);
                    self.picked.clear();
                } else {
                    self.notify_error(
                        "Couldn't send to the agent chat",
                        "It is busy with a turn. Try again when it has finished.".into(),
                        cx,
                    );
                }
            }
            Target::New(_) => {
                let Some((profile_name, command)) = profile else {
                    return;
                };
                self.start_review_agent(
                    text,
                    worktree,
                    profile_name,
                    command,
                    launcher,
                    what,
                    window,
                    cx,
                );
            }
        }
        cx.notify();
    }

    /// Makes the PR worktree when needed, then starts the agent there with
    /// the message as its first prompt and puts it on the board.
    #[allow(clippy::too_many_arguments)]
    fn start_review_agent(
        &mut self,
        text: String,
        worktree: Option<PathBuf>,
        profile_name: String,
        command: String,
        launcher: Launcher,
        what: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (Some(forge), Some(pr)) = (
            self.forge(),
            self.detail
                .as_ref()
                .and_then(|d| d.detail.as_ref())
                .map(|d| d.pr.clone()),
        ) else {
            return;
        };
        let spec = forge.fetch_spec(&pr);
        let base_remote = forge.repo().remote.clone();
        let repo = self.repo_view.read(cx).repo().clone();
        let new_path = git_ops::default_worktree_path(&repo, pr.number);
        let custom = profiles::terminal_config(cx).custom_launcher.clone();
        // The shell that runs the command (as the board's Start agent).
        let shell = match launcher {
            Launcher::Terminal => ShellKind::of(&crate::terminal::login_shell()),
            _ => ShellKind::native(),
        };
        let number = pr.number;
        let task = self.repo_view.update(cx, |rv, cx| {
            rv.run_git_op_then(
                GitOp::new(format!("Agent for PR #{number}")).refresh(RefreshScope::FULL),
                move |ctx| {
                    let path = match worktree {
                        Some(p) => p,
                        None => {
                            if new_path.exists() {
                                anyhow::bail!(
                                    "{} already exists but isn't this PR's worktree",
                                    new_path.display()
                                );
                            }
                            prepare_worktree(
                                &ctx.repo,
                                &ctx.net,
                                &spec,
                                &base_remote,
                                &pr,
                                &new_path,
                            )?
                        }
                    };
                    let branch = agent_branch(&pr);
                    let task = format!("Review comments on PR #{number}");
                    let (agent, line, outcome) = launch_agent(
                        &ctx.repo,
                        &path,
                        &branch,
                        &command,
                        text,
                        &task,
                        profile_name,
                        launcher,
                        &custom,
                        shell,
                    );
                    Ok((path, agent, line, outcome))
                },
                move |rv,
                      (path, agent, line, outcome): (
                    PathBuf,
                    String,
                    String,
                    Result<String, String>,
                ),
                      window,
                      cx| {
                    if launcher == Launcher::Terminal && outcome.is_ok() {
                        crate::terminal::open_agent_tab(rv, path, line, agent.clone(), window, cx);
                    }
                    (agent, outcome)
                },
                window,
                cx,
            )
        });
        cx.spawn(async move |this, cx| {
            let Some((agent, outcome)) = task.await else {
                return;
            };
            this.update(cx, |this, cx| match outcome {
                Ok(w) => {
                    let place = if w.is_empty() {
                        String::new()
                    } else {
                        format!(" ({w})")
                    };
                    this.notify_info(format!("Started {agent} with {what}{place}."), cx);
                    this.picked.clear();
                    cx.notify();
                }
                Err(e) => this.notify_error(
                    "Couldn't start the agent",
                    format!("{e} The worktree is ready; start an agent there by hand."),
                    cx,
                ),
            })
            .ok();
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TestRepo;
    use chrono::Utc;
    use forge::{Comment, PrState, Side, User};

    fn pr(fork: bool) -> PullRequest {
        let now = Utc::now();
        PullRequest {
            number: 7,
            title: "Fix login ".into(),
            state: PrState::Open,
            draft: false,
            author: user("ann"),
            head_ref: "feature".into(),
            head_sha: None,
            head_repo_clone_url: fork.then(|| "https://example.com/fork.git".to_string()),
            base_ref: "main".into(),
            created_at: now,
            updated_at: now,
            web_url: String::new(),
            labels: Vec::new(),
            comments_count: None,
            checks: None,
        }
    }

    fn user(login: &str) -> User {
        User {
            login: login.into(),
            display_name: None,
            avatar_url: None,
        }
    }

    fn thread(
        path: &str,
        line: Option<u32>,
        outdated: bool,
        bodies: &[(&str, &str)],
    ) -> ReviewThread {
        ReviewThread {
            id: path.into(),
            path: path.into(),
            side: Side::Right,
            line,
            resolved: false,
            outdated,
            comments: bodies
                .iter()
                .enumerate()
                .map(|(i, (who, body))| Comment {
                    id: i.to_string(),
                    author: user(who),
                    body: body.to_string(),
                    created_at: Utc::now(),
                    web_url: None,
                })
                .collect(),
        }
    }

    fn wt(path: &str, branch: Option<&str>) -> Worktree {
        Worktree {
            path: path.into(),
            head: None,
            branch: branch.map(str::to_string),
            is_main: false,
            is_bare: false,
            is_detached: branch.is_none(),
            locked: None,
            prunable: None,
            changed_files: None,
            ahead_behind: None,
        }
    }

    #[test]
    fn branch_and_worktree_for_the_agent() {
        assert_eq!(agent_branch(&pr(false)), "feature");
        assert_eq!(agent_branch(&pr(true)), "pr/7");
        let wts = vec![wt("/r", Some("main")), wt("/r-pr-7", Some("pr/7"))];
        // Same repo: the PR's own branch first, else a checked-out pr/7.
        assert_eq!(
            pr_worktree(&wts, &pr(false)).unwrap().path,
            PathBuf::from("/r-pr-7")
        );
        let wts2 = vec![wts[1].clone(), wt("/r-feature", Some("feature"))];
        assert_eq!(
            pr_worktree(&wts2, &pr(false)).unwrap().path,
            PathBuf::from("/r-feature")
        );
        assert!(pr_worktree(&wts[..1], &pr(true)).is_none());
    }

    #[test]
    fn prompt_lists_threads_with_places_and_authors() {
        let a = thread(
            "src/a.rs",
            Some(12),
            false,
            &[("bob", "Use a guard.\n\nLike `?`."), ("ann", "ok")],
        );
        let b = thread("README.md", None, true, &[("cy", "Typo")]);
        let text = review_prompt(&pr(false), &[&a, &b]);
        assert_eq!(
            text,
            "Please address these 2 review comments on pull request #7 \"Fix login\" (branch \
             feature into main):\n\
             \n1. src/a.rs:12\n   bob: Use a guard.\n\n   Like `?`.\n   ann: ok\n\
             \n2. README.md (outdated: the code has moved since)\n   cy: Typo\n\
             \nMake the changes in this worktree, run the relevant tests, and commit the fixes \
             on this branch. Say which comments you didn't change anything for, and why."
        );
        assert!(review_prompt(&pr(false), &[&a]).starts_with("Please address this review comment"));
    }

    /// A repo with `main` and `feature` on a bare origin, `feature` deleted
    /// locally and published as PR 7's head too.
    fn setup() -> (TestRepo, String) {
        let t = TestRepo::new();
        t.commit("base", &[("a.txt", "a\n")]);
        t.add_bare_origin();
        t.git(&["push", "-q", "origin", "main"]);
        t.git(&["checkout", "-q", "-b", "feature"]);
        let head = t.commit("Add b", &[("b.txt", "b\n")]);
        t.git(&["push", "-q", "origin", "feature", "HEAD:refs/pull/7/head"]);
        t.git(&["checkout", "-q", "main"]);
        t.git(&["branch", "-q", "-D", "feature"]);
        (t, head)
    }

    fn spec() -> FetchSpec {
        FetchSpec {
            remote: "origin".into(),
            refspec: "refs/pull/7/head:refs/fuji/pr/7".into(),
            local_ref: "refs/fuji/pr/7".into(),
        }
    }

    #[test]
    fn same_repo_pr_gets_its_branch_tracking_the_remote() {
        let (t, head) = setup();
        let path = t.path().with_file_name(format!(
            "{}-agent",
            t.path().file_name().unwrap().to_string_lossy()
        ));
        let got = prepare_worktree(
            &t.repo,
            &NetOptions::default(),
            &spec(),
            "origin",
            &pr(false),
            &path,
        )
        .unwrap();
        let wt = Repo::open(&got).unwrap();
        assert_eq!(wt.head_branch().unwrap().as_deref(), Some("feature"));
        assert_eq!(wt.rev_parse("HEAD").unwrap().unwrap().as_str(), head);
        assert_eq!(
            t.git(&["rev-parse", "--abbrev-ref", "feature@{upstream}"])
                .trim(),
            "origin/feature"
        );
        let _ = std::fs::remove_dir_all(&path);
    }

    #[test]
    fn fork_pr_gets_pr_branch_and_behind_branch_catches_up() {
        let (t, head) = setup();
        let path = t.path().with_file_name(format!(
            "{}-fork",
            t.path().file_name().unwrap().to_string_lossy()
        ));
        let got = prepare_worktree(
            &t.repo,
            &NetOptions::default(),
            &spec(),
            "origin",
            &pr(true),
            &path,
        )
        .unwrap();
        let wt = Repo::open(&got).unwrap();
        assert_eq!(wt.head_branch().unwrap().as_deref(), Some("pr/7"));
        let _ = std::fs::remove_dir_all(&path);

        // A local `feature` one commit behind is fast-forwarded.
        t.git(&["fetch", "-q", "origin", "feature"]);
        t.git(&["branch", "-q", "feature", &format!("{head}~1")]);
        let path = t.path().with_file_name(format!(
            "{}-ff",
            t.path().file_name().unwrap().to_string_lossy()
        ));
        prepare_worktree(
            &t.repo,
            &NetOptions::default(),
            &spec(),
            "origin",
            &pr(false),
            &path,
        )
        .unwrap();
        assert_eq!(t.git(&["rev-parse", "feature"]).trim(), head);
        let _ = std::fs::remove_dir_all(&path);
    }
}
