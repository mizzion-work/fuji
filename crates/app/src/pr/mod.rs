//! CONTRACT: `PullRequestsPane` is created once per repository tab by `RepoView::new`
//! (`PullRequestsPane::new(repo_view, window, cx)`) and rendered by `RepoView`
//! when the centre mode is Pull Requests. Extra key bindings go in
//! [`key_bindings`] and palette entries in [`commands`]; `actions.rs` calls
//! both. `RepoView`'s render calls [`bind_actions`] so the palette commands
//! (dispatched to the repository tab) reach this pane.
//!
//! Flow: the first time the pane is shown it detects the forge from the
//! remotes (`forge::detect::detect_all`, `[forge "host"] type = ...` config
//! overrides; a picker when several remotes qualify), looks up credentials
//! (`forge::auth::find` with the token saved by [`token_store`]) and
//! validates them with `current_user`. Without credentials it shows a
//! sign-in panel. Then: filter chips + search + rows; a detail view with
//! Conversation (description, reviewers, checks, comments, checkout,
//! merge, open in browser) and Files changed (the PR diff in a `DiffView`
//! with review threads marked on their lines, a pending review, replies,
//! resolve/unresolve, submit; picked threads go to a coding agent with
//! Send to Agent, see [`to_agent`]). "Create Pull Request…" opens a form for the
//! current branch. Every forge call runs on the background executor; git
//! work goes through `RepoView::run_git_op*`.
//!
//! Pure logic: [`logic`] (filters, text, review draft, thread placement,
//! prefill), [`git_ops`] (fetch/checkout/worktree/push helpers).

pub mod git_ops;
pub mod logic;
pub mod to_agent;
pub mod token_store;

use std::cell::Cell;
use std::collections::HashSet;
use std::rc::Rc;
use std::sync::Arc;

use chrono::Utc;
use forge::auth::Source;
use forge::{
    ChecksState, Comment, Forge, MergeMethod, PrState, PullRequest, PullRequestDetail, RemoteRepo,
    ReviewEvent, ReviewThread, User,
};
use gpui_kit::component::button::{Button, ButtonGroup, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::text::TextView;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Selectable as _, Sizable as _, WindowExt as _,
    h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, AnyWindowHandle, App, AppContext as _, ClickEvent, Context, Div, Entity,
    FocusHandle, Focusable, FontWeight, Hsla, InteractiveElement as _, IntoElement, KeyBinding,
    KeyDownEvent, ParentElement as _, Render, SharedString, StatefulInteractiveElement as _,
    Styled as _, Subscription, Window, div, px,
};

use crate::actions::CommandEntry;
use crate::diff_view::lines::LineRef;
use crate::diff_view::{DiffSource, DiffView};
use crate::icons::IconName;
use crate::repo_view::{CenterMode, GitOp, RefreshScope, RepoEvent, RepoView};
use crate::theme;
use git_ops::PrRefs;
use logic::{ListFilter, ReviewDraft, ThreadPlacement};

gpui_kit::actions!(
    pull_requests,
    [
        RefreshPullRequests,
        CreatePullRequest,
        SignInToForge,
        SignOutOfForge,
    ]
);

/// Rows asked from the forge per list.
const LIST_LIMIT: usize = 100;
/// Width of the list column.
const LIST_W: f32 = 340.;

/// Key bindings owned by this module.
pub fn key_bindings() -> Vec<KeyBinding> {
    vec![KeyBinding::new(
        crate::ui::sk("secondary-alt-n"),
        CreatePullRequest,
        Some("RepoView"),
    )]
}

/// Palette entries owned by this module.
pub fn commands() -> Vec<CommandEntry> {
    vec![
        CommandEntry {
            category: "Pull Requests",
            name: "Pull Requests: Refresh",
            action: || Box::new(RefreshPullRequests),
        },
        CommandEntry {
            category: "Pull Requests",
            name: "Create Pull Request…",
            action: || Box::new(CreatePullRequest),
        },
        CommandEntry {
            category: "Pull Requests",
            name: "Sign In to Forge…",
            action: || Box::new(SignInToForge),
        },
        CommandEntry {
            category: "Pull Requests",
            name: "Sign Out",
            action: || Box::new(SignOutOfForge),
        },
    ]
}

/// Registers this module's actions on the repository tab's root element
/// (called from `RepoView::render`). Each one shows the Pull Requests mode.
pub fn bind_actions(el: Div, pane: &Entity<PullRequestsPane>) -> Div {
    let (a, b, c, d) = (pane.clone(), pane.clone(), pane.clone(), pane.clone());
    el.on_action(move |_: &RefreshPullRequests, window, cx| {
        a.update(cx, |p, cx| {
            p.show(cx);
            p.refresh(window, cx)
        })
    })
    .on_action(move |_: &CreatePullRequest, window, cx| {
        b.update(cx, |p, cx| {
            p.show(cx);
            p.open_create(window, cx)
        })
    })
    .on_action(move |_: &SignInToForge, window, cx| {
        c.update(cx, |p, cx| {
            p.show(cx);
            p.sign_in_again(window, cx)
        })
    })
    .on_action(move |_: &SignOutOfForge, window, cx| {
        d.update(cx, |p, cx| {
            p.show(cx);
            p.sign_out(window, cx)
        })
    })
}

// ---------------------------------------------------------------- state

/// A validated connection.
struct Session {
    forge: Arc<dyn Forge>,
    user: User,
    source: Source,
}

enum Phase {
    /// Not started (detection runs the first time the pane is shown).
    Idle,
    Detecting,
    /// No remote points at a supported forge.
    NoForge,
    /// Several remotes qualify; the user picks one.
    Choose,
    /// Looking up credentials / validating them.
    Connecting(RemoteRepo),
    SignIn {
        repo: RemoteRepo,
        error: Option<SharedString>,
    },
    Ready(Session),
}

#[derive(Default)]
struct ListData {
    prs: Vec<PullRequest>,
    loading: bool,
    loaded: bool,
    error: Option<SharedString>,
    generation: u64,
    /// After a filter change, drop a selection the new list doesn't hold.
    drop_unlisted: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Tab {
    #[default]
    Conversation,
    Files,
}

struct DetailData {
    number: u64,
    detail: Option<PullRequestDetail>,
    comments: Vec<Comment>,
    threads: Vec<ReviewThread>,
    loading: bool,
    error: Option<SharedString>,
    generation: u64,
}

enum Files {
    Idle,
    Fetching,
    Ready(PrRefs),
    Failed,
}

struct CreateForm {
    head: String,
    branches: Vec<String>,
    default_base: Option<String>,
    base: Entity<InputState>,
    title: Entity<InputState>,
    body: Entity<TextareaState>,
    draft: bool,
    busy: bool,
    _sub: Subscription,
}

/// Text fields of the pane (created once).
struct Inputs {
    search: Entity<InputState>,
    token: Entity<InputState>,
    comment: Entity<TextareaState>,
    line_comment: Entity<TextareaState>,
    reply: Entity<TextareaState>,
    review_body: Entity<TextareaState>,
}

pub struct PullRequestsPane {
    repo_view: Entity<RepoView>,
    window: AnyWindowHandle,
    focus_handle: FocusHandle,
    phase: Phase,
    remotes: Vec<RemoteRepo>,
    /// After "Sign Out", don't fall back to environment / git credentials.
    signed_out: bool,
    filter: ListFilter,
    list: ListData,
    selected: Option<u64>,
    detail: Option<DetailData>,
    tab: Tab,
    files: Files,
    diff: Entity<DiffView>,
    placement: ThreadPlacement,
    draft: ReviewDraft,
    replying_to: Option<String>,
    /// Review threads ticked for Send to Agent (by id).
    picked: HashSet<String>,
    show_outdated: bool,
    create: Option<CreateForm>,
    busy: Option<SharedString>,
    inputs: Inputs,
    was_fetching: bool,
    _subs: Vec<Subscription>,
}

impl PullRequestsPane {
    pub fn new(repo_view: Entity<RepoView>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let textarea = |rows: usize,
                        placeholder: &'static str,
                        window: &mut Window,
                        cx: &mut Context<Self>| {
            cx.new(|cx| {
                TextareaState::new(window, cx)
                    .auto_grow(rows, 12)
                    .placeholder(placeholder)
            })
        };
        let inputs = Inputs {
            search: cx.new(|cx| {
                InputState::new(window, cx).placeholder("Search title, #, author, branch")
            }),
            token: cx.new(|cx| {
                InputState::new(window, cx)
                    .masked(true)
                    .placeholder("Paste a token")
            }),
            comment: textarea(2, "Leave a comment", window, cx),
            line_comment: textarea(2, "Comment on the selected line", window, cx),
            reply: textarea(2, "Reply", window, cx),
            review_body: textarea(
                2,
                "Review summary (required to request changes)",
                window,
                cx,
            ),
        };
        let diff = cx.new(|cx| DiffView::new(repo_view.clone(), window, cx));
        let subs = vec![
            cx.subscribe(&inputs.search, |_, _, ev: &InputEvent, cx| {
                if matches!(ev, InputEvent::Change) {
                    cx.notify();
                }
            }),
            cx.subscribe_in(
                &inputs.token,
                window,
                |this, _, ev: &InputEvent, window, cx| {
                    if matches!(ev, InputEvent::PressEnter { .. }) {
                        this.submit_token(window, cx);
                    }
                },
            ),
            // Diff loaded or selection moved: re-place threads, re-render.
            cx.observe(&diff, |this, _, cx| {
                this.sync_annotations(cx);
                cx.notify();
            }),
            cx.subscribe(&repo_view, |this, rv, ev: &RepoEvent, cx| {
                if *ev == RepoEvent::OperationsChanged {
                    let fetching = rv.read(cx).running_ops().iter().any(|o| {
                        o.label.as_ref() == "Fetch"
                            || o.label.starts_with("Pull ")
                            || o.label.as_ref() == "Pull"
                    });
                    if this.was_fetching && !fetching && matches!(this.phase, Phase::Ready(_)) {
                        this.load_list(cx);
                    }
                    this.was_fetching = fetching;
                }
            }),
        ];
        Self {
            repo_view,
            window: window.window_handle(),
            focus_handle: cx.focus_handle(),
            phase: Phase::Idle,
            remotes: Vec::new(),
            signed_out: false,
            filter: ListFilter::Open,
            list: ListData::default(),
            selected: None,
            detail: None,
            tab: Tab::Conversation,
            files: Files::Idle,
            diff,
            placement: ThreadPlacement::default(),
            draft: ReviewDraft::default(),
            replying_to: None,
            picked: HashSet::new(),
            show_outdated: false,
            create: None,
            busy: None,
            inputs,
            was_fetching: false,
            _subs: subs,
        }
    }

    // ------------------------------------------------------------ helpers

    fn session(&self) -> Option<&Session> {
        match &self.phase {
            Phase::Ready(s) => Some(s),
            _ => None,
        }
    }

    fn forge(&self) -> Option<Arc<dyn Forge>> {
        self.session().map(|s| s.forge.clone())
    }

    /// Switches the repository tab to the Pull Requests mode.
    fn show(&mut self, cx: &mut Context<Self>) {
        self.repo_view.update(cx, |rv, cx| {
            rv.set_center_mode(CenterMode::PullRequests, cx)
        });
        if matches!(self.phase, Phase::Idle) {
            self.start_detect(cx);
        }
    }

    /// Shows a notification. Deferred, because the window can't be
    /// updated from inside its own event handlers.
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

    /// Runs `work` with the forge on the background executor, then `done`
    /// on the UI thread.
    fn with_forge<T: Send + 'static>(
        &mut self,
        cx: &mut Context<Self>,
        work: impl FnOnce(&dyn Forge) -> forge::Result<T> + Send + 'static,
        done: impl FnOnce(&mut Self, forge::Result<T>, &mut Context<Self>) + 'static,
    ) {
        let Some(forge) = self.forge() else { return };
        cx.spawn(async move |this, cx| {
            let result = cx.background_spawn(async move { work(&*forge) }).await;
            this.update(cx, |this, cx| {
                done(this, result, cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn error_text(e: &forge::Error) -> String {
        logic::forge_error_text(e, Utc::now())
    }

    // --------------------------------------------------------- connection

    fn start_detect(&mut self, cx: &mut Context<Self>) {
        self.phase = Phase::Detecting;
        let repo = self.repo_view.read(cx).repo().clone();
        cx.spawn(async move |this, cx| {
            let found = cx
                .background_spawn(async move {
                    let overrides = git_ops::read_overrides(&repo);
                    forge::detect::detect_all(&repo, &overrides)
                })
                .await;
            this.update(cx, |this, cx| {
                this.remotes = found;
                match this.remotes.len() {
                    0 => this.phase = Phase::NoForge,
                    1 => {
                        let r = this.remotes[0].clone();
                        this.connect(r, None, cx);
                    }
                    _ => this.phase = Phase::Choose,
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Finds credentials for `repo` (or uses `typed`, saving it) and
    /// validates them.
    fn connect(&mut self, repo: RemoteRepo, typed: Option<String>, cx: &mut Context<Self>) {
        if typed.is_none() && self.signed_out {
            self.phase = Phase::SignIn { repo, error: None };
            cx.notify();
            return;
        }
        self.phase = Phase::Connecting(repo.clone());
        let workdir = self.repo_view.read(cx).repo().workdir.clone();
        let target = repo.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    let (kind, host) = (target.kind, target.host.clone());
                    let saved = match &typed {
                        Some(t) => Some(t.clone()),
                        None => token_store::load(kind, &host),
                    };
                    let found = forge::auth::find(kind, &host, saved.as_deref(), Some(&workdir))?;
                    let Some((creds, source)) = found else {
                        return Err(forge::Error::NoCredentials { host });
                    };
                    let forge: Arc<dyn Forge> = Arc::from(forge::connect(target, creds));
                    match forge.current_user() {
                        Ok(user) => {
                            if let Some(t) = &typed {
                                // Keep a typed token only once it works.
                                if let Err(e) = token_store::save(kind, &host, t) {
                                    log_store_error(&e);
                                }
                            }
                            Ok((forge, user, source))
                        }
                        Err(e) => {
                            if matches!(e, forge::Error::Unauthorized { .. })
                                && source == Source::Saved
                                && typed.is_none()
                            {
                                token_store::delete(kind, &host);
                            }
                            Err(e)
                        }
                    }
                })
                .await;
            this.update(cx, |this, cx| {
                match result {
                    Ok((forge, user, source)) => {
                        this.signed_out = false;
                        this.phase = Phase::Ready(Session {
                            forge,
                            user,
                            source,
                        });
                        this.load_list(cx);
                    }
                    Err(forge::Error::NoCredentials { .. }) => {
                        this.phase = Phase::SignIn { repo, error: None };
                    }
                    Err(e) => {
                        this.phase = Phase::SignIn {
                            repo,
                            error: Some(Self::error_text(&e).into()),
                        };
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn submit_token(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Phase::SignIn { repo, .. } = &self.phase else {
            return;
        };
        let repo = repo.clone();
        let token = self.inputs.token.read(cx).value().trim().to_string();
        if token.is_empty() {
            return;
        }
        self.inputs
            .token
            .update(cx, |s, cx| s.set_value("", window, cx));
        self.connect(repo, Some(token), cx);
    }

    /// "Sign In to Forge…": show the sign-in panel for the current forge.
    fn sign_in_again(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let repo = match &self.phase {
            Phase::Ready(s) => Some(s.forge.repo().clone()),
            Phase::SignIn { .. } => None,
            Phase::Connecting(r) => Some(r.clone()),
            _ => self.remotes.first().cloned(),
        };
        if let Some(repo) = repo {
            self.phase = Phase::SignIn { repo, error: None };
        }
        self.inputs.token.update(cx, |s, cx| s.focus(window, cx));
        cx.notify();
    }

    fn sign_out(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let Phase::Ready(s) = &self.phase else {
            self.notify_info("Not signed in.".into(), cx);
            return;
        };
        let repo = s.forge.repo().clone();
        let source = s.source;
        let (kind, host) = (repo.kind, repo.host.clone());
        cx.background_spawn(async move { token_store::delete(kind, &host) })
            .detach();
        self.signed_out = true;
        self.phase = Phase::SignIn { repo, error: None };
        self.list = ListData::default();
        self.selected = None;
        self.detail = None;
        self.create = None;
        self.set_files(Files::Idle, cx);
        let note = match source {
            Source::Saved => "Signed out; the saved token was removed.".to_string(),
            Source::Environment => "Signed out. The token from the environment is not used until you sign in again.".to_string(),
            Source::GitCredentialHelper => "Signed out. Git's stored credentials are kept but not used until you sign in again.".to_string(),
        };
        self.notify_info(note, cx);
        cx.notify();
    }

    // --------------------------------------------------------------- list

    fn refresh(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        match &self.phase {
            Phase::Ready(_) => {
                self.load_list(cx);
                if let Some(n) = self.selected {
                    self.load_detail(n, cx);
                }
            }
            Phase::Idle | Phase::NoForge => self.start_detect(cx),
            _ => {}
        }
    }

    fn load_list(&mut self, cx: &mut Context<Self>) {
        self.list.generation += 1;
        let generation = self.list.generation;
        self.list.loading = true;
        let query = self.filter.query();
        self.with_forge(
            cx,
            move |f| f.list_query(query, LIST_LIMIT),
            move |this, result, cx| {
                if this.list.generation != generation {
                    return;
                }
                this.list.loading = false;
                this.list.loaded = true;
                match result {
                    Ok(mut prs) => {
                        logic::sort_rows(&mut prs);
                        this.list.prs = prs;
                        this.list.error = None;
                        if std::mem::take(&mut this.list.drop_unlisted)
                            && this.create.is_none()
                            && logic::keep_selection(&this.list.prs, this.selected).is_none()
                        {
                            this.selected = None;
                            this.detail = None;
                            this.set_files(Files::Idle, cx);
                        }
                    }
                    Err(e) => {
                        let msg = Self::error_text(&e);
                        this.list.error = Some(msg.clone().into());
                        this.notify_error("Couldn't load pull requests", msg, cx);
                    }
                }
            },
        );
        cx.notify();
    }

    fn set_filter(&mut self, filter: ListFilter, cx: &mut Context<Self>) {
        if self.filter != filter {
            self.filter = filter;
            self.list.prs.clear();
            self.list.loaded = false;
            self.list.drop_unlisted = true;
            self.load_list(cx);
        }
    }

    fn visible_rows(&self, cx: &App) -> Vec<usize> {
        let q = self.inputs.search.read(cx).value();
        logic::search_rows(&self.list.prs, &q)
    }

    fn select_pr(&mut self, number: u64, cx: &mut Context<Self>) {
        self.create = None;
        if self.selected == Some(number) && self.detail.is_some() {
            return;
        }
        if self.selected != Some(number) {
            self.draft.clear();
            self.replying_to = None;
            self.picked.clear();
            self.set_files(Files::Idle, cx);
            self.tab = Tab::Conversation;
        }
        self.selected = Some(number);
        self.load_detail(number, cx);
        cx.notify();
    }

    fn load_detail(&mut self, number: u64, cx: &mut Context<Self>) {
        let generation = self.detail.as_ref().map_or(0, |d| d.generation) + 1;
        let same = self.detail.as_ref().is_some_and(|d| d.number == number);
        if same {
            let d = self.detail.as_mut().expect("detail");
            d.loading = true;
            d.generation = generation;
        } else {
            self.detail = Some(DetailData {
                number,
                detail: None,
                comments: Vec::new(),
                threads: Vec::new(),
                loading: true,
                error: None,
                generation,
            });
        }
        self.with_forge(
            cx,
            move |f| {
                let detail = f.detail(number)?;
                let comments = f.comments(number)?;
                let threads = match f.review_threads(number) {
                    Ok(t) => t,
                    Err(forge::Error::Unsupported(_)) => Vec::new(),
                    Err(e) => return Err(e),
                };
                Ok((detail, comments, threads))
            },
            move |this, result, cx| {
                let Some(d) = this.detail.as_mut().filter(|d| d.generation == generation) else {
                    return;
                };
                d.loading = false;
                match result {
                    Ok((detail, comments, threads)) => {
                        // Keep the list row in step (checks, comments, state).
                        if let Some(row) = this.list.prs.iter_mut().find(|p| p.number == number) {
                            *row = detail.pr.clone();
                        }
                        d.detail = Some(detail);
                        d.comments = comments;
                        d.threads = threads;
                        d.error = None;
                    }
                    Err(e) => {
                        let msg = Self::error_text(&e);
                        d.error = Some(msg.clone().into());
                        this.notify_error(&format!("Couldn't load #{number}"), msg, cx);
                    }
                }
                this.sync_annotations(cx);
            },
        );
    }

    fn on_list_key(&mut self, ev: &KeyDownEvent, cx: &mut Context<Self>) {
        let k = &ev.keystroke;
        if k.modifiers.platform || k.modifiers.control || k.modifiers.alt {
            return;
        }
        let down = match k.key.as_str() {
            "down" => true,
            "up" => false,
            _ => return,
        };
        let visible = self.visible_rows(cx);
        if let Some(n) = logic::step_selection(&self.list.prs, &visible, self.selected, down) {
            self.select_pr(n, cx);
        }
        cx.stop_propagation();
    }

    // -------------------------------------------------------------- files

    fn set_files(&mut self, files: Files, cx: &mut Context<Self>) {
        let source = match &files {
            Files::Ready(refs) => Some(DiffSource::Range {
                from: Some(refs.merge_base.clone().unwrap_or_else(|| refs.base.clone())),
                to: refs.head.clone(),
                path: None,
            }),
            _ => None,
        };
        self.files = files;
        self.diff.update(cx, |d, cx| d.set_source(source, cx));
        self.sync_annotations(cx);
    }

    fn open_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.tab = Tab::Files;
        if matches!(self.files, Files::Idle | Files::Failed) {
            self.fetch_files(window, cx);
        }
        cx.notify();
    }

    fn fetch_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(forge), Some(d)) = (self.forge(), self.detail.as_ref()) else {
            return;
        };
        let Some(pr) = d.detail.as_ref().map(|d| d.pr.clone()) else {
            return;
        };
        let spec = forge.fetch_spec(&pr);
        let base_remote = forge.repo().remote.clone();
        let number = pr.number;
        let base_ref = pr.base_ref.clone();
        self.files = Files::Fetching;
        let task = self.repo_view.update(cx, |rv, cx| {
            rv.run_git_op(
                GitOp::new(format!("Fetch PR #{number}")).refresh(RefreshScope::REFS),
                move |ctx| {
                    git_ops::fetch_pr(&ctx.repo, &ctx.net, &spec, &base_remote, &base_ref, number)
                },
                window,
                cx,
            )
        });
        cx.spawn(async move |this, cx| {
            let refs = task.await;
            this.update(cx, |this, cx| {
                if this.selected != Some(number) {
                    return;
                }
                this.set_files(refs.map_or(Files::Failed, Files::Ready), cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Recomputes thread placement and the diff's line labels.
    fn sync_annotations(&mut self, cx: &mut Context<Self>) {
        let threads: &[ReviewThread] = self.detail.as_ref().map_or(&[], |d| &d.threads);
        let shown: HashSet<LineRef> = if matches!(self.files, Files::Ready(_)) {
            logic::diff_lines(self.diff.read(cx).files())
        } else {
            HashSet::new()
        };
        self.placement = logic::place_threads(threads, &shown);
        let labels: Vec<(LineRef, SharedString)> =
            logic::thread_annotations(threads, &self.placement, &self.draft)
                .into_iter()
                .map(|(r, s)| (r, s.into()))
                .collect();
        self.diff
            .update(cx, |d, cx| d.set_line_annotations(labels, cx));
    }

    // ------------------------------------------------------------ review

    fn add_line_comment(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(target) = self.diff.read(cx).selected_line() else {
            return;
        };
        let body = self.inputs.line_comment.read(cx).value().to_string();
        if self.draft.add(&target, &body).is_some() {
            self.inputs
                .line_comment
                .update(cx, |s, cx| s.set_value("", window, cx));
            self.sync_annotations(cx);
            cx.notify();
        }
    }

    fn submit_review(&mut self, event: ReviewEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(number) = self.selected else { return };
        let body = self.inputs.review_body.read(cx).value().to_string();
        if let Err(why) = self.draft.validate(event, &body) {
            self.notify_info(why.to_string(), cx);
            return;
        }
        let comments = self.draft.line_comments();
        self.busy = Some("Submitting review…".into());
        let input = self.inputs.review_body.clone();
        let handle = window.window_handle();
        self.with_forge(
            cx,
            move |f| f.submit_review(number, event, &body, &comments),
            move |this, result, cx| {
                this.busy = None;
                match result {
                    Ok(()) => {
                        this.draft.clear();
                        handle
                            .update(cx, |_, window, cx| {
                                input.update(cx, |s, cx| s.set_value("", window, cx))
                            })
                            .ok();
                        this.notify_info(format!("Review submitted on #{number}."), cx);
                        this.load_detail(number, cx);
                    }
                    Err(e) => {
                        this.notify_error("Couldn't submit the review", Self::error_text(&e), cx)
                    }
                }
            },
        );
        cx.notify();
    }

    fn reply(&mut self, thread_id: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(number) = self.selected else { return };
        let body = self.inputs.reply.read(cx).value().trim().to_string();
        if body.is_empty() {
            return;
        }
        self.inputs
            .reply
            .update(cx, |s, cx| s.set_value("", window, cx));
        self.replying_to = None;
        let id = thread_id.clone();
        self.with_forge(
            cx,
            move |f| f.reply_to_thread(number, &thread_id, &body),
            move |this, result, cx| match result {
                Ok(c) => {
                    if let Some(t) = this
                        .detail
                        .as_mut()
                        .and_then(|d| d.threads.iter_mut().find(|t| t.id == id))
                    {
                        t.comments.push(c);
                    }
                    this.sync_annotations(cx);
                }
                Err(e) => this.notify_error("Couldn't reply", Self::error_text(&e), cx),
            },
        );
    }

    fn set_resolved(&mut self, thread_id: String, resolved: bool, cx: &mut Context<Self>) {
        let Some(number) = self.selected else { return };
        let id = thread_id.clone();
        self.with_forge(
            cx,
            move |f| f.set_thread_resolved(number, &thread_id, resolved),
            move |this, result, cx| match result {
                Ok(()) => {
                    if let Some(t) = this
                        .detail
                        .as_mut()
                        .and_then(|d| d.threads.iter_mut().find(|t| t.id == id))
                    {
                        t.resolved = resolved;
                    }
                    this.sync_annotations(cx);
                }
                Err(e) => this.notify_error(
                    if resolved {
                        "Couldn't resolve the thread"
                    } else {
                        "Couldn't unresolve the thread"
                    },
                    Self::error_text(&e),
                    cx,
                ),
            },
        );
    }

    fn add_comment(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(number) = self.selected else { return };
        let body = self.inputs.comment.read(cx).value().trim().to_string();
        if body.is_empty() {
            return;
        }
        self.inputs
            .comment
            .update(cx, |s, cx| s.set_value("", window, cx));
        self.with_forge(
            cx,
            move |f| f.add_comment(number, &body),
            move |this, result, cx| match result {
                Ok(c) => {
                    if let Some(d) = this.detail.as_mut().filter(|d| d.number == number) {
                        d.comments.push(c);
                    }
                }
                Err(e) => this.notify_error("Couldn't comment", Self::error_text(&e), cx),
            },
        );
    }

    // ------------------------------------------------- checkout and merge

    fn checkout(&mut self, worktree: bool, window: &mut Window, cx: &mut Context<Self>) {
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
        let number = pr.number;
        if !worktree {
            self.repo_view.update(cx, |rv, cx| {
                rv.run_git_op(
                    GitOp::undoable(format!("Check out PR #{number}")),
                    move |ctx| {
                        git_ops::fetch_pr(
                            &ctx.repo,
                            &ctx.net,
                            &spec,
                            &base_remote,
                            &pr.base_ref,
                            number,
                        )?;
                        git_ops::checkout_branch(&ctx.repo, &spec.local_ref, number)
                    },
                    window,
                    cx,
                )
                .detach();
            });
            return;
        }
        let repo = self.repo_view.read(cx).repo().clone();
        let default = git_ops::default_worktree_path(&repo, number);
        let rv = self.repo_view.downgrade();
        crate::dialogs::prompt(
            window,
            cx,
            format!("Check out PR #{number} in a new worktree"),
            vec![crate::dialogs::Field::new("Folder").initial(default.display().to_string())],
            "Create Worktree",
            move |values, window, cx| {
                let path = std::path::PathBuf::from(values[0].clone());
                if values[0].is_empty() {
                    return;
                }
                let (spec, base_remote, base_ref) =
                    (spec.clone(), base_remote.clone(), pr.base_ref.clone());
                rv.update(cx, |rv, cx| {
                    rv.run_git_op_then(
                        GitOp::new(format!("Worktree for PR #{number}")),
                        move |ctx| {
                            git_ops::fetch_pr(
                                &ctx.repo,
                                &ctx.net,
                                &spec,
                                &base_remote,
                                &base_ref,
                                number,
                            )?;
                            git_ops::add_worktree(&ctx.repo, &path, &spec.local_ref, number)
                        },
                        |rv, path, _, cx| rv.open_repository(path, cx),
                        window,
                        cx,
                    )
                    .detach();
                })
                .ok();
            },
        );
    }

    fn open_merge_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(detail) = self.detail.as_ref().and_then(|d| d.detail.clone()) else {
            return;
        };
        let number = detail.pr.number;
        let methods = if detail.merge_methods.is_empty() {
            vec![MergeMethod::Merge]
        } else {
            detail.merge_methods.clone()
        };
        let method = Rc::new(Cell::new(methods[0]));
        let delete = Rc::new(Cell::new(false));
        let done = Rc::new(Cell::new(false));
        let pane = cx.entity().downgrade();
        let title: SharedString = format!("Merge #{number}: {}", detail.pr.title).into();
        let mergeable = detail.mergeable;
        let head = detail.pr.head_ref.clone();
        window.open_dialog(cx, move |dialog, _window, cx| {
            let muted = cx.theme().muted_foreground;
            let current = method.get();
            let accept = {
                let (method, delete, done, pane) =
                    (method.clone(), delete.clone(), done.clone(), pane.clone());
                Rc::new(move |window: &mut Window, cx: &mut App| {
                    if done.replace(true) {
                        return;
                    }
                    window.close_dialog(cx);
                    let (m, d) = (method.get(), delete.get());
                    pane.update(cx, |this, cx| this.merge(number, m, d, cx)).ok();
                })
            };
            let accept_key = accept.clone();
            let method_buttons = h_flex().gap_1().children(methods.iter().map(|&m| {
                let cell = method.clone();
                Button::new(SharedString::from(format!("merge-method-{m:?}")))
                    .small()
                    .label(merge_method_label(m))
                    .selected(m == current)
                    .on_click(move |_, window, _| {
                        cell.set(m);
                        window.refresh();
                    })
            }));
            let delete_cell = delete.clone();
            dialog
                .title(title.clone())
                .w(px(480.))
                .child(
                    v_flex()
                        .gap_3()
                        .text_sm()
                        .when(mergeable == Some(false), |d| {
                            d.child(
                                div()
                                    .text_color(muted)
                                    .child("⚠ The forge reports this pull request can't be merged as it is (conflicts or blocked by rules)."),
                            )
                        })
                        .child(div().text_color(muted).child("Merge method"))
                        .child(method_buttons)
                        .child(
                            Checkbox::new("merge-delete-branch")
                                .label(format!("Delete branch {head} afterwards"))
                                .checked(delete.get())
                                .on_click(move |v: &bool, window, _| {
                                    delete_cell.set(*v);
                                    window.refresh();
                                }),
                        ),
                )
                .on_ok(move |_, window, cx| {
                    accept_key(window, cx);
                    false
                })
                .footer({
                    let accept = accept.clone();
                    h_flex()
                        .justify_end()
                        .gap_2()
                        .child(
                            Button::new("merge-cancel")
                                .label("Cancel")
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        )
                        .child(
                            Button::new("merge-ok")
                                .primary()
                                .label(merge_method_label(current))
                                .on_click(move |_, window, cx| accept(window, cx)),
                        )
                })
        });
    }

    fn merge(&mut self, number: u64, method: MergeMethod, delete: bool, cx: &mut Context<Self>) {
        self.busy = Some(format!("Merging #{number}…").into());
        self.with_forge(
            cx,
            move |f| f.merge(number, method, delete),
            move |this, result, cx| {
                this.busy = None;
                match result {
                    Ok(()) => {
                        this.notify_info(format!("Merged #{number}."), cx);
                        this.load_list(cx);
                        this.load_detail(number, cx);
                    }
                    Err(e) => this.notify_error(
                        &format!("Couldn't merge #{number}"),
                        Self::error_text(&e),
                        cx,
                    ),
                }
            },
        );
        cx.notify();
    }

    // ------------------------------------------------------------- create

    fn open_create(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.session().is_none() {
            self.notify_info("Sign in to the forge first.".into(), cx);
            return;
        }
        let remote = self
            .forge()
            .map(|f| f.repo().remote.clone())
            .unwrap_or_else(|| "origin".into());
        let rv = self.repo_view.read(cx);
        let head = rv.model().current_branch().map(str::to_string);
        let refs = rv.model().refs.as_ref();
        let remote_refs = refs.and_then(|r| r.remotes.iter().find(|x| x.name == remote));
        let branches: Vec<String> = remote_refs
            .map(|r| r.branches.iter().map(|b| b.name.clone()).collect())
            .unwrap_or_default();
        let default_base = remote_refs
            .and_then(|r| r.default_branch.clone())
            .or_else(|| {
                ["main", "master"]
                    .into_iter()
                    .find(|b| branches.iter().any(|x| x == b))
                    .map(str::to_string)
            });
        let base_name = default_base.clone().unwrap_or_else(|| "main".into());
        let repo = rv.repo().clone();
        let Some(head) = head else {
            self.notify_info(
                "HEAD is detached: check out a branch to open a pull request.".into(),
                cx,
            );
            return;
        };
        let base_rev = format!("refs/remotes/{remote}/{base_name}");
        // Placeholder text until the commits are read (in the background).
        let (title, body) = logic::prefill(&head, &[]);
        let base = cx.new(|cx| InputState::new(window, cx).default_value(base_name));
        let title_state = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(title.clone())
                .placeholder("Title")
        });
        let body_state = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(6, 20)
                .placeholder("Description (Markdown)")
                .default_value(body.clone())
        });
        let sub = cx.subscribe(&base, |_, _, ev: &InputEvent, cx| {
            if matches!(ev, InputEvent::Change) {
                cx.notify();
            }
        });
        self.create = Some(CreateForm {
            head: head.clone(),
            branches,
            default_base,
            base,
            title: title_state.clone(),
            body: body_state.clone(),
            draft: false,
            busy: false,
            _sub: sub,
        });
        title_state.update(cx, |s, cx| s.focus(window, cx));
        cx.notify();

        let handle = window.window_handle();
        cx.spawn(async move |_, cx| {
            let branch = head.clone();
            let commits = cx
                .background_spawn(async move { git_ops::branch_commits(&repo, &base_rev, &branch) })
                .await;
            if commits.is_empty() {
                return;
            }
            let (new_title, new_body) = logic::prefill(&head, &commits);
            handle
                .update(cx, |_, window, cx| {
                    // Only fill fields the user hasn't edited yet.
                    if title_state.read(cx).value() == title {
                        title_state.update(cx, |s, cx| s.set_value(new_title, window, cx));
                    }
                    if body_state.read(cx).value() == body {
                        body_state.update(cx, |s, cx| s.set_value(new_body, window, cx));
                    }
                })
                .ok();
        })
        .detach();
    }

    fn submit_create(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(forge), Some(form)) = (self.forge(), self.create.as_ref()) else {
            return;
        };
        let title = form.title.read(cx).value().trim().to_string();
        let base = form.base.read(cx).value().trim().to_string();
        let body = form.body.read(cx).value().to_string();
        let (head, draft) = (form.head.clone(), form.draft);
        if title.is_empty() || base.is_empty() {
            self.notify_info("A pull request needs a title and a base branch.".into(), cx);
            return;
        }
        if base == head {
            self.notify_info(
                "The base branch must differ from the head branch.".into(),
                cx,
            );
            return;
        }
        if let Some(form) = self.create.as_mut() {
            form.busy = true;
        }
        let pane = cx.entity().downgrade();
        let task = self.repo_view.update(cx, |rv, cx| {
            rv.run_git_op(
                GitOp::new(format!("Create pull request from {head}")).refresh(RefreshScope::REFS),
                move |ctx| {
                    if !git_ops::has_upstream(&ctx.repo, &head) {
                        ctx.report(format!("Push {head}"));
                        git_ops::push_branch(&ctx.repo, &ctx.net, &head, &mut ctx.progress_sink())?;
                    }
                    let head_spec = cross_repo_head(&ctx.repo, &*forge, &head);
                    ctx.report("Creating pull request");
                    Ok(forge.create(&title, &body, &head_spec, &base, draft)?)
                },
                window,
                cx,
            )
        });
        cx.spawn(async move |_, cx| {
            let pr = task.await;
            pane.update(cx, |this, cx| {
                if let Some(f) = this.create.as_mut() {
                    f.busy = false;
                }
                if let Some(pr) = pr {
                    this.create = None;
                    let n = pr.number;
                    if this.filter != ListFilter::Open && this.filter != ListFilter::Mine {
                        this.filter = ListFilter::Open;
                    }
                    this.list.prs.insert(0, pr);
                    this.select_pr(n, cx);
                    this.load_list(cx);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }
}

/// `owner:branch` when the branch was pushed to another repository of the
/// same forge (a fork), else the branch name.
fn cross_repo_head(repo: &git_core::Repo, forge: &dyn Forge, branch: &str) -> String {
    let Some(remote) = git_ops::upstream_remote(repo, branch) else {
        return branch.to_string();
    };
    let target = forge.repo();
    if remote == target.remote || forge.kind() != forge::ProviderKind::GitHub {
        return branch.to_string();
    }
    let url = repo
        .config_get(&format!("remote.{remote}.url"))
        .ok()
        .flatten()
        .unwrap_or_default();
    match forge::detect::parse_remote(&remote, &url, &[]) {
        Some(r) if r.host == target.host && (r.owner != target.owner || r.name != target.name) => {
            format!("{}:{branch}", r.owner)
        }
        _ => branch.to_string(),
    }
}

fn log_store_error(e: &str) {
    eprintln!("fuji: couldn't save the forge token: {e}");
}

fn merge_method_label(m: MergeMethod) -> &'static str {
    match m {
        MergeMethod::Merge => "Create merge commit",
        MergeMethod::Squash => "Squash and merge",
        MergeMethod::Rebase => "Rebase and merge",
    }
}

fn checks_color(state: ChecksState, cx: &App) -> Hsla {
    // Shapes and words carry the meaning; colour only reinforces it
    // (blue / orange / gold: safe for red-green colour blindness).
    match state {
        ChecksState::Success => theme::added(cx),
        ChecksState::Failure => theme::removed(cx),
        ChecksState::Pending => theme::modified(cx),
        ChecksState::Neutral => cx.theme().muted_foreground,
    }
}

fn verdict_color(v: forge::ReviewVerdict, cx: &App) -> Hsla {
    match v {
        forge::ReviewVerdict::Approved => theme::added(cx),
        forge::ReviewVerdict::ChangesRequested => theme::removed(cx),
        forge::ReviewVerdict::Pending => theme::modified(cx),
        _ => cx.theme().muted_foreground,
    }
}

fn state_icon(pr: &PullRequest) -> IconName {
    match pr.state {
        PrState::Open if pr.draft => IconName::GitPullRequestDraft,
        PrState::Open => IconName::GitPullRequest,
        PrState::Merged => IconName::GitMerge,
        PrState::Closed => IconName::GitPullRequestClosed,
    }
}

/// Short label for the segmented filter control (full label in the tooltip).
fn filter_short_label(f: ListFilter) -> &'static str {
    match f {
        ListFilter::ReviewRequested => "Review",
        other => other.label(),
    }
}

/// A branch name chip: branch icon + name, muted, truncated.
fn branch_chip(name: &str, cx: &App) -> Div {
    h_flex()
        .min_w_0()
        .max_w(px(130.))
        .h(px(18.))
        .px_1p5()
        .gap_1()
        .items_center()
        .rounded(theme::CHIP_RADIUS)
        .bg(theme::surface_raised(cx))
        .text_xs()
        .text_color(cx.theme().foreground.opacity(0.85))
        .child(
            Icon::new(IconName::GitBranch)
                .size(px(11.))
                .flex_none()
                .text_color(cx.theme().muted_foreground),
        )
        .child(div().min_w_0().truncate().child(name.to_string()))
}

fn state_color(pr: &PullRequest, cx: &App) -> Hsla {
    match pr.state {
        PrState::Open if pr.draft => cx.theme().muted_foreground,
        PrState::Open => theme::added(cx),
        PrState::Merged => theme::conflict(cx),
        PrState::Closed => theme::removed(cx),
    }
}

// ---------------------------------------------------------------- render

impl Focusable for PullRequestsPane {
    fn focus_handle(&self, _: &App) -> gpui_kit::FocusHandle {
        self.focus_handle.clone()
    }
}

impl PullRequestsPane {
    fn render_phase(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        match &self.phase {
            Phase::Idle | Phase::Detecting => crate::ui::empty_state(
                IconName::GitPullRequest,
                "Looking for a pull request host…",
                Some("Checking this repository's remotes.".into()),
                cx,
            )
            .into_any_element(),
            Phase::NoForge => crate::ui::empty_state(
                IconName::GitPullRequest,
                "No pull request host found",
                Some(
                    "No remote points at GitHub, GitLab, Bitbucket or Azure DevOps. \
                     For a self-hosted server, add a git config section like \
                     [forge \"git.example.com\"] type = gitlab, then look again."
                        .into(),
                ),
                cx,
            )
            .child(
                div().pt_2().child(
                    Button::new("pr-detect-again")
                        .small()
                        .outline()
                        .icon(IconName::RefreshCw)
                        .label("Look Again")
                        .on_click(cx.listener(|this, _, _, cx| this.start_detect(cx))),
                ),
            )
            .into_any_element(),
            Phase::Choose => {
                let rows = self.remotes.iter().enumerate().map(|(i, r)| {
                    let r2 = r.clone();
                    Button::new(("pr-remote", i))
                        .outline()
                        .small()
                        .w_full()
                        .icon(IconName::Cloud)
                        .label(logic::remote_label(r))
                        .on_click(
                            cx.listener(move |this, _, _, cx| this.connect(r2.clone(), None, cx)),
                        )
                });
                crate::ui::empty_state(
                    IconName::Cloud,
                    "Choose a remote",
                    Some(
                        "Several remotes host this repository. Which one has the pull requests?"
                            .into(),
                    ),
                    cx,
                )
                .child(v_flex().pt_2().w(px(380.)).gap_1().children(rows))
                .into_any_element()
            }
            Phase::Connecting(r) => crate::ui::empty_state(
                IconName::GitPullRequest,
                format!("Connecting to {}…", logic::provider_name(r.kind)),
                Some(format!("{}/{}", r.owner, r.name).into()),
                cx,
            )
            .into_any_element(),
            Phase::SignIn { repo, error } => {
                let (repo, error) = (repo.clone(), error.clone());
                self.render_sign_in(&repo, error, window, cx)
            }
            Phase::Ready(_) => self.render_ready(window, cx),
        }
    }

    fn render_sign_in(
        &self,
        repo: &RemoteRepo,
        error: Option<SharedString>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = cx.theme();
        let muted = t.muted_foreground;
        let env = forge::auth::env_vars(repo.kind).join(" or ");
        v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .p_4()
            .child(
                v_flex()
                    .w(px(480.))
                    .gap_3()
                    .p_5()
                    .rounded_lg()
                    .border_1()
                    .border_color(theme::hairline(cx))
                    .bg(theme::surface_side(cx))
                    .text_sm()
                    .child(
                        h_flex()
                            .gap_3()
                            .items_center()
                            .child(
                                div()
                                    .size(px(36.))
                                    .flex_none()
                                    .rounded_full()
                                    .bg(t.muted)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(
                                        Icon::new(IconName::KeyRound)
                                            .size(px(18.))
                                            .text_color(muted),
                                    ),
                            )
                            .child(
                                v_flex()
                                    .min_w_0()
                                    .child(
                                        div()
                                            .text_base()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .child(format!(
                                                "Sign in to {}",
                                                logic::provider_name(repo.kind)
                                            )),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(muted)
                                            .truncate()
                                            .child(format!(
                                                "{} · {}/{} · remote {}",
                                                repo.host, repo.owner, repo.name, repo.remote
                                            )),
                                    ),
                            ),
                    )
                    .child(div().child(logic::token_help(repo)))
                    .when_some(error, |d, e| {
                        let warn = theme::removed(cx);
                        d.child(
                            h_flex()
                                .gap_2()
                                .px_2()
                                .py_1p5()
                                .rounded(theme::CHIP_RADIUS)
                                .border_1()
                                .border_color(warn.opacity(0.6))
                                .bg(warn.opacity(0.08))
                                .text_xs()
                                .child(
                                    Icon::new(IconName::TriangleAlert)
                                        .size(px(14.))
                                        .flex_none()
                                        .text_color(warn),
                                )
                                .child(div().min_w_0().child(e)),
                        )
                    })
                    .child(Input::new(&self.inputs.token).aria_label("GitHub token").mask_toggle())
                    .child(div().text_xs().text_color(muted).child(format!(
                        "The token is kept in {}. Fuji also uses {env} or git's credential helper when they hold a token.",
                        token_store::storage_name()
                    )))
                    .child(
                        h_flex()
                            .gap_2()
                            .justify_end()
                            .when(self.remotes.len() > 1, |d| {
                                d.child(
                                    Button::new("pr-choose-remote")
                                        .ghost()
                                        .label("Other Remote…")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.phase = Phase::Choose;
                                            cx.notify();
                                        })),
                                )
                            })
                            .child(
                                Button::new("pr-sign-in")
                                    .primary()
                                    .label("Sign In")
                                    .on_click(cx.listener(|this, _, window, cx| this.submit_token(window, cx))),
                            ),
                    ),
            )
            .into_any_element()
    }

    fn render_ready(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let list = self.render_list(cx);
        let detail = if self.create.is_some() {
            self.render_create(window, cx)
        } else {
            self.render_detail(window, cx)
        };
        h_flex()
            .size_full()
            .child(
                div()
                    .flex_none()
                    .w(px(LIST_W))
                    .h_full()
                    .bg(theme::surface_side(cx))
                    .border_r_1()
                    .border_color(theme::hairline(cx))
                    .child(list),
            )
            .child(div().flex_1().min_w_0().h_full().child(detail))
            .into_any_element()
    }

    fn render_list(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.theme().clone();
        let session = self.session().expect("ready");
        let repo_name = format!(
            "{}/{}",
            session.forge.repo().owner,
            session.forge.repo().name
        );
        let who = format!(
            "{} · @{}",
            logic::provider_name(session.forge.kind()),
            session.user.login
        );
        let current = ListFilter::ALL
            .iter()
            .position(|f| *f == self.filter)
            .unwrap_or(0);
        let filters = ButtonGroup::new("pr-filters")
            .outline()
            .xsmall()
            .w_full()
            .children(ListFilter::ALL.into_iter().enumerate().map(|(i, f)| {
                Button::new(SharedString::from(format!("pr-filter-{}", f.label())))
                    .flex_1()
                    .label(filter_short_label(f))
                    .tooltip(f.label())
                    // The check marks the chosen segment, not colour alone.
                    .when(i == current, |b| {
                        b.icon(Icon::new(IconName::Check).size(px(12.)))
                    })
                    .selected(i == current)
            }))
            .on_click(cx.listener(|this, on: &Vec<usize>, _, cx| {
                if let Some(f) = on.first().and_then(|&i| ListFilter::ALL.get(i)) {
                    this.set_filter(*f, cx);
                }
            }));
        // Room above the two-line repo name, so it doesn't sit on the
        // pane's top edge (the Islands card border).
        let header = v_flex()
            .flex_none()
            .gap_2()
            .px(theme::PAD_X)
            .pt_1p5()
            .pb_2()
            .border_b_1()
            .border_color(theme::hairline(cx))
            .child(
                h_flex()
                    .h(theme::HEADER_H)
                    .gap_1()
                    .items_center()
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .truncate()
                                    .child(repo_name),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(t.muted_foreground)
                                    .truncate()
                                    .child(who),
                            ),
                    )
                    .child(
                        Button::new("pr-refresh")
                            .xsmall()
                            .ghost()
                            .icon(IconName::RefreshCw)
                            .loading(self.list.loading)
                            .tooltip("Refresh")
                            .disabled(self.list.loading)
                            .on_click(cx.listener(|this, _, window, cx| this.refresh(window, cx))),
                    )
                    .child(
                        Button::new("pr-new")
                            .xsmall()
                            .outline()
                            .icon(IconName::Plus)
                            .label("New")
                            .tooltip(crate::ui::keys("Create Pull Request… (⌘⌥N)"))
                            .on_click(
                                cx.listener(|this, _, window, cx| this.open_create(window, cx)),
                            ),
                    ),
            )
            .child(filters)
            .child(
                Input::new(&self.inputs.search).aria_label("Search pull requests")
                    .small()
                    .cleanable(true)
                    .prefix(
                        Icon::new(IconName::Search)
                            .size(px(14.))
                            .text_color(t.muted_foreground),
                    ),
            );

        let visible = self.visible_rows(cx);
        let now = Utc::now();
        let body: AnyElement = if let Some(e) = &self.list.error
            && self.list.prs.is_empty()
        {
            crate::ui::empty_state(
                IconName::TriangleAlert,
                "Couldn't load pull requests",
                Some(e.clone()),
                cx,
            )
            .into_any_element()
        } else if !self.list.loaded {
            crate::ui::empty_state(IconName::GitPullRequest, "Loading…", None, cx)
                .into_any_element()
        } else if visible.is_empty() {
            let (title, hint) = if self.list.prs.is_empty() {
                (
                    format!(
                        "No {} pull requests",
                        filter_short_label(self.filter).to_lowercase()
                    ),
                    "Create one from the current branch with New.",
                )
            } else {
                (
                    "Nothing matches".to_string(),
                    "Try other words in the search.",
                )
            };
            crate::ui::empty_state(IconName::GitPullRequest, title, Some(hint.into()), cx)
                .into_any_element()
        } else {
            let rows: Vec<AnyElement> = visible
                .iter()
                .map(|&i| self.render_row(&self.list.prs[i], now, cx))
                .collect();
            div()
                .id("pr-rows")
                .flex_1()
                .min_h_0()
                .overflow_y_scrollbar()
                .child(v_flex().children(rows))
                .into_any_element()
        };
        v_flex()
            .id("pr-list")
            .key_context("PullRequestsList")
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, _, cx| this.on_list_key(ev, cx)))
            .size_full()
            .child(header)
            .child(body)
            .into_any_element()
    }

    fn render_row(
        &self,
        pr: &PullRequest,
        now: chrono::DateTime<Utc>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = cx.theme();
        let muted = t.muted_foreground;
        let selected = self.selected == Some(pr.number);
        let n = pr.number;
        let state = state_color(pr, cx);
        let login = pr.author.login.clone();
        let initials = crate::commit_details::initials(
            pr.author.display_name.as_deref().unwrap_or(&login),
            "",
        );
        let slot = crate::commit_details::avatar_slot("", &login);
        let checks = pr.checks.map(|s| {
            let (glyph, word) = logic::checks_badge(s);
            h_flex()
                .flex_none()
                .gap_1()
                .text_color(checks_color(s, cx))
                .child(glyph)
                .child(word)
        });
        let comments = pr.comments_count.filter(|c| *c > 0);
        let hover = t.list_hover;
        v_flex()
            .id(("pr-row", n as usize))
            .relative()
            .px(theme::PAD_X)
            .py_2()
            .gap_1()
            .border_b_1()
            .border_color(theme::hairline(cx).opacity(0.6))
            .cursor_pointer()
            .when(selected, |d| {
                d.bg(t.list_active)
                    .child(crate::ui::graph_selection_bar(cx))
            })
            .when(!selected, |d| d.hover(move |d| d.bg(hover)))
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                window.focus(&this.focus_handle, cx);
                this.select_pr(n, cx)
            }))
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .text_sm()
                    .child(
                        Icon::new(state_icon(pr))
                            .size(px(15.))
                            .flex_none()
                            .text_color(state),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_weight(FontWeight::MEDIUM)
                            .child(pr.title.clone()),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_xs()
                            .text_color(muted)
                            .child(format!("#{n}")),
                    ),
            )
            .child(
                h_flex()
                    .pl(px(23.))
                    .gap_1p5()
                    .items_center()
                    .text_xs()
                    .text_color(muted)
                    .child(
                        div()
                            .flex_none()
                            .text_color(state)
                            .child(logic::state_label(pr)),
                    )
                    .child(branch_chip(&pr.head_ref, cx))
                    .child(Icon::new(IconName::ArrowRight).size(px(11.)).flex_none())
                    .child(branch_chip(&pr.base_ref, cx)),
            )
            .child(
                h_flex()
                    .pl(px(23.))
                    .gap_2()
                    .items_center()
                    .text_xs()
                    .text_color(muted)
                    .child(crate::ui::graph_avatar(initials, slot, px(16.), cx))
                    .child(div().min_w_0().truncate().child(login))
                    .child(div().flex_none().child(logic::age_text(pr.updated_at, now)))
                    .child(div().flex_1())
                    .when_some(comments, |d, c| {
                        d.child(
                            h_flex()
                                .flex_none()
                                .gap_0p5()
                                .items_center()
                                .child(Icon::new(IconName::MessageSquare).size(px(12.)))
                                .child(c.to_string()),
                        )
                    })
                    .children(checks),
            )
            .into_any_element()
    }

    fn render_detail(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let Some(d) = &self.detail else {
            return crate::ui::empty_state(
                IconName::GitPullRequest,
                "No pull request selected",
                Some("Select one in the list, or create one from the current branch.".into()),
                cx,
            )
            .into_any_element();
        };
        let Some(detail) = d.detail.clone() else {
            return match &d.error {
                Some(e) => crate::ui::empty_state(
                    IconName::TriangleAlert,
                    "Couldn't load the pull request",
                    Some(e.clone().into()),
                    cx,
                ),
                None => crate::ui::empty_state(IconName::GitPullRequest, "Loading…", None, cx),
            }
            .into_any_element();
        };
        let header = self.render_detail_header(&detail, cx);
        let checks = forge::summarize_checks(detail.checks.iter().map(|c| &c.state));
        let tab = self.tab;
        let muted = cx.theme().muted_foreground;
        let tabs = h_flex()
            .h(theme::HEADER_H)
            .flex_none()
            .gap_2()
            .px(theme::PAD_X)
            .items_center()
            .border_b_1()
            .border_color(theme::hairline(cx))
            .child(
                ButtonGroup::new("pr-tabs")
                    .outline()
                    .xsmall()
                    .child(
                        Button::new("pr-tab-conversation")
                            .icon(IconName::MessageSquare)
                            .label("Conversation")
                            .selected(tab == Tab::Conversation),
                    )
                    .child(
                        Button::new("pr-tab-files")
                            .icon(IconName::FileDiff)
                            .label(match detail.changed_files {
                                Some(n) => format!("Files changed ({n})"),
                                None => "Files changed".into(),
                            })
                            .selected(tab == Tab::Files),
                    )
                    .on_click(cx.listener(|this, on: &Vec<usize>, window, cx| {
                        if on.contains(&1) {
                            this.open_files(window, cx);
                        } else {
                            this.tab = Tab::Conversation;
                            cx.notify();
                        }
                    })),
            )
            .when_some(checks, |el, state| {
                let (glyph, _) = logic::checks_badge(state);
                let color = checks_color(state, cx);
                // A failure opens the branch's runs in the CI view.
                let failing = state == ChecksState::Failure && !detail.pr.head_ref.is_empty();
                let head_ref = detail.pr.head_ref.clone();
                el.child(
                    h_flex()
                        .id("pr-checks-chip")
                        .flex_none()
                        .h(px(22.))
                        .px_2()
                        .gap_1()
                        .items_center()
                        .rounded(px(11.))
                        .border_1()
                        .border_color(color.opacity(0.6))
                        .text_xs()
                        .cursor_pointer()
                        .child(div().text_color(color).child(glyph))
                        .child(format!("Checks: {}", logic::checks_summary(&detail.checks)))
                        .tooltip(move |window, cx| {
                            Tooltip::new(if failing {
                                "Show the failed runs in CI"
                            } else {
                                "Show the checks in Conversation"
                            })
                            .build(window, cx)
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if failing {
                                let branch = head_ref.clone();
                                this.repo_view
                                    .update(cx, |rv, cx| rv.show_ci(Some(branch), cx));
                            } else {
                                this.tab = Tab::Conversation;
                                cx.notify();
                            }
                        })),
                )
            })
            .when(d.loading, |el| {
                el.child(div().text_xs().text_color(muted).child("Updating…"))
            })
            .when_some(self.busy.clone(), |el, b| {
                el.child(div().text_xs().text_color(muted).child(b))
            });
        let body = match tab {
            Tab::Conversation => self.render_conversation(&detail, cx),
            Tab::Files => self.render_files(window, cx),
        };
        v_flex()
            .size_full()
            .child(header)
            .child(tabs)
            .child(div().flex_1().min_h_0().child(body))
            .into_any_element()
    }

    fn render_detail_header(
        &self,
        detail: &PullRequestDetail,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = cx.theme().clone();
        let pr = &detail.pr;
        let url = pr.web_url.clone();
        let open = pr.state == PrState::Open;
        let stats = match (detail.additions, detail.deletions) {
            (Some(a), Some(r)) => Some((a, r)),
            _ => None,
        };
        let state = state_color(pr, cx);
        let name = pr
            .author
            .display_name
            .clone()
            .unwrap_or_else(|| pr.author.login.clone());
        let initials = crate::commit_details::initials(&name, "");
        let slot = crate::commit_details::avatar_slot("", &pr.author.login);
        v_flex()
            .flex_none()
            .gap_2()
            .px(theme::PAD_X)
            .pt_3()
            .pb_3()
            .border_b_1()
            .border_color(theme::hairline(cx))
            .child(
                h_flex()
                    .gap_2()
                    .items_start()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_base()
                            .line_height(px(22.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(pr.title.clone()),
                    )
                    .child(
                        div()
                            .flex_none()
                            .pt(px(2.))
                            .text_sm()
                            .text_color(t.muted_foreground)
                            .child(format!("#{}", pr.number)),
                    ),
            )
            .child(
                h_flex()
                    .gap_2()
                    .flex_wrap()
                    .items_center()
                    .text_sm()
                    .child(
                        h_flex()
                            .flex_none()
                            .h(px(22.))
                            .px_2()
                            .gap_1()
                            .items_center()
                            .rounded(px(11.))
                            .border_1()
                            .border_color(state.opacity(0.7))
                            .bg(state.opacity(0.10))
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(state)
                            .child(Icon::new(state_icon(pr)).size(px(13.)))
                            .child(logic::state_label(pr)),
                    )
                    .child(crate::ui::graph_avatar(initials, slot, px(20.), cx))
                    .child(div().font_weight(FontWeight::MEDIUM).child(name))
                    .child(div().text_color(t.muted_foreground).child("wants to merge"))
                    .child(branch_chip(&pr.head_ref, cx))
                    .child(
                        // "into <base> +n −m" wraps as one piece.
                        h_flex()
                            .flex_none()
                            .gap_1p5()
                            .items_center()
                            .child(div().text_color(t.muted_foreground).child("into"))
                            .child(branch_chip(&pr.base_ref, cx))
                            .when_some(stats, |d, (a, r)| {
                                d.child(
                                    h_flex()
                                        .gap_1()
                                        .text_xs()
                                        .font_family(t.mono_font_family.clone())
                                        .child(
                                            div()
                                                .text_color(theme::added(cx))
                                                .child(format!("+{a}")),
                                        )
                                        .child(
                                            div()
                                                .text_color(theme::removed(cx))
                                                .child(format!("−{r}")),
                                        ),
                                )
                            }),
                    ),
            )
            .child(
                h_flex()
                    .pt_1()
                    .gap_1p5()
                    .flex_wrap()
                    .child(
                        Button::new("pr-merge")
                            .small()
                            .primary()
                            .icon(IconName::GitMerge)
                            .label("Merge…")
                            .disabled(!open || self.busy.is_some())
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_merge_dialog(window, cx)
                            })),
                    )
                    .child(
                        Button::new("pr-checkout")
                            .small()
                            .outline()
                            .icon(IconName::GitBranch)
                            .label("Check Out Branch")
                            .tooltip(format!("Fetch and check out as branch pr/{}", pr.number))
                            .on_click(
                                cx.listener(|this, _, window, cx| this.checkout(false, window, cx)),
                            ),
                    )
                    .child(
                        Button::new("pr-worktree")
                            .small()
                            .outline()
                            .icon(IconName::FolderGit2)
                            .label("Check Out in Worktree…")
                            .on_click(
                                cx.listener(|this, _, window, cx| this.checkout(true, window, cx)),
                            ),
                    )
                    .child(
                        Button::new("pr-open-browser")
                            .small()
                            .ghost()
                            .icon(IconName::ExternalLink)
                            .label("Open in Browser")
                            .on_click(move |_, _, cx| cx.open_url(&url)),
                    ),
            )
            .into_any_element()
    }

    fn render_conversation(
        &self,
        detail: &PullRequestDetail,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = cx.theme().clone();
        let d = self.detail.as_ref().expect("detail");
        let hairline = theme::hairline(cx);
        let section = |title: String| {
            div()
                .mt_3()
                .pt_3()
                .pb_1()
                .border_t_1()
                .border_color(hairline)
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(t.muted_foreground)
                .child(title)
        };
        let body: AnyElement = if detail.body.trim().is_empty() {
            div()
                .text_sm()
                .italic()
                .text_color(t.muted_foreground)
                .child("No description.")
                .into_any_element()
        } else {
            div()
                .text_sm()
                .child(
                    TextView::markdown(
                        SharedString::from(format!("pr-body-{}", detail.pr.number)),
                        detail.body.clone(),
                    )
                    .selectable(true),
                )
                .into_any_element()
        };
        let reviewers = v_flex()
            .gap_0p5()
            .text_sm()
            .children(detail.reviewers.iter().map(|r| {
                let (glyph, word) = logic::verdict_badge(r.verdict);
                let login = r.user.login.clone();
                h_flex()
                    .h(px(26.))
                    .gap_2()
                    .items_center()
                    .child(crate::ui::graph_avatar(
                        crate::commit_details::initials(&login, ""),
                        crate::commit_details::avatar_slot("", &login),
                        px(18.),
                        cx,
                    ))
                    .child(div().flex_1().min_w_0().truncate().child(login))
                    .child(
                        h_flex()
                            .flex_none()
                            .gap_1()
                            .text_xs()
                            .text_color(verdict_color(r.verdict, cx))
                            .child(glyph)
                            .child(word),
                    )
            }));
        let checks = v_flex().gap_0p5().text_sm().children(
            logic::sorted_checks(&detail.checks)
                .into_iter()
                .enumerate()
                .map(|(i, c)| {
                    let (glyph, word) = logic::checks_badge(c.state);
                    let url = c.url.clone();
                    h_flex()
                        .id(("pr-check", i))
                        .h(px(26.))
                        .gap_2()
                        .items_center()
                        .when_some(url, |d, url| {
                            d.cursor_pointer()
                                .on_click(move |_, _, cx| cx.open_url(&url))
                        })
                        .child(
                            div()
                                .flex_none()
                                .w(px(80.))
                                .text_xs()
                                .text_color(checks_color(c.state, cx))
                                .child(format!("{glyph} {word}")),
                        )
                        .child(div().flex_none().child(c.name.clone()))
                        .when_some(c.description.clone(), |d, desc| {
                            d.child(
                                div()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .text_color(t.muted_foreground)
                                    .child(desc),
                            )
                        })
                }),
        );
        let now = Utc::now();
        let comments = v_flex().gap_2().children(d.comments.iter().map(|c| {
            v_flex()
                .gap_1p5()
                .px_3()
                .py_2()
                .rounded_md()
                .border_1()
                .border_color(hairline)
                .bg(theme::surface_side(cx))
                .child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .text_xs()
                        .child(crate::ui::graph_avatar(
                            crate::commit_details::initials(&c.author.login, ""),
                            crate::commit_details::avatar_slot("", &c.author.login),
                            px(18.),
                            cx,
                        ))
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(c.author.login.clone()),
                        )
                        .child(
                            div()
                                .text_color(t.muted_foreground)
                                .child(logic::age_text(c.created_at, now)),
                        ),
                )
                .child(
                    div().text_sm().child(
                        TextView::markdown(
                            SharedString::from(format!("pr-comment-{}", c.id)),
                            c.body.clone(),
                        )
                        .selectable(true),
                    ),
                )
        }));
        let mergeable = match (detail.pr.state, detail.mergeable) {
            (PrState::Open, Some(true)) => Some("✓ No conflicts with the base branch."),
            (PrState::Open, Some(false)) => {
                Some("⚠ Can't be merged as it is (conflicts or blocked).")
            }
            (PrState::Open, None) => Some("● Mergeability is still being computed."),
            _ => None,
        };
        div()
            .id("pr-conversation")
            .size_full()
            .overflow_y_scrollbar()
            .child(
                v_flex()
                    .gap_1()
                    .px(theme::PAD_X)
                    .py_3()
                    .max_w(px(860.))
                    .child(body)
                    .child(section(format!("Reviewers ({})", detail.reviewers.len())))
                    .when(detail.reviewers.is_empty(), |el| {
                        el.child(
                            div()
                                .text_sm()
                                .text_color(t.muted_foreground)
                                .child("No reviews yet."),
                        )
                    })
                    .child(reviewers)
                    .child(section(format!(
                        "Checks — {}",
                        logic::checks_summary(&detail.checks)
                    )))
                    .child(checks)
                    .when_some(mergeable, |el, m| {
                        el.child(section("Merge".into()))
                            .child(div().text_sm().child(m))
                    })
                    .child(section(format!("Comments ({})", d.comments.len())))
                    .child(comments)
                    .child(
                        div()
                            .pt_2()
                            .child(Textarea::new(&self.inputs.comment).aria_label("Comment").small()),
                    )
                    .child(
                        h_flex().pt_1().justify_end().child(
                            Button::new("pr-add-comment")
                                .small()
                                .primary()
                                .icon(IconName::MessageSquare)
                                .label("Comment")
                                .on_click(
                                    cx.listener(|this, _, window, cx| this.add_comment(window, cx)),
                                ),
                        ),
                    ),
            )
            .into_any_element()
    }

    fn render_files(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        match &self.files {
            Files::Idle | Files::Fetching => {
                return crate::ui::empty_state(
                    IconName::CloudDownload,
                    "Fetching the pull request's commits…",
                    None,
                    cx,
                )
                .into_any_element();
            }
            Files::Failed => {
                return crate::ui::empty_state(
                    IconName::TriangleAlert,
                    "Couldn't fetch the pull request's commits",
                    None,
                    cx,
                )
                .child(
                    Button::new("pr-fetch-again")
                        .small()
                        .outline()
                        .icon(IconName::RefreshCw)
                        .label("Try Again")
                        .on_click(cx.listener(|this, _, window, cx| this.fetch_files(window, cx))),
                )
                .into_any_element();
            }
            Files::Ready(_) => {}
        }
        let review = self.render_review_panel(cx);
        v_flex()
            .size_full()
            .child(div().flex_1().min_h_0().child(self.diff.clone()))
            .child(
                div()
                    .id("pr-review-panel")
                    .flex_none()
                    .h(px(300.))
                    .border_t_1()
                    .border_color(theme::hairline(cx))
                    .bg(theme::surface_side(cx))
                    .overflow_y_scrollbar()
                    .child(review),
            )
            .into_any_element()
    }

    fn render_thread(
        &self,
        ix: usize,
        thread: &ReviewThread,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = cx.theme().clone();
        let id = thread.id.clone();
        let replying = self.replying_to.as_deref() == Some(thread.id.as_str());
        let target = thread
            .line
            .filter(|_| !thread.outdated)
            .map(|l| logic::line_ref(&thread.path, thread.side, l));
        let (rid, uid, sid, pid) = (id.clone(), id.clone(), id.clone(), id.clone());
        let resolved = thread.resolved;
        let picked = self.picked.contains(&thread.id);
        v_flex()
            .gap_1()
            .px_3()
            .py_2()
            .rounded_md()
            .border_1()
            .border_color(theme::hairline(cx))
            .bg(theme::surface_side(cx))
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .text_xs()
                    .child(
                        Checkbox::new(("pr-thread-pick", ix))
                            .checked(picked)
                            .tooltip("Pick for Send to Agent")
                            .accessibility_label("Pick this thread for Send to Agent")
                            .on_click(cx.listener(move |this, on: &bool, _, cx| {
                                if *on {
                                    this.picked.insert(pid.clone());
                                } else {
                                    this.picked.remove(&pid);
                                }
                                cx.notify();
                            })),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(logic::location_text(&thread.path, thread.side, thread.line)),
                    )
                    .when(thread.outdated, |d| {
                        d.child(div().text_color(t.muted_foreground).child("outdated"))
                    })
                    .when(resolved, |d| {
                        d.child(div().text_color(t.muted_foreground).child("✓ resolved"))
                    })
                    .when_some(target, |d, target| {
                        d.child(
                            Button::new(("pr-thread-goto", ix))
                                .xsmall()
                                .ghost()
                                .label("Show in Diff")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.diff.update(cx, |d, cx| d.reveal_line(&target, cx));
                                })),
                        )
                    })
                    .child(
                        Button::new(("pr-thread-resolve", ix))
                            .xsmall()
                            .ghost()
                            .label(if resolved { "Unresolve" } else { "Resolve" })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.set_resolved(sid.clone(), !resolved, cx)
                            })),
                    ),
            )
            .children(thread.comments.iter().map(|c| {
                div().text_sm().child(
                    h_flex()
                        .gap_1()
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(format!("{}:", c.author.login)),
                        )
                        .child(div().min_w_0().child(c.body.clone())),
                )
            }))
            .when(replying, |d| {
                d.child(Textarea::new(&self.inputs.reply).aria_label("Reply").small()).child(
                    h_flex()
                        .gap_1()
                        .justify_end()
                        .child(
                            Button::new(("pr-reply-cancel", ix))
                                .xsmall()
                                .ghost()
                                .label("Cancel")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.replying_to = None;
                                    cx.notify();
                                })),
                        )
                        .child(
                            Button::new(("pr-reply-send", ix))
                                .xsmall()
                                .primary()
                                .label("Reply")
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.reply(rid.clone(), window, cx)
                                })),
                        ),
                )
            })
            .when(!replying, |d| {
                d.child(
                    h_flex().child(
                        Button::new(("pr-reply-open", ix))
                            .xsmall()
                            .ghost()
                            .label("Reply…")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.replying_to = Some(uid.clone());
                                this.inputs.reply.update(cx, |s, cx| s.focus(window, cx));
                                cx.notify();
                            })),
                    ),
                )
            })
            .into_any_element()
    }

    fn render_review_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.theme().clone();
        let threads: Vec<ReviewThread> = self
            .detail
            .as_ref()
            .map_or(Vec::new(), |d| d.threads.clone());
        let section = |title: String| {
            div()
                .pt_2()
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(t.muted_foreground)
                .child(title)
        };
        let selected_line = self.diff.read(cx).selected_line();
        let composer = match &selected_line {
            Some(r) => {
                let (path, side, line) = logic::comment_target(r);
                v_flex()
                    .gap_1()
                    .child(section(format!(
                        "Comment on {}",
                        logic::location_text(&path, side, Some(line))
                    )))
                    .child(Textarea::new(&self.inputs.line_comment).aria_label("Comment on line").small())
                    .child(
                        h_flex().justify_end().child(
                            Button::new("pr-add-line-comment")
                                .xsmall()
                                .label("Add to Review")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.add_line_comment(window, cx)
                                })),
                        ),
                    )
            }
            None => v_flex().child(
                div()
                    .text_xs()
                    .text_color(t.muted_foreground)
                    .child("Click a line in the diff to comment on it."),
            ),
        };

        let mut inline: Vec<usize> = self.placement.inline.values().flatten().copied().collect();
        inline.sort_unstable();
        let pending = v_flex()
            .gap_1()
            .children(self.draft.comments.iter().map(|c| {
                let id = c.id;
                h_flex()
                    .gap_2()
                    .text_sm()
                    .child(div().flex_none().text_color(theme::modified(cx)).child("✎"))
                    .child(
                        div()
                            .flex_none()
                            .text_xs()
                            .text_color(t.muted_foreground)
                            .child(logic::location_text(&c.path, c.side, Some(c.line))),
                    )
                    .child(div().flex_1().min_w_0().child(c.body.clone()))
                    .child(
                        Button::new(("pr-pending-remove", id as usize))
                            .xsmall()
                            .ghost()
                            .label("Remove")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.draft.remove(id);
                                this.sync_annotations(cx);
                                cx.notify();
                            })),
                    )
            }));
        let n_pending = self.draft.comments.len();
        let submit = h_flex()
            .gap_1()
            .justify_end()
            .child(
                Button::new("pr-review-comment")
                    .small()
                    .label(if n_pending > 0 {
                        format!("Comment ({n_pending})")
                    } else {
                        "Comment".into()
                    })
                    .disabled(self.busy.is_some())
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.submit_review(ReviewEvent::Comment, window, cx)
                    })),
            )
            .child(
                Button::new("pr-review-changes")
                    .small()
                    .label("✗ Request Changes")
                    .disabled(self.busy.is_some())
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.submit_review(ReviewEvent::RequestChanges, window, cx)
                    })),
            )
            .child(
                Button::new("pr-review-approve")
                    .small()
                    .primary()
                    .label("✓ Approve")
                    .disabled(self.busy.is_some())
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.submit_review(ReviewEvent::Approve, window, cx)
                    })),
            );
        let show_outdated = self.show_outdated;
        let n_picked = self.picked.len();
        let unresolved: Vec<String> = threads
            .iter()
            .filter(|t| !t.resolved)
            .map(|t| t.id.clone())
            .collect();
        let to_agent = h_flex()
            .gap_1()
            .items_center()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_xs()
                    .text_color(t.muted_foreground)
                    .child(if threads.is_empty() {
                        "No review threads yet.".to_string()
                    } else if n_picked == 0 {
                        "Tick threads to hand them to a coding agent.".to_string()
                    } else {
                        format!("{n_picked} of {} threads picked.", threads.len())
                    }),
            )
            .when(!threads.is_empty(), |d| {
                d.child(
                    Button::new("pr-pick-unresolved")
                        .xsmall()
                        .ghost()
                        .label(if n_picked > 0 {
                            "Clear".to_string()
                        } else {
                            format!("Pick Unresolved ({})", unresolved.len())
                        })
                        .disabled(n_picked == 0 && unresolved.is_empty())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if this.picked.is_empty() {
                                this.picked = unresolved.iter().cloned().collect();
                            } else {
                                this.picked.clear();
                            }
                            cx.notify();
                        })),
                )
            })
            .child(
                Button::new("pr-send-to-agent")
                    .xsmall()
                    .outline()
                    .icon(IconName::Bot)
                    .label(if n_picked > 0 {
                        format!("Send to Agent… ({n_picked})")
                    } else {
                        "Send to Agent…".into()
                    })
                    .disabled(n_picked == 0)
                    .on_click(
                        cx.listener(|this, _, window, cx| this.open_send_to_agent(window, cx)),
                    ),
            );
        v_flex()
            .gap_1p5()
            .px(theme::PAD_X)
            .py_2()
            .child(to_agent)
            .child(composer)
            .child(section(format!("Threads in this diff ({})", inline.len())))
            .children(
                inline
                    .iter()
                    .map(|&i| self.render_thread(i, &threads[i], cx)),
            )
            .when(!self.placement.elsewhere.is_empty(), |d| {
                d.child(section(format!(
                    "Threads outside the shown context ({})",
                    self.placement.elsewhere.len()
                )))
                .children(
                    self.placement
                        .elsewhere
                        .iter()
                        .map(|&i| self.render_thread(i, &threads[i], cx)),
                )
            })
            .when(!self.placement.outdated.is_empty(), |d| {
                d.child(
                    h_flex()
                        .gap_2()
                        .child(section(format!(
                            "Outdated threads ({})",
                            self.placement.outdated.len()
                        )))
                        .child(
                            Button::new("pr-toggle-outdated")
                                .xsmall()
                                .ghost()
                                .label(if show_outdated { "Hide" } else { "Show" })
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.show_outdated = !this.show_outdated;
                                    cx.notify();
                                })),
                        ),
                )
                .when(show_outdated, |d| {
                    d.children(
                        self.placement
                            .outdated
                            .iter()
                            .map(|&i| self.render_thread(i, &threads[i], cx)),
                    )
                })
            })
            .child(section(format!(
                "Your pending review ({n_pending} line comments)"
            )))
            .child(pending)
            .child(Textarea::new(&self.inputs.review_body).aria_label("Review comment").small())
            .child(submit)
            .into_any_element()
    }

    fn render_create(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.theme().clone();
        let form = self.create.as_ref().expect("create form");
        let query = form.base.read(cx).value().to_string();
        let suggestions = logic::base_suggestions(
            &form.branches,
            form.default_base.as_deref(),
            &form.head,
            if form.branches.contains(&query) {
                ""
            } else {
                &query
            },
            8,
        );
        let base_state = form.base.clone();
        let label = |s: &'static str| div().text_xs().text_color(t.muted_foreground).child(s);
        let chips = h_flex()
            .gap_1()
            .flex_wrap()
            .children(suggestions.into_iter().enumerate().map(|(i, b)| {
                let state = base_state.clone();
                let selected = b == query;
                Button::new(("pr-base", i))
                    .xsmall()
                    .ghost()
                    .selected(selected)
                    .label(b.clone())
                    .on_click(move |_, window, cx| {
                        state.update(cx, |s, cx| s.set_value(b.clone(), window, cx));
                    })
            }));
        let busy = form.busy;
        let draft = form.draft;
        div()
            .id("pr-create")
            .size_full()
            .overflow_y_scrollbar()
            .child(
                v_flex()
                    .gap_2()
                    .px(theme::PAD_X)
                    .py_3()
                    .max_w(px(720.))
                    .child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .child(
                                Icon::new(IconName::GitPullRequestArrow)
                                    .size(px(18.))
                                    .text_color(theme::accent(cx)),
                            )
                            .child(
                                div()
                                    .text_base()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child("New Pull Request"),
                            ),
                    )
                    .child(div().text_sm().child(format!(
                        "From branch {} (pushed first if it has no upstream).",
                        form.head
                    )))
                    .child(label("Base branch"))
                    .child(Input::new(&form.base).aria_label("Base branch").small())
                    .child(chips)
                    .child(label("Title"))
                    .child(Input::new(&form.title).aria_label("Pull request title"))
                    .child(label("Description"))
                    .child(Textarea::new(&form.body).aria_label("Pull request description"))
                    .child(
                        Checkbox::new("pr-create-draft")
                            .label("Create as draft")
                            .checked(draft)
                            .on_click(cx.listener(|this, v: &bool, _, cx| {
                                if let Some(f) = this.create.as_mut() {
                                    f.draft = *v;
                                }
                                cx.notify();
                            })),
                    )
                    .child(
                        h_flex()
                            .gap_2()
                            .justify_end()
                            .child(Button::new("pr-create-cancel").label("Cancel").on_click(
                                cx.listener(|this, _, _, cx| {
                                    this.create = None;
                                    cx.notify();
                                }),
                            ))
                            .child(
                                Button::new("pr-create-ok")
                                    .primary()
                                    .label(if busy {
                                        "Creating…"
                                    } else {
                                        "Create Pull Request"
                                    })
                                    .disabled(busy)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.submit_create(window, cx)
                                    })),
                            ),
                    ),
            )
            .into_any_element()
    }
}

impl Render for PullRequestsPane {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if matches!(self.phase, Phase::Idle) {
            self.start_detect(cx);
        }
        div()
            .size_full()
            .bg(cx.theme().background)
            .child(self.render_phase(window, cx))
    }
}
