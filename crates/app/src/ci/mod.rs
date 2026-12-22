//! CONTRACT: `CiPane` is created once per repository tab by `RepoView::new`
//! (`CiPane::new(repo_view, window, cx)`) and rendered by `RepoView` when
//! the centre mode is CI (View ▸ CI). `RepoView::show_ci` opens it on a
//! branch (the worktree board's CI marks and the pull request Checks chip
//! use it).
//!
//! Flow: the first time the pane is shown it finds the repository's GitHub
//! remote and the token saved under Pull Requests (as the worktree board
//! does), then lists recent GitHub Actions runs. Left: the branches checked
//! out in worktrees, then other branches with recent runs, each with the
//! state of its newest tested commit. Middle: that branch's runs. Right:
//! the picked run's jobs and steps; for a failed job, the failed step's log
//! cut down to the part that matters ([`logic::failure_excerpt`]), with
//! Copy, the whole log, and Send to Agent, which hands the excerpt to an
//! agent in the branch's worktree (the dialog is shared with pull request
//! review comments, `crate::pr::to_agent`). While a shown run is still
//! going it is polled. Every forge call runs on the background executor.

pub mod logic;

use std::cell::Cell;
use std::collections::HashMap;
use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use forge::{ChecksState, CiJob, CiRun, Forge};
use git_core::board_agent::{Launcher, ShellKind};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{
    ActiveTheme as _, Icon, Selectable as _, Sizable as _, WindowExt as _, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, AnyWindowHandle, App, AppContext as _, ClickEvent, Context, Entity, FocusHandle,
    Focusable, FontWeight, Hsla, InteractiveElement as _, IntoElement, ParentElement as _, Render,
    SharedString, StatefulInteractiveElement as _, Styled as _, Subscription, Task,
    UniformListScrollHandle, Window, div, px, uniform_list,
};

use crate::icons::IconName;
use crate::pr::to_agent::{self, SendDialog, SendTargets, Target};
use crate::repo_view::{CenterMode, GitOp, RefreshScope, RepoEvent, RepoView};
use crate::terminal as profiles;
use crate::theme;
use logic::Excerpt;

/// Recent runs asked for, across branches (for the branch list's marks).
const RECENT_RUNS: usize = 100;
/// Runs listed per branch.
const BRANCH_RUNS: usize = 30;
/// How often a shown run that is still going is asked about again.
const POLL: Duration = Duration::from_secs(15);
/// Lines of the whole log shown at most (the end is kept).
const WHOLE_LOG_LINES: usize = 20_000;
/// Column widths.
const BRANCHES_W: f32 = 230.;
const RUNS_W: f32 = 320.;
/// Height of a log line.
const LOG_LINE_H: f32 = 18.;

/// The connection to the forge.
enum Link {
    Idle,
    Connecting,
    Ready(Arc<dyn Forge>),
    /// Why there are no runs to show.
    Off(Off),
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Off {
    /// No remote on a forge Fuji knows.
    NoRemote,
    /// A GitHub remote, but no saved token for it.
    SignedOut(String),
    /// The forge isn't GitHub.
    Unsupported,
}

/// Something asked of the forge.
struct Loadable<T> {
    data: Option<T>,
    loading: bool,
    error: Option<String>,
}

impl<T> Default for Loadable<T> {
    fn default() -> Self {
        Loadable {
            data: None,
            loading: false,
            error: None,
        }
    }
}

/// The log of the picked job.
struct LogState {
    job: u64,
    loading: bool,
    error: Option<String>,
    excerpt: Option<Excerpt>,
    /// The whole log, as shown (workflow commands as words).
    whole: Vec<String>,
    /// Show `whole` instead of the excerpt.
    show_whole: bool,
}

/// A branch in the left column.
struct BranchRow {
    name: String,
    /// The worktree's folder name, when one is on the branch.
    worktree: Option<String>,
    state: Option<ChecksState>,
}

pub struct CiPane {
    repo_view: Entity<RepoView>,
    window: AnyWindowHandle,
    focus_handle: FocusHandle,
    visible: bool,
    link: Link,
    recent: Loadable<Vec<CiRun>>,
    states: HashMap<String, ChecksState>,
    branch: Option<String>,
    runs: Loadable<Vec<CiRun>>,
    run: Option<u64>,
    jobs: Loadable<Vec<CiJob>>,
    job: Option<u64>,
    log: Option<LogState>,
    log_scroll: UniformListScrollHandle,
    /// Bumped when the picked branch / run changes, so late answers about
    /// an older pick are dropped.
    generation: u64,
    _subs: Vec<Subscription>,
    _poll: Task<()>,
}

impl CiPane {
    pub fn new(repo_view: Entity<RepoView>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let subs = vec![cx.subscribe(&repo_view, |this, rv, ev: &RepoEvent, cx| {
            let visible = rv.read(cx).center_mode() == CenterMode::Ci;
            let became = visible && !this.visible;
            this.visible = visible;
            if became && matches!(ev, RepoEvent::LayoutChanged) {
                this.on_shown(cx);
            }
        })];
        let poll = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(POLL).await;
                if this.update(cx, |this, cx| this.on_tick(cx)).is_err() {
                    break;
                }
            }
        });
        CiPane {
            repo_view,
            window: window.window_handle(),
            focus_handle: cx.focus_handle(),
            visible: false,
            link: Link::Idle,
            recent: Loadable::default(),
            states: HashMap::new(),
            branch: None,
            runs: Loadable::default(),
            run: None,
            jobs: Loadable::default(),
            job: None,
            log: None,
            log_scroll: UniformListScrollHandle::new(),
            generation: 0,
            _subs: subs,
            _poll: poll,
        }
    }

    /// Picks `branch` (or keeps the current pick when `None`) and loads.
    /// Called by `RepoView::show_ci` after it switched to the CI mode.
    pub fn open_branch(&mut self, branch: Option<String>, cx: &mut Context<Self>) {
        self.visible = true;
        if let Some(b) = branch {
            self.pick_branch(b, cx);
        }
        self.on_shown(cx);
    }

    fn on_shown(&mut self, cx: &mut Context<Self>) {
        if self.branch.is_none() {
            let rv = self.repo_view.read(cx);
            self.branch = rv.model().current_branch().map(str::to_string);
        }
        match self.link {
            // Signed in under Pull Requests meanwhile? Look again.
            Link::Idle | Link::Off(Off::SignedOut(_)) => self.connect(cx),
            Link::Ready(_) => self.refresh(cx),
            _ => {}
        }
        cx.notify();
    }

    fn on_tick(&mut self, cx: &mut Context<Self>) {
        if !self.visible || !matches!(self.link, Link::Ready(_)) {
            return;
        }
        let going = |r: &CiRun| r.state == ChecksState::Pending;
        let runs_going = self
            .runs
            .data
            .as_ref()
            .is_some_and(|r| r.iter().take(5).any(going));
        let jobs_going = self
            .jobs
            .data
            .as_ref()
            .is_some_and(|j| j.iter().any(|j| j.state == ChecksState::Pending));
        if runs_going || jobs_going {
            self.refresh(cx);
        }
    }

    fn forge(&self) -> Option<Arc<dyn Forge>> {
        match &self.link {
            Link::Ready(f) => Some(f.clone()),
            _ => None,
        }
    }

    // ------------------------------------------------------- connecting

    fn connect(&mut self, cx: &mut Context<Self>) {
        self.link = Link::Connecting;
        let repo = self.repo_view.read(cx).repo().clone();
        cx.spawn(async move |this, cx| {
            let found = cx
                .background_spawn(async move {
                    let overrides = crate::pr::git_ops::read_overrides(&repo);
                    let Some(target) = forge::detect::detect_all(&repo, &overrides)
                        .into_iter()
                        .next()
                    else {
                        return Err(Off::NoRemote);
                    };
                    if target.kind != forge::ProviderKind::GitHub {
                        return Err(Off::Unsupported);
                    }
                    let host = target.host.clone();
                    let saved = crate::pr::token_store::load(target.kind, &target.host);
                    let Some((creds, _)) = forge::auth::find(
                        target.kind,
                        &target.host,
                        saved.as_deref(),
                        Some(&repo.workdir),
                    )
                    .ok()
                    .flatten() else {
                        return Err(Off::SignedOut(host));
                    };
                    let f: Arc<dyn Forge> = Arc::from(forge::connect(target, creds));
                    Ok(f)
                })
                .await;
            this.update(cx, |this, cx| {
                match found {
                    Ok(f) => {
                        this.link = Link::Ready(f);
                        this.refresh(cx);
                    }
                    Err(off) => this.link = Link::Off(off),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn try_again(&mut self, cx: &mut Context<Self>) {
        self.link = Link::Idle;
        self.recent = Loadable::default();
        self.runs = Loadable::default();
        self.jobs = Loadable::default();
        self.log = None;
        self.connect(cx);
        cx.notify();
    }

    /// Text for a failed forge call.
    fn error_text(e: &forge::Error) -> String {
        match e {
            forge::Error::Unauthorized { host, message } => format!(
                "{host} refused the token ({message}). It needs read access to Actions: a \
                 fine-grained token with Actions (read), or a classic token with the \
                 \u{201c}repo\u{201d} scope."
            ),
            forge::Error::NotFound(_) => {
                "Not found. The token may not see this repository's Actions.".into()
            }
            forge::Error::Http { status: 410, .. } => "The log has expired on GitHub.".into(),
            forge::Error::Unsupported(_) => {
                "CI runs are shown for GitHub Actions only for now.".into()
            }
            e => e.to_string(),
        }
    }

    // ----------------------------------------------------------- loading

    /// Reloads the branch marks, the picked branch's runs and the picked
    /// run's jobs (keeping the picks).
    fn refresh(&mut self, cx: &mut Context<Self>) {
        self.load_recent(cx);
        self.load_runs(cx);
        if let Some(run) = self.run {
            self.load_jobs(run, cx);
        }
    }

    fn load_recent(&mut self, cx: &mut Context<Self>) {
        let Some(forge) = self.forge() else { return };
        if self.recent.loading {
            return;
        }
        self.recent.loading = true;
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move { forge.ci_runs(None, RECENT_RUNS) })
                .await;
            this.update(cx, |this, cx| {
                this.recent.loading = false;
                match result {
                    Ok(runs) => {
                        this.states = logic::branch_states(&runs);
                        this.recent.data = Some(runs);
                        this.recent.error = None;
                    }
                    Err(forge::Error::Unsupported(_)) => this.link = Link::Off(Off::Unsupported),
                    Err(e) => this.recent.error = Some(Self::error_text(&e)),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn load_runs(&mut self, cx: &mut Context<Self>) {
        let (Some(forge), Some(branch)) = (self.forge(), self.branch.clone()) else {
            return;
        };
        self.runs.loading = true;
        let generation = self.generation;
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move { forge.ci_runs(Some(&branch), BRANCH_RUNS) })
                .await;
            this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                this.runs.loading = false;
                match result {
                    Ok(runs) => {
                        let keep = this.run.filter(|id| runs.iter().any(|r| r.id == *id));
                        let first = runs.first().map(|r| r.id);
                        this.runs.data = Some(runs);
                        this.runs.error = None;
                        if keep.is_none()
                            && let Some(id) = first
                        {
                            this.pick_run(id, cx);
                        }
                    }
                    Err(e) => this.runs.error = Some(Self::error_text(&e)),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn load_jobs(&mut self, run: u64, cx: &mut Context<Self>) {
        let Some(forge) = self.forge() else { return };
        self.jobs.loading = true;
        let generation = self.generation;
        cx.spawn(async move |this, cx| {
            let result = cx.background_spawn(async move { forge.ci_jobs(run) }).await;
            this.update(cx, |this, cx| {
                if this.generation != generation || this.run != Some(run) {
                    return;
                }
                this.jobs.loading = false;
                match result {
                    Ok(jobs) => {
                        let keep = this
                            .job
                            .and_then(|id| jobs.iter().find(|j| j.id == id))
                            .map(|j| (j.id, j.state));
                        let pick = match keep {
                            Some((id, _)) => Some(id),
                            None => logic::first_job(&jobs).map(|i| jobs[i].id),
                        };
                        this.jobs.data = Some(jobs);
                        this.jobs.error = None;
                        if let Some(id) = pick {
                            this.pick_job(id, cx);
                        }
                    }
                    Err(e) => this.jobs.error = Some(Self::error_text(&e)),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn load_log(&mut self, job: CiJob, cx: &mut Context<Self>) {
        let Some(forge) = self.forge() else { return };
        let id = job.id;
        self.log = Some(LogState {
            job: id,
            loading: true,
            error: None,
            excerpt: None,
            whole: Vec::new(),
            show_whole: false,
        });
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    let raw = forge.ci_job_log(id)?;
                    let excerpt = logic::failure_excerpt(&raw, &job, logic::EXCERPT_LINES);
                    let mut whole: Vec<String> = logic::parse_log(&raw)
                        .iter()
                        .filter_map(|l| logic::display_text(&l.text))
                        .collect();
                    if whole.len() > WHOLE_LOG_LINES {
                        let cut = whole.len() - WHOLE_LOG_LINES;
                        whole.drain(..cut);
                        whole.insert(0, logic::skip_marker(cut));
                    }
                    Ok::<_, forge::Error>((excerpt, whole))
                })
                .await;
            this.update(cx, |this, cx| {
                let Some(log) = this.log.as_mut().filter(|l| l.job == id) else {
                    return;
                };
                log.loading = false;
                match result {
                    Ok((excerpt, whole)) => {
                        // Open on the first error (a few lines above it).
                        let at = logic::first_error(&excerpt.lines).saturating_sub(4);
                        log.excerpt = Some(excerpt);
                        log.whole = whole;
                        this.log_scroll
                            .scroll_to_item(at, gpui_kit::ScrollStrategy::Top);
                    }
                    Err(e) => log.error = Some(Self::error_text(&e)),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    // ------------------------------------------------------------ picks

    fn pick_branch(&mut self, branch: String, cx: &mut Context<Self>) {
        if self.branch.as_deref() == Some(branch.as_str()) && self.runs.data.is_some() {
            return;
        }
        self.generation += 1;
        self.branch = Some(branch);
        self.runs = Loadable::default();
        self.run = None;
        self.jobs = Loadable::default();
        self.job = None;
        self.log = None;
        self.load_runs(cx);
        cx.notify();
    }

    fn pick_run(&mut self, id: u64, cx: &mut Context<Self>) {
        if self.run == Some(id) && self.jobs.data.is_some() {
            return;
        }
        self.generation += 1;
        self.run = Some(id);
        self.jobs = Loadable::default();
        self.job = None;
        self.log = None;
        self.load_jobs(id, cx);
        cx.notify();
    }

    fn pick_job(&mut self, id: u64, cx: &mut Context<Self>) {
        self.job = Some(id);
        let Some(job) = self.current_job().cloned() else {
            return;
        };
        let have = self.log.as_ref().is_some_and(|l| l.job == id);
        if job.state == ChecksState::Failure && !have {
            self.load_log(job, cx);
        } else if job.state != ChecksState::Failure {
            self.log = None;
        }
        cx.notify();
    }

    fn current_run(&self) -> Option<&CiRun> {
        let id = self.run?;
        self.runs.data.as_ref()?.iter().find(|r| r.id == id)
    }

    fn current_job(&self) -> Option<&CiJob> {
        let id = self.job?;
        self.jobs.data.as_ref()?.iter().find(|j| j.id == id)
    }

    /// Worktree branches first (main worktree first), then other branches
    /// with recent runs, newest first.
    fn branch_rows(&self, cx: &App) -> Vec<BranchRow> {
        let rv = self.repo_view.read(cx);
        let mut rows: Vec<BranchRow> = Vec::new();
        let mut wts: Vec<_> = rv
            .model()
            .worktrees
            .iter()
            .filter(|w| !w.is_bare && w.branch.is_some())
            .collect();
        wts.sort_by_key(|w| !w.is_main);
        for w in wts {
            let name = w.branch.clone().unwrap_or_default();
            if rows.iter().any(|r| r.name == name) {
                continue;
            }
            rows.push(BranchRow {
                state: self.states.get(&name).copied(),
                worktree: Some(w.display_name()),
                name,
            });
        }
        if let Some(runs) = &self.recent.data {
            for r in runs {
                if r.branch.is_empty() || rows.iter().any(|b| b.name == r.branch) {
                    continue;
                }
                rows.push(BranchRow {
                    name: r.branch.clone(),
                    worktree: None,
                    state: self.states.get(&r.branch).copied(),
                });
            }
        }
        if let Some(b) = &self.branch
            && !rows.iter().any(|r| &r.name == b)
        {
            rows.push(BranchRow {
                name: b.clone(),
                worktree: None,
                state: self.states.get(b).copied(),
            });
        }
        rows
    }

    // ------------------------------------------------------ notifications

    fn push(&self, notification: Notification, cx: &mut App) {
        let handle = self.window;
        cx.defer(move |cx| {
            handle
                .update(cx, |_, window, cx| {
                    window.push_notification(notification, cx)
                })
                .ok();
        });
    }

    fn notify_error(&self, title: &str, message: String, cx: &mut App) {
        let title = SharedString::from(title.to_string());
        self.push(Notification::error(message).title(title), cx);
    }

    fn notify_info(&self, message: String, cx: &mut App) {
        self.push(Notification::info(message), cx);
    }

    // ----------------------------------------------------- send to agent

    /// The message for the picked failed job, and the branch's worktree.
    fn prompt(&self, cx: &App) -> Option<(String, String, Option<PathBuf>)> {
        let run = self.current_run()?;
        let job = self.current_job()?;
        let excerpt = self
            .log
            .as_ref()
            .filter(|l| l.job == job.id)?
            .excerpt
            .as_ref()?;
        let rv = self.repo_view.read(cx);
        let wt = logic::worktree_for_branch(&rv.model().worktrees, &run.branch);
        let moved = wt
            .and_then(|w| w.head.as_deref())
            .is_some_and(|h| !run.head_sha.is_empty() && h != run.head_sha);
        Some((
            logic::ci_prompt(run, job, excerpt, moved),
            run.branch.clone(),
            wt.map(|w| w.path.clone()),
        ))
    }

    fn copy_log(&mut self, cx: &mut Context<Self>) {
        let Some(log) = &self.log else { return };
        let text = if log.show_whole {
            log.whole.join("\n")
        } else {
            match &log.excerpt {
                Some(e) => e.text(),
                None => return,
            }
        };
        cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(text));
        self.notify_info("Copied the log.".into(), cx);
    }

    fn open_send_to_agent(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((text, branch, worktree)) = self.prompt(cx) else {
            return;
        };
        if branch.is_empty() {
            cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(text));
            self.notify_info(
                "This run isn't on a branch, so the failure was copied for you to paste.".into(),
                cx,
            );
            return;
        }
        let targets = SendTargets::gather(self.repo_view.read(cx), worktree, cx);
        let state = cx.new(|cx| SendDialog::new(targets, branch.clone(), text, window, cx));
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
                let branch = branch.clone();
                pane.update(cx, |this, cx| this.send(c, branch, window, cx))
                    .ok();
            })
        };
        window.open_dialog(cx, move |dialog, _window, _cx| {
            let ok = submit.clone();
            dialog
                .title("Send the CI Failure to an Agent")
                .w(px(680.))
                .child(state.clone())
                .footer(
                    h_flex()
                        .justify_end()
                        .gap_2()
                        .child(
                            Button::new("ci-sa-cancel")
                                .label("Cancel")
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        )
                        .child(
                            Button::new("ci-sa-send")
                                .primary()
                                .label("Send")
                                .on_click(move |_, window, cx| ok(window, cx)),
                        ),
                )
        });
    }

    fn send(
        &mut self,
        c: to_agent::SendChoice,
        branch: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match c.target {
            Target::Terminal(id) => {
                let sent = self.repo_view.update(cx, |rv, cx| {
                    rv.set_terminal_visible(true, cx);
                    rv.terminal_panel()
                        .clone()
                        .update(cx, |p, cx| p.send_to_tab(id, &c.text, cx))
                });
                if sent {
                    self.notify_info("Sent the CI failure to the agent's terminal.".into(), cx);
                } else {
                    self.notify_error(
                        "Couldn't send to the agent",
                        "Its terminal tab has closed.".into(),
                        cx,
                    );
                }
            }
            Target::Chat => {
                let Some(worktree) = c.worktree else { return };
                let text = c.text;
                let sent = self.repo_view.update(cx, |rv, cx| {
                    let chat = rv.agent_chat().clone();
                    let sent = chat.update(cx, |ch, cx| {
                        ch.set_workdir(worktree, cx);
                        ch.send_message(text, cx)
                    });
                    if sent && !rv.agent_chat_shown() {
                        rv.toggle_agent_chat(window, cx);
                    }
                    sent
                });
                if sent {
                    self.notify_info("Sent the CI failure to the agent chat.".into(), cx);
                } else {
                    self.notify_error(
                        "Couldn't send to the agent chat",
                        "It is busy with a turn. Try again when it has finished.".into(),
                        cx,
                    );
                }
            }
            Target::New(_) => {
                let Some((profile_name, command)) = c.profile else {
                    return;
                };
                self.start_agent(
                    c.text,
                    branch,
                    c.worktree,
                    profile_name,
                    command,
                    c.launcher,
                    window,
                    cx,
                );
            }
        }
    }

    /// Makes a worktree on `branch` when there is none, then starts the
    /// agent there with the message as its first prompt.
    #[allow(clippy::too_many_arguments)]
    fn start_agent(
        &mut self,
        text: String,
        branch: String,
        worktree: Option<PathBuf>,
        profile_name: String,
        command: String,
        launcher: Launcher,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(forge) = self.forge() else { return };
        let base_remote = forge.repo().remote.clone();
        let repo = self.repo_view.read(cx).repo().clone();
        let new_path = branch_worktree_path(&repo.workdir, &branch);
        let custom = profiles::terminal_config(cx).custom_launcher.clone();
        let shell = match launcher {
            Launcher::Terminal => ShellKind::of(&crate::terminal::login_shell()),
            _ => ShellKind::native(),
        };
        let task_title = match self.current_run() {
            Some(r) => format!("Fix CI: {} on {branch}", r.workflow),
            None => format!("Fix CI on {branch}"),
        };
        let task = self.repo_view.update(cx, |rv, cx| {
            rv.run_git_op_then(
                GitOp::new(format!("Agent for CI on {branch}")).refresh(RefreshScope::FULL),
                move |ctx| {
                    let path = match worktree {
                        Some(p) => p,
                        None => {
                            if new_path.exists() {
                                anyhow::bail!(
                                    "{} already exists but isn't on {branch}",
                                    new_path.display()
                                );
                            }
                            to_agent::prepare_branch_worktree(
                                &ctx.repo,
                                &ctx.net,
                                &base_remote,
                                &branch,
                                &new_path,
                            )?
                        }
                    };
                    let (agent, line, outcome) = to_agent::launch_agent(
                        &ctx.repo,
                        &path,
                        &branch,
                        &command,
                        text,
                        &task_title,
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
                    this.notify_info(format!("Started {agent} on the CI failure{place}."), cx);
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

    // ------------------------------------------------------------ render

    fn render_off(&self, off: &Off, cx: &mut Context<Self>) -> AnyElement {
        let (title, hint) = match off {
            Off::NoRemote => (
                "No GitHub remote".to_string(),
                "CI runs show here for repositories with a GitHub remote.".to_string(),
            ),
            Off::Unsupported => (
                "GitHub Actions only".to_string(),
                "CI runs are shown for GitHub Actions for now.".to_string(),
            ),
            Off::SignedOut(host) => (
                format!("Not signed in to {host}"),
                "Sign in under Pull Requests, then come back here.".to_string(),
            ),
        };
        let signed_out = matches!(off, Off::SignedOut(_));
        crate::ui::empty_state(IconName::Workflow, title, Some(hint.into()), cx)
            .child(
                h_flex()
                    .gap_2()
                    .when(signed_out, |d| {
                        d.child(
                            Button::new("ci-open-prs")
                                .small()
                                .primary()
                                .icon(IconName::GitPullRequest)
                                .label("Open Pull Requests")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.repo_view.update(cx, |rv, cx| {
                                        rv.set_center_mode(CenterMode::PullRequests, cx)
                                    })
                                })),
                        )
                    })
                    .child(
                        Button::new("ci-try-again")
                            .small()
                            .outline()
                            .icon(IconName::RefreshCw)
                            .label("Try Again")
                            .on_click(cx.listener(|this, _, _, cx| this.try_again(cx))),
                    ),
            )
            .into_any_element()
    }

    fn render_branches(&self, cx: &mut Context<Self>) -> AnyElement {
        let rows = self.branch_rows(cx);
        let t = cx.theme().clone();
        let worktree_count = rows.iter().filter(|r| r.worktree.is_some()).count();
        let mut list = v_flex();
        for (i, r) in rows.into_iter().enumerate() {
            if i == worktree_count && i > 0 {
                list = list.child(group_label("Other branches", cx));
            }
            let selected = self.branch.as_deref() == Some(r.name.as_str());
            let name = r.name.clone();
            let hover = t.list_hover;
            list = list.child(
                h_flex()
                    .id(SharedString::from(format!("ci-branch-{name}")))
                    .relative()
                    .px(theme::PAD_X)
                    .py_1p5()
                    .gap_2()
                    .items_center()
                    .cursor_pointer()
                    .when(selected, |d| {
                        d.bg(t.list_active)
                            .child(crate::ui::graph_selection_bar(cx))
                    })
                    .when(!selected, |d| d.hover(move |d| d.bg(hover)))
                    .child(state_mark(r.state, cx))
                    .child(
                        v_flex()
                            .min_w_0()
                            .flex_1()
                            .child(div().text_sm().truncate().child(r.name.clone()))
                            .when_some(r.worktree.clone(), |d, w| {
                                d.child(
                                    h_flex()
                                        .gap_1()
                                        .items_center()
                                        .text_xs()
                                        .text_color(t.muted_foreground)
                                        .child(Icon::new(IconName::FolderGit2).size(px(11.)))
                                        .child(div().truncate().child(w)),
                                )
                            }),
                    )
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        window.focus(&this.focus_handle, cx);
                        this.pick_branch(name.clone(), cx)
                    })),
            );
        }
        if worktree_count > 0 {
            list = v_flex().child(group_label("Worktrees", cx)).child(list);
        }
        v_flex()
            .w(px(BRANCHES_W))
            .flex_none()
            .h_full()
            .border_r_1()
            .border_color(theme::hairline(cx))
            .child(
                crate::ui::pane_header("Branches", cx)
                    .child(div().flex_1())
                    .when(self.recent.loading, |d| d.child(spinner(cx))),
            )
            .when_some(self.recent.error.clone(), |d, e| {
                d.child(
                    div()
                        .px(theme::PAD_X)
                        .py_2()
                        .text_xs()
                        .text_color(theme::removed(cx))
                        .child(e),
                )
            })
            .child(
                div()
                    .id("ci-branches")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(list),
            )
            .into_any_element()
    }

    fn render_runs(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.theme().clone();
        let now = Utc::now();
        let header = crate::ui::pane_header("Runs", cx)
            .child(div().flex_1())
            .when(self.runs.loading, |d| d.child(spinner(cx)))
            .child(
                Button::new("ci-refresh")
                    .ghost()
                    .xsmall()
                    .icon(IconName::RefreshCw)
                    .tooltip("Refresh")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.refresh(cx);
                        cx.notify();
                    })),
            );
        let body: AnyElement = if let Some(e) = &self.runs.error {
            div()
                .p(theme::PAD_X)
                .text_sm()
                .text_color(theme::removed(cx))
                .child(e.clone())
                .into_any_element()
        } else {
            match &self.runs.data {
                None if self.branch.is_none() => {
                    crate::ui::empty_state_plain(IconName::GitBranch, "Pick a branch", None, cx)
                        .into_any_element()
                }
                None => div().into_any_element(),
                Some(runs) if runs.is_empty() => crate::ui::empty_state_plain(
                    IconName::Workflow,
                    "No runs on this branch",
                    Some("GitHub Actions hasn't run on it, or the runs are older than its history keeps.".into()),
                    cx,
                )
                .into_any_element(),
                Some(runs) => {
                    let mut list = v_flex();
                    for r in runs {
                        let selected = self.run == Some(r.id);
                        let id = r.id;
                        let hover = t.list_hover;
                        let short = r.head_sha[..r.head_sha.len().min(7)].to_string();
                        let when = crate::commit_details::relative_time(
                            r.created_at.timestamp(),
                            now.timestamp(),
                        );
                        list = list.child(
                            v_flex()
                                .id(("ci-run", id as usize))
                                .relative()
                                .px(theme::PAD_X)
                                .py_2()
                                .gap_0p5()
                                .border_b_1()
                                .border_color(theme::hairline(cx).opacity(0.6))
                                .cursor_pointer()
                                .when(selected, |d| {
                                    d.bg(t.list_active)
                                        .child(crate::ui::graph_selection_bar(cx))
                                })
                                .when(!selected, |d| d.hover(move |d| d.bg(hover)))
                                .child(
                                    h_flex()
                                        .gap_2()
                                        .items_center()
                                        .child(state_mark(Some(r.state), cx))
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w_0()
                                                .truncate()
                                                .text_sm()
                                                .font_weight(FontWeight::MEDIUM)
                                                .child(if r.title.trim().is_empty() {
                                                    r.workflow.clone()
                                                } else {
                                                    r.title.clone()
                                                }),
                                        ),
                                )
                                .child(
                                    h_flex()
                                        .pl(px(20.))
                                        .gap_1p5()
                                        .text_xs()
                                        .text_color(t.muted_foreground)
                                        .child(format!("{} #{}", r.workflow, r.number))
                                        .child("·")
                                        .child(
                                            div()
                                                .font_family(t.mono_font_family.clone())
                                                .child(short),
                                        )
                                        .child("·")
                                        .child(r.event.clone())
                                        .child("·")
                                        .child(when),
                                )
                                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                    window.focus(&this.focus_handle, cx);
                                    this.pick_run(id, cx)
                                })),
                        );
                    }
                    list.into_any_element()
                }
            }
        };
        v_flex()
            .w(px(RUNS_W))
            .flex_none()
            .h_full()
            .border_r_1()
            .border_color(theme::hairline(cx))
            .child(header)
            .child(
                div()
                    .id("ci-runs")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(body),
            )
            .into_any_element()
    }

    fn render_run(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let Some(run) = self.current_run().cloned() else {
            return crate::ui::empty_state_plain(IconName::Workflow, "Pick a run", None, cx)
                .into_any_element();
        };
        let t = cx.theme().clone();
        let (glyph, word) = crate::pr::logic::checks_badge(run.state);
        let url = run.web_url.clone();
        let header = h_flex()
            .h(theme::HEADER_H)
            .flex_none()
            .px(theme::PAD_X)
            .gap_2()
            .items_center()
            .border_b_1()
            .border_color(theme::hairline(cx))
            .child(
                div()
                    .text_color(state_color(run.state, cx))
                    .child(format!("{glyph} {word}")),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(format!(
                        "{} #{}{}",
                        run.workflow,
                        run.number,
                        if run.attempt > 1 {
                            format!(" · attempt {}", run.attempt)
                        } else {
                            String::new()
                        }
                    )),
            )
            .when(self.jobs.loading, |d| d.child(spinner(cx)))
            .when(!url.is_empty(), |d| {
                d.child(
                    Button::new("ci-open-run")
                        .ghost()
                        .xsmall()
                        .icon(IconName::ExternalLink)
                        .label("Open on GitHub")
                        .on_click(move |_, _, cx| cx.open_url(&url)),
                )
            });
        let mut body = v_flex().gap_1().px(theme::PAD_X).py_2();
        body = body.child(
            div()
                .text_sm()
                .text_color(t.muted_foreground)
                .child(format!(
                    "{} · {} · {}",
                    if run.title.trim().is_empty() {
                        "(no title)".to_string()
                    } else {
                        run.title.clone()
                    },
                    &run.head_sha[..run.head_sha.len().min(10)],
                    run.event
                )),
        );
        if let Some(e) = &self.jobs.error {
            body = body.child(
                div()
                    .text_sm()
                    .text_color(theme::removed(cx))
                    .child(e.clone()),
            );
        }
        let jobs = self.jobs.data.clone().unwrap_or_default();
        if !jobs.is_empty() {
            body = body.child(section_label("Jobs", cx));
            let mut chips = h_flex().flex_wrap().gap_1();
            for j in &jobs {
                let id = j.id;
                let selected = self.job == Some(id);
                let accent = theme::accent(cx);
                chips = chips.child(
                    h_flex()
                        .id(("ci-job", id as usize))
                        .h(px(24.))
                        .px_2()
                        .gap_1()
                        .items_center()
                        .rounded(px(12.))
                        .border_1()
                        .border_color(if selected {
                            accent
                        } else {
                            theme::hairline(cx)
                        })
                        .when(selected, |d| d.bg(accent.opacity(0.08)))
                        .cursor_pointer()
                        .text_xs()
                        .child(state_mark(Some(j.state), cx))
                        .child(j.name.clone())
                        .when_some(j.started_at.zip(j.completed_at), |d, (a, b)| {
                            d.child(
                                div()
                                    .text_color(t.muted_foreground)
                                    .child(logic::duration_text(a, b)),
                            )
                        })
                        .on_click(
                            cx.listener(move |this, _: &ClickEvent, _, cx| this.pick_job(id, cx)),
                        ),
                );
            }
            body = body.child(chips);
        }
        let job = self.current_job().cloned();
        if let Some(job) = &job {
            body = body.child(section_label(&format!("Steps of {}", job.name), cx));
            let failed = job.failed_step().map(|s| s.number);
            let mut steps = v_flex().gap_0p5();
            for s in &job.steps {
                let is_failed = failed == Some(s.number);
                steps = steps.child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .text_sm()
                        .when(is_failed, |d| d.font_weight(FontWeight::SEMIBOLD))
                        .child(state_mark(Some(s.state), cx))
                        .child(
                            div()
                                .w(px(22.))
                                .flex_none()
                                .text_xs()
                                .text_color(t.muted_foreground)
                                .child(s.number.to_string()),
                        )
                        .child(div().flex_1().min_w_0().truncate().child(s.name.clone()))
                        .when_some(s.started_at.zip(s.completed_at), |d, (a, b)| {
                            d.child(
                                div()
                                    .flex_none()
                                    .text_xs()
                                    .text_color(t.muted_foreground)
                                    .child(logic::duration_text(a, b)),
                            )
                        }),
                );
            }
            body = body.child(steps);
        }
        let log = job.as_ref().map(|j| self.render_log(j, window, cx));
        v_flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .child(header)
            .child(
                div()
                    .id("ci-run-body")
                    .flex_none()
                    .max_h(px(320.))
                    .overflow_y_scroll()
                    .child(body),
            )
            .when_some(log, |d, l| d.child(l))
            .into_any_element()
    }

    fn render_log(
        &mut self,
        job: &CiJob,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = cx.theme().clone();
        let muted = t.muted_foreground;
        let note = |s: &str| {
            div()
                .px(theme::PAD_X)
                .py_2()
                .text_sm()
                .text_color(muted)
                .child(s.to_string())
                .into_any_element()
        };
        match job.state {
            ChecksState::Pending => return note("This job is still running."),
            ChecksState::Success => return note("This job passed."),
            ChecksState::Neutral => return note("This job was skipped."),
            ChecksState::Failure => {}
        }
        let Some(log) = self.log.as_ref().filter(|l| l.job == job.id) else {
            return note("Loading the log…");
        };
        if log.loading {
            return note("Loading the log…");
        }
        if let Some(e) = &log.error {
            return div()
                .px(theme::PAD_X)
                .py_2()
                .text_sm()
                .text_color(theme::removed(cx))
                .child(format!("Couldn't load the log. {e}"))
                .into_any_element();
        }
        let Some(excerpt) = log.excerpt.as_ref() else {
            return note("Loading the log…");
        };
        let show_whole = log.show_whole;
        let caption = if show_whole {
            format!("Whole log of {} ({} lines)", job.name, log.whole.len())
        } else {
            match (&excerpt.step, excerpt.skipped) {
                (Some(s), 0) => format!("Log of the failed step \u{201c}{s}\u{201d}"),
                (Some(s), n) => format!(
                    "Log of the failed step \u{201c}{s}\u{201d}: {} of {} lines",
                    excerpt.total - n,
                    excerpt.total
                ),
                (None, 0) => "Log".to_string(),
                (None, n) => format!("Log: {} of {} lines", excerpt.total - n, excerpt.total),
            }
        };
        let count = if show_whole {
            log.whole.len()
        } else {
            excerpt.lines.len()
        };
        let toolbar = h_flex()
            .px(theme::PAD_X)
            .py_1p5()
            .gap_2()
            .items_center()
            .border_t_1()
            .border_b_1()
            .border_color(theme::hairline(cx))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(muted)
                    .child(caption),
            )
            .child(
                Button::new("ci-whole-log")
                    .ghost()
                    .xsmall()
                    .icon(IconName::ScrollText)
                    .label(if show_whole {
                        "Failing Part"
                    } else {
                        "Whole Log"
                    })
                    .selected(show_whole)
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(l) = this.log.as_mut() {
                            l.show_whole = !l.show_whole;
                        }
                        cx.notify();
                    })),
            )
            .child(
                Button::new("ci-copy-log")
                    .ghost()
                    .xsmall()
                    .icon(IconName::Copy)
                    .label("Copy")
                    .on_click(cx.listener(|this, _, _, cx| this.copy_log(cx))),
            )
            .child(
                Button::new("ci-send-agent")
                    .primary()
                    .xsmall()
                    .icon(IconName::Send)
                    .label("Send to Agent…")
                    .tooltip("Hand the failing part of the log to an agent on this branch")
                    .on_click(
                        cx.listener(|this, _, window, cx| this.open_send_to_agent(window, cx)),
                    ),
            );
        let list = uniform_list(
            "ci-log",
            count,
            cx.processor(|this, range: Range<usize>, _, cx| {
                let Some(log) = this.log.as_ref() else {
                    return Vec::new();
                };
                let lines: &[String] = if log.show_whole {
                    &log.whole
                } else {
                    log.excerpt
                        .as_ref()
                        .map(|e| e.lines.as_slice())
                        .unwrap_or(&[])
                };
                range
                    .filter_map(|i| lines.get(i).map(|l| log_line(i, l, cx)))
                    .collect::<Vec<_>>()
            }),
        )
        .size_full()
        .track_scroll(&self.log_scroll);
        v_flex()
            .flex_1()
            .min_h_0()
            .child(toolbar)
            .child(
                v_flex()
                    .flex_1()
                    .min_h_0()
                    .px(theme::PAD_X)
                    .py_1()
                    .bg(theme::surface_raised(cx).opacity(0.5))
                    .font_family(t.mono_font_family.clone())
                    .child(list),
            )
            .into_any_element()
    }
}

/// Where a new worktree for `branch` goes: next to the repository, named
/// after both.
fn branch_worktree_path(workdir: &std::path::Path, branch: &str) -> PathBuf {
    let folder = workdir
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "repo".into());
    let parent = workdir.parent().unwrap_or(std::path::Path::new("/"));
    let slug = match git_core::board_agent::slug(branch, 40) {
        s if s.is_empty() => "branch".to_string(),
        s => s,
    };
    parent.join(format!("{folder}-{slug}"))
}

fn log_line(i: usize, text: &str, cx: &App) -> AnyElement {
    let muted = cx.theme().muted_foreground;
    let color = if text.starts_with("Error: ") || logic::is_error_line(text) {
        Some(theme::removed(cx))
    } else if text.starts_with("Warning: ") {
        Some(theme::modified(cx))
    } else if text.starts_with('…') || text.starts_with("▸ ") {
        Some(muted)
    } else {
        None
    };
    div()
        .id(("ci-log-line", i))
        .h(px(LOG_LINE_H))
        .text_xs()
        .whitespace_nowrap()
        .overflow_hidden()
        .text_ellipsis()
        .when_some(color, |d, c| d.text_color(c))
        .when(text.starts_with("▸ "), |d| {
            d.font_weight(FontWeight::SEMIBOLD)
        })
        .child(text.to_string())
        .into_any_element()
}

pub fn state_color(state: ChecksState, cx: &App) -> Hsla {
    match state {
        ChecksState::Success => theme::added(cx),
        ChecksState::Failure => theme::removed(cx),
        ChecksState::Pending => theme::modified(cx),
        ChecksState::Neutral => cx.theme().muted_foreground,
    }
}

/// A state's glyph (shape, not only colour, tells them apart).
fn state_mark(state: Option<ChecksState>, cx: &App) -> AnyElement {
    let (glyph, word, color) = match state {
        Some(s) => {
            let (g, w) = crate::pr::logic::checks_badge(s);
            (g, w, state_color(s, cx))
        }
        None => ("·", "no runs", cx.theme().muted_foreground),
    };
    div()
        .id(SharedString::from(format!("ci-mark-{word}-{glyph}")))
        .flex_none()
        .w(px(12.))
        .text_sm()
        .text_color(color)
        .child(glyph)
        .tooltip(move |window, cx| Tooltip::new(word).build(window, cx))
        .into_any_element()
}

fn group_label(s: &str, cx: &App) -> AnyElement {
    div()
        .px(theme::PAD_X)
        .pt_2()
        .pb_1()
        .text_xs()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(cx.theme().muted_foreground)
        .child(s.to_string())
        .into_any_element()
}

fn section_label(s: &str, cx: &App) -> AnyElement {
    div()
        .pt_2()
        .text_xs()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(cx.theme().muted_foreground)
        .child(s.to_string())
        .into_any_element()
}

fn spinner(cx: &App) -> AnyElement {
    Icon::new(IconName::LoaderCircle)
        .size(px(13.))
        .text_color(cx.theme().muted_foreground)
        .into_any_element()
}

impl Focusable for CiPane {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for CiPane {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let content: AnyElement = match &self.link {
            Link::Idle | Link::Connecting => {
                crate::ui::empty_state(IconName::Workflow, "Connecting to GitHub…", None, cx)
                    .into_any_element()
            }
            Link::Off(off) => {
                let off = off.clone();
                self.render_off(&off, cx)
            }
            Link::Ready(_) => h_flex()
                .size_full()
                .child(self.render_branches(cx))
                .child(self.render_runs(cx))
                .child(self.render_run(window, cx))
                .into_any_element(),
        };
        div()
            .id("ci-pane")
            .key_context("CiPane")
            .track_focus(&self.focus_handle)
            .size_full()
            .bg(cx.theme().background)
            .child(content)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn new_worktrees_go_next_to_the_repository() {
        assert_eq!(
            branch_worktree_path(Path::new("/src/fuji"), "feat/Login fix"),
            PathBuf::from("/src/fuji-feat-login-fix")
        );
        assert_eq!(
            branch_worktree_path(Path::new("/src/fuji"), "///"),
            PathBuf::from("/src/fuji-branch")
        );
    }
}
