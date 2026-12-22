//! Start agent: the board's dialog that creates a branch and a worktree for
//! each agent, starts the agent there with `fuji mcp` connected and puts
//! the work on the board (`git_core::board_agent` does the work; this file
//! is the dialog and the hand-off to the terminal panel).

use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;

use git_core::board_agent::{self, Launcher, Mcp, Plan, Profile, Request, ShellKind, Started};
use git_core::board_store::IssueRef;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputState, Textarea, TextareaState};
use gpui_kit::component::{
    ActiveTheme as _, Selectable as _, Sizable as _, WindowExt as _, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, AppContext as _, Context, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, SharedString, StatefulInteractiveElement as _, Styled as _, Window,
    div, px,
};

use super::WorktreeBoard;
use crate::repo_view::{GitOp, RefreshScope};
use crate::terminal as profiles;

/// What the dialog needs from the board.
pub(super) struct Setup {
    pub repo: PathBuf,
    pub main_workdir: PathBuf,
    pub common_dir: PathBuf,
    pub base: String,
    pub me: String,
}

/// The dialog's body (the frame is in [`open`]).
pub(super) struct StartDialog {
    setup: Setup,
    profiles: Vec<Profile>,
    profile: usize,
    count: usize,
    launcher: Launcher,
    mcp: bool,
    task: Entity<TextareaState>,
    branch: Entity<InputState>,
    base: Entity<InputState>,
    custom: Entity<InputState>,
    error: Option<String>,
}

/// The shell the built-in terminal runs commands in.
fn terminal_shell() -> ShellKind {
    ShellKind::of(&crate::terminal::login_shell())
}

/// The shell a launcher runs the agent's command in.
pub fn shell_for(launcher: Launcher) -> ShellKind {
    match launcher {
        Launcher::Terminal => terminal_shell(),
        _ => ShellKind::native(),
    }
}

impl StartDialog {
    fn task_text(&self, cx: &App) -> String {
        self.task.read(cx).value().trim().to_string()
    }

    /// The branch typed, or the one Start agent picks for the task.
    fn branch_for(&self, task: &str, cx: &App) -> String {
        match self.branch.read(cx).value().trim() {
            "" => board_agent::auto_branch(task, git_core::board_store::now()),
            b => b.to_string(),
        }
    }

    /// Builds the request, or says what is missing.
    fn request(&self, cx: &App) -> Result<Request, String> {
        let task = self.task_text(cx);
        if task.is_empty() {
            return Err("Describe the task for the agent.".into());
        }
        let profile = self
            .profiles
            .get(self.profile)
            .cloned()
            .ok_or("Add an agent profile in Settings ▸ Terminal first.")?;
        if !self.launcher.available() {
            return Err(format!(
                "{} isn't installed (not found on PATH). Pick another place to run.",
                self.launcher.label()
            ));
        }
        let custom = self.custom.read(cx).value().trim().to_string();
        if self.launcher == Launcher::Custom && !custom.contains("{command}") {
            return Err(
                "The custom command needs {command} where the agent's command goes.".into(),
            );
        }
        let mcp = if self.mcp {
            Some(board_agent::mcp_program().ok_or("Couldn't find fuji's own program for MCP.")?)
        } else {
            None
        };
        let branch = self.branch_for(&task, cx);
        let plans = board_agent::plans(
            &self.setup.main_workdir,
            &branch,
            self.count,
            &profile.command,
        );
        let repo = git_core::Repo::open(&self.setup.repo).map_err(|e| e.to_string())?;
        board_agent::check_plans(&repo, &plans).map_err(|e| e.to_string())?;
        Ok(Request {
            repo: self.setup.repo.clone(),
            task,
            profile,
            branch,
            base: self.base.read(cx).value().trim().to_string(),
            count: self.count,
            launcher: self.launcher,
            custom,
            mcp,
            shell: shell_for(self.launcher),
            me: self.setup.me.clone(),
        })
    }

    /// The folders and the command the first agent will get.
    fn preview(&self, cx: &App) -> Option<(Vec<Plan>, String)> {
        let profile = self.profiles.get(self.profile)?;
        let task = self.task_text(cx);
        let branch = match self.branch.read(cx).value().trim() {
            "" if task.is_empty() => "agent/…".to_string(),
            _ => self.branch_for(&task, cx),
        };
        let plans = board_agent::plans(
            &self.setup.main_workdir,
            &branch,
            self.count,
            &profile.command,
        );
        let first = plans.first()?;
        let mcp = self.mcp.then(|| Mcp {
            fuji: board_agent::mcp_program().unwrap_or_else(|| PathBuf::from("fuji")),
            config: board_agent::agents_dir(&self.setup.common_dir)
                .join(format!("{}.mcp.json", first.agent)),
        });
        let prompt = if task.is_empty() { "<task>" } else { &task };
        let command = board_agent::agent_command(
            &profile.command,
            prompt,
            &first.agent,
            mcp.as_ref(),
            shell_for(self.launcher),
        );
        Some((plans, command))
    }
}

fn option_row(
    id: impl Into<gpui_kit::ElementId>,
    selected: bool,
    title: String,
    detail: Option<String>,
    cx: &mut Context<StartDialog>,
    on_click: impl Fn(&mut StartDialog) + 'static,
) -> gpui_kit::AnyElement {
    let theme = cx.theme();
    h_flex()
        .id(id)
        .gap_2()
        .px_2()
        .py_1()
        .rounded_sm()
        .cursor_pointer()
        .border_1()
        .border_color(if selected { theme.ring } else { theme.border })
        .when(selected, |d| d.bg(theme.secondary))
        .hover(|s| s.bg(theme.muted))
        .on_click(cx.listener(move |this, _, _, cx| {
            this.error = None;
            on_click(this);
            cx.notify();
        }))
        // A glyph, not only the highlight, marks the selection.
        .child(div().w(px(14.)).child(if selected { "●" } else { "○" }))
        .child(div().text_sm().child(title))
        .when_some(detail, |d, detail| {
            d.child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(detail),
            )
        })
        .into_any_element()
}

fn label(text: &'static str, cx: &App) -> gpui_kit::Div {
    div()
        .text_xs()
        .text_color(cx.theme().muted_foreground)
        .child(text)
}

impl Render for StartDialog {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let profiles: Vec<_> = self
            .profiles
            .iter()
            .enumerate()
            .map(|(i, p)| {
                let detail = match board_agent::agent_kind(&p.command) {
                    Some(_) => format!("{}  ·  MCP connects itself", p.command),
                    None => p.command.clone(),
                };
                option_row(
                    ("sa-profile", i),
                    i == self.profile,
                    p.name.clone(),
                    Some(detail),
                    cx,
                    move |this| this.profile = i,
                )
            })
            .collect();
        let counts = h_flex()
            .gap_1()
            .children((1..=board_agent::MAX_AGENTS).map(|n| {
                Button::new(("sa-count", n))
                    .small()
                    .label(n.to_string())
                    .selected(n == self.count)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.count = n;
                        this.error = None;
                        cx.notify();
                    }))
            }));
        let launchers: Vec<_> = Launcher::ALL
            .into_iter()
            .map(|l| {
                let detail = match l {
                    Launcher::Terminal => "a tab in this window's terminal".to_string(),
                    Launcher::Herdr if !l.available() => "not installed".to_string(),
                    Launcher::Herdr => {
                        "a new herdr workspace per agent (herdr must be running)".to_string()
                    }
                    Launcher::Tmux if !l.available() => "not installed".to_string(),
                    Launcher::Tmux => "a new tmux window, or a detached session".to_string(),
                    Launcher::Custom => {
                        "your command line, with {path} {branch} {name} {command}".to_string()
                    }
                };
                option_row(
                    SharedString::from(format!("sa-launcher-{l:?}")),
                    l == self.launcher,
                    l.label().to_string(),
                    Some(detail),
                    cx,
                    move |this| this.launcher = l,
                )
            })
            .collect();
        let mcp_known = self
            .profiles
            .get(self.profile)
            .and_then(|p| board_agent::agent_kind(&p.command))
            .is_some();
        let preview = self.preview(cx);
        v_flex()
            .gap_3()
            .child(
                v_flex()
                    .gap_1()
                    .child(label("Task (the agent's first prompt; the first line is the title)", cx))
                    .child(Textarea::new(&self.task).aria_label("Task")),
            )
            .child(
                v_flex()
                    .gap_1()
                    .child(label("Agent", cx))
                    .child(v_flex().gap_1().children(profiles)),
            )
            .child(
                h_flex()
                    .gap_3()
                    .items_center()
                    .child(label("How many", cx))
                    .child(counts)
                    .when(self.count > 1, |d| {
                        d.child(
                            div()
                                .text_xs()
                                .text_color(muted)
                                .child("same task, one worktree each"),
                        )
                    }),
            )
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        v_flex()
                            .flex_1()
                            .gap_1()
                            .child(label("Branch", cx))
                            .child(Input::new(&self.branch).aria_label("Branch")),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .gap_1()
                            .child(label("Based on", cx))
                            .child(Input::new(&self.base).aria_label("Based on")),
                    ),
            )
            .child(
                v_flex()
                    .gap_1()
                    .child(label("Run in", cx))
                    .child(v_flex().gap_1().children(launchers))
                    .when(self.launcher == Launcher::Custom, |d| {
                        d.child(
                            Input::new(&self.custom)
                                .aria_label("Custom command")
                                .small(),
                        )
                    }),
            )
            .child(
                Checkbox::new("sa-mcp")
                    .label(if mcp_known {
                        "Connect fuji's MCP server, so the agent reports on the board"
                    } else {
                        "Connect fuji's MCP server (only Claude Code and Codex are connected automatically)"
                    })
                    .checked(self.mcp)
                    .on_click(cx.listener(|this, v: &bool, _, cx| {
                        this.mcp = *v;
                        cx.notify();
                    })),
            )
            .when_some(preview, |d, (plans, command)| {
                let first = plans.first().map(|p| p.path.display().to_string());
                let more = plans.len().saturating_sub(1);
                d.child(
                    v_flex()
                        .gap_1()
                        .text_xs()
                        .text_color(muted)
                        .when_some(first, |d, f| {
                            d.child(if more > 0 {
                                format!("Folders: {f} and {more} more")
                            } else {
                                format!("Folder: {f}")
                            })
                        })
                        .child(
                            div()
                                .font_family(cx.theme().mono_font_family.clone())
                                .child(format!("$ {command}")),
                        ),
                )
            })
            .when_some(self.error.clone(), |d, e| {
                d.child(
                    div()
                        .text_sm()
                        .text_color(crate::theme::removed(cx))
                        .child(format!("! {e}")),
                )
            })
    }
}

/// Opens the dialog. Nothing is created until Start is pressed.
/// The dialog's Start action, shared by the button and Enter.
type Submit = Rc<dyn Fn(&mut Window, &mut App)>;

pub(super) fn open(
    setup: Setup,
    issue: Option<IssueRef>,
    window: &mut Window,
    cx: &mut Context<WorktreeBoard>,
) {
    let cfg = profiles::terminal_config(cx);
    let profiles: Vec<Profile> = cfg
        .profiles
        .iter()
        .filter_map(|p| {
            p.command().map(|c| Profile {
                name: p.name.clone(),
                command: c,
            })
        })
        .collect();
    let launcher = cfg
        .board_launcher
        .unwrap_or_else(|| Launcher::default_for(true));
    let base_default = setup.base.clone();
    let state = cx.new(|cx| StartDialog {
        setup,
        profiles,
        profile: 0,
        count: 1,
        launcher,
        mcp: true,
        task: cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(3, 10)
                .placeholder("Fix the login redirect loop. Add a test.")
                .default_value(issue.as_ref().map(IssueRef::task).unwrap_or_default())
        }),
        branch: cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("agent/… from the task when empty")
                .default_value(
                    issue
                        .as_ref()
                        .map(IssueRef::suggested_branch)
                        .unwrap_or_default(),
                )
        }),
        base: cx.new(|cx| InputState::new(window, cx).default_value(base_default)),
        custom: cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("wezterm cli spawn --cwd {path} -- sh -c {command}")
                .default_value(cfg.custom_launcher.clone())
        }),
        error: None,
    });
    let pane = cx.entity().downgrade();
    let done = Rc::new(Cell::new(false));
    let title: SharedString = match &issue {
        Some(i) => format!("Start Agent on {}", i.ident).into(),
        None => "Start Agent".into(),
    };
    let submit: Submit = {
        let state = state.clone();
        Rc::new(move |window: &mut Window, cx: &mut App| {
            if done.get() {
                return;
            }
            let req = match state.read(cx).request(cx) {
                Ok(r) => r,
                Err(e) => {
                    state.update(cx, |s, cx| {
                        s.error = Some(e);
                        cx.notify();
                    });
                    return;
                }
            };
            done.set(true);
            window.close_dialog(cx);
            profiles::update_terminal_config(cx, |c| {
                c.board_launcher = Some(req.launcher);
                c.custom_launcher = req.custom.clone();
            });
            let issue = issue.clone();
            pane.update(cx, |this, cx| this.start_agents(req, issue, window, cx))
                .ok();
        })
    };
    // The text field takes the focus, so typing starts the task.
    let focus = state.read(cx).task.clone();
    window.open_dialog(cx, move |dialog, _window, _cx| {
        let ok = submit.clone();
        let ok_key = submit.clone();
        dialog
            .title(title.clone())
            .w(px(620.))
            .child(state.clone())
            .on_ok(move |_, window, cx| {
                ok_key(window, cx);
                false
            })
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
                        Button::new("sa-start")
                            .primary()
                            .label("Start")
                            .on_click(move |_, window, cx| ok(window, cx)),
                    ),
            )
    });
    focus.update(cx, |s, cx| s.focus(window, cx));
}

/// One line per agent for the notification after Start.
pub fn summary(started: &[Started]) -> (Vec<String>, Vec<String>) {
    let mut ok = Vec::new();
    let mut failed = Vec::new();
    for s in started {
        match &s.outcome {
            Ok(w) if w.is_empty() => ok.push(format!("{} on {}", s.agent, s.key)),
            Ok(w) => ok.push(format!("{} on {} ({w})", s.agent, s.key)),
            Err(e) => failed.push(format!("{} on {}: {e}", s.agent, s.key)),
        }
    }
    (ok, failed)
}

impl WorktreeBoard {
    pub(crate) fn open_start_agent(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_start_agent_for(None, window, cx);
    }

    /// The Start Agent dialog, filled in from an issue card when `issue` is
    /// given (its text is the task, its branch the branch).
    pub(crate) fn open_start_agent_for(
        &mut self,
        issue: Option<IssueRef>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let rv = self.repo_view.read(cx);
        let repo = rv.repo().workdir.clone();
        let main_workdir = rv
            .model()
            .worktrees
            .iter()
            .find(|w| w.is_main)
            .map(|w| w.path.clone())
            .unwrap_or_else(|| repo.clone());
        let setup = Setup {
            repo,
            main_workdir,
            common_dir: self.common_dir(cx),
            base: self.base_name(),
            me: self.me.clone(),
        };
        open(setup, issue, window, cx);
    }

    /// Runs Start agent off the UI thread, opens terminal tabs for the
    /// built-in terminal, then shows the new rows.
    fn start_agents(
        &mut self,
        req: Request,
        issue: Option<IssueRef>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let launcher = req.launcher;
        let label = if req.count == 1 {
            "Start agent".to_string()
        } else {
            format!("Start {} agents", req.count)
        };
        self.busy = Some(format!("{label}…").into());
        cx.notify();
        let task = self.repo_view.update(cx, |rv, cx| {
            rv.run_git_op_then(
                GitOp::new(label).refresh(RefreshScope::FULL),
                move |_ctx| Ok(board_agent::start(&req)?),
                move |rv, started: Vec<Started>, window, cx| {
                    if launcher == Launcher::Terminal {
                        for s in &started {
                            if s.outcome.is_ok() && !s.command.is_empty() {
                                // Setup (npm install…) runs before the agent.
                                let extras = crate::run::new_worktree_extras(rv, &s.path, cx);
                                crate::terminal::open_terminal_extra(
                                    rv,
                                    s.path.clone(),
                                    Some(s.command.clone()),
                                    Some(s.agent.clone()),
                                    extras,
                                    window,
                                    cx,
                                );
                            }
                        }
                    }
                    started
                },
                window,
                cx,
            )
        });
        cx.spawn(async move |this, cx| {
            let started = task.await;
            this.update(cx, |this, cx| {
                this.busy = None;
                if let Some(started) = started {
                    let (ok, failed) = summary(&started);
                    if !ok.is_empty() {
                        this.notify_info(format!("Started {}.", ok.join(", ")), cx);
                    }
                    if !failed.is_empty() {
                        this.notify_error(
                            "Couldn't start every agent",
                            format!(
                                "{} The worktrees are on the board; start the agent there by \
                                 hand or remove them.",
                                failed.join("; ")
                            ),
                            cx,
                        );
                    }
                    if let Some(first) = started.first() {
                        this.selected = Some(first.key.clone());
                    }
                    // Started from an issue card: the card leaves the board
                    // and each worktree remembers its issue.
                    if let Some(issue) = issue {
                        let keys: Vec<String> = started
                            .iter()
                            .filter(|s| s.outcome.is_ok())
                            .map(|s| s.key.clone())
                            .collect();
                        if !keys.is_empty() {
                            this.mutate(
                                move |d| {
                                    for k in &keys {
                                        d.link_issue(k, &issue);
                                    }
                                },
                                cx,
                            );
                        }
                    }
                }
                this.reload(cx);
            })
            .ok();
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn started(key: &str, outcome: Result<&str, &str>) -> Started {
        Started {
            key: key.into(),
            path: Path::new("/w").join(key),
            agent: format!("claude-{key}"),
            command: "claude".into(),
            outcome: outcome.map(str::to_string).map_err(str::to_string),
        }
    }

    #[test]
    fn summary_splits_started_and_failed() {
        let (ok, failed) = summary(&[
            started("a", Ok("")),
            started("b", Ok("herdr pane w1-1")),
            started("c", Err("herdr: not running")),
        ]);
        assert_eq!(ok, ["claude-a on a", "claude-b on b (herdr pane w1-1)"]);
        assert_eq!(failed, ["claude-c on c: herdr: not running"]);
    }

    #[test]
    fn the_terminal_launcher_uses_the_login_shell() {
        assert_eq!(shell_for(Launcher::Terminal), terminal_shell());
        assert_eq!(shell_for(Launcher::Tmux), ShellKind::native());
    }
}
