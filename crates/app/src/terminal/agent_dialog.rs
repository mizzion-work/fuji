//! "New Agent…": pick an agent profile, then an existing worktree of this
//! repository or a new one (branch + base), and open a terminal tab there
//! running the profile's command in the login shell.

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use git_core::Worktree;
use git_core::worktree::WorktreeTarget;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::{ActiveTheme as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AppContext as _, Context, Entity, InteractiveElement as _, IntoElement, ParentElement as _,
    Render, StatefulInteractiveElement as _, Styled as _, Window, div, px,
};

use super::panel::worktree_label;
use super::profiles::AgentProfile;
use crate::repo_view::{GitOp, RepoView};

/// Where the agent runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentTarget {
    Existing(PathBuf),
    NewWorktree {
        branch: String,
        base: Option<String>,
    },
}

/// What the dialog returns.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentChoice {
    pub profile: AgentProfile,
    pub target: AgentTarget,
}

/// Folder for a new worktree: next to the main worktree,
/// `<repo>-<branch with / and spaces as ->`.
pub fn new_worktree_path(main_workdir: &Path, branch: &str) -> PathBuf {
    let repo = main_workdir
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "repo".into());
    let slug: String = branch
        .chars()
        .map(|c| {
            if c == '/' || c.is_whitespace() {
                '-'
            } else {
                c
            }
        })
        .collect();
    main_workdir
        .parent()
        .unwrap_or(main_workdir)
        .join(format!("{repo}-{slug}"))
}

/// Builds the choice from the dialog's state; `Err` explains what is
/// missing.
pub fn choice_from(
    profiles: &[AgentProfile],
    profile: usize,
    worktrees: &[Worktree],
    target: Option<usize>,
    branch: &str,
    base: &str,
) -> Result<AgentChoice, &'static str> {
    let profile = profiles.get(profile).cloned().ok_or("Pick a profile.")?;
    let target = match target {
        Some(i) => AgentTarget::Existing(worktrees.get(i).ok_or("Pick a worktree.")?.path.clone()),
        None => {
            let branch = branch.trim();
            if branch.is_empty() {
                return Err("Enter a branch name for the new worktree.");
            }
            let base = base.trim();
            AgentTarget::NewWorktree {
                branch: branch.to_string(),
                base: (!base.is_empty()).then(|| base.to_string()),
            }
        }
    };
    Ok(AgentChoice { profile, target })
}

/// The dialog's body (state lives here, the dialog frame in
/// [`open`]).
pub struct AgentDialog {
    profiles: Vec<AgentProfile>,
    worktrees: Vec<Worktree>,
    profile: usize,
    /// `None` = new worktree.
    target: Option<usize>,
    branch: Entity<InputState>,
    base: Entity<InputState>,
    main_workdir: PathBuf,
    error: Option<&'static str>,
}

impl AgentDialog {
    fn choice(&self, cx: &gpui_kit::App) -> Result<AgentChoice, &'static str> {
        choice_from(
            &self.profiles,
            self.profile,
            &self.worktrees,
            self.target,
            &self.branch.read(cx).value(),
            &self.base.read(cx).value(),
        )
    }
}

fn option_row(
    id: impl Into<gpui_kit::ElementId>,
    selected: bool,
    title: String,
    detail: Option<String>,
    cx: &mut Context<AgentDialog>,
    on_click: impl Fn(&mut AgentDialog, &mut Context<AgentDialog>) + 'static,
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
            on_click(this, cx);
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

impl Render for AgentDialog {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let profiles: Vec<_> = self
            .profiles
            .iter()
            .enumerate()
            .map(|(i, p)| {
                let detail = p.command().unwrap_or_else(|| "login shell".into());
                option_row(
                    ("agent-profile", i),
                    i == self.profile,
                    p.name.clone(),
                    Some(detail),
                    cx,
                    move |this, _| this.profile = i,
                )
            })
            .collect();
        let mut targets: Vec<_> = self
            .worktrees
            .iter()
            .enumerate()
            .map(|(i, w)| {
                option_row(
                    ("agent-worktree", i),
                    self.target == Some(i),
                    worktree_label(&self.worktrees, &w.path),
                    Some(w.path.display().to_string()),
                    cx,
                    move |this, _| this.target = Some(i),
                )
            })
            .collect();
        targets.push(option_row(
            "agent-new-worktree",
            self.target.is_none(),
            "New worktree".into(),
            Some("creates a branch and a worktree next to the repository".into()),
            cx,
            |this, _| this.target = None,
        ));
        let new_wt = self.target.is_none();
        let preview = new_wt.then(|| {
            let branch = self.branch.read(cx).value().trim().to_string();
            if branch.is_empty() {
                String::new()
            } else {
                format!(
                    "Folder: {}",
                    new_worktree_path(&self.main_workdir, &branch).display()
                )
            }
        });
        v_flex()
            .gap_3()
            .child(div().text_sm().text_color(muted).child("Profile"))
            .child(v_flex().gap_1().children(profiles))
            .child(div().text_sm().text_color(muted).child("Run in"))
            .child(
                v_flex()
                    .id("agent-targets")
                    .gap_1()
                    .max_h(px(220.))
                    .overflow_y_scroll()
                    .children(targets),
            )
            .when(new_wt, |d| {
                d.child(
                    h_flex()
                        .gap_2()
                        .child(
                            v_flex()
                                .flex_1()
                                .gap_1()
                                .child(div().text_xs().text_color(muted).child("New branch"))
                                .child(Input::new(&self.branch).aria_label("New branch")),
                        )
                        .child(
                            v_flex()
                                .flex_1()
                                .gap_1()
                                .child(div().text_xs().text_color(muted).child("Based on"))
                                .child(Input::new(&self.base).aria_label("Based on")),
                        ),
                )
            })
            .when_some(preview, |d, p| {
                d.child(div().text_xs().text_color(muted).child(p))
            })
            .when_some(self.error, |d, e| {
                d.child(
                    div()
                        .text_sm()
                        .text_color(crate::theme::removed(cx))
                        .child(format!("! {e}")),
                )
            })
    }
}

/// Opens the dialog. `preselect` picks the worktree containing that path
/// (sidebar "Start Agent Here…").
pub fn open(
    rv: &mut RepoView,
    preselect: Option<PathBuf>,
    window: &mut Window,
    cx: &mut Context<RepoView>,
) {
    let profiles = super::profiles::terminal_config(cx).profiles;
    let worktrees: Vec<Worktree> = rv
        .model()
        .worktrees
        .iter()
        .filter(|w| !w.is_bare && w.prunable.is_none())
        .cloned()
        .collect();
    let workdir = rv.repo().workdir.clone();
    let main_workdir = worktrees
        .iter()
        .find(|w| w.is_main)
        .map(|w| w.path.clone())
        .unwrap_or_else(|| workdir.clone());
    let base_default = rv
        .model()
        .current_branch()
        .map(str::to_string)
        .unwrap_or_else(|| "HEAD".into());
    let preselect_path = preselect.unwrap_or(workdir);
    let target = worktrees
        .iter()
        .enumerate()
        .filter(|(_, w)| preselect_path.starts_with(&w.path))
        .max_by_key(|(_, w)| w.path.components().count())
        .map(|(i, _)| i);

    let state = cx.new(|cx| AgentDialog {
        profiles,
        worktrees,
        profile: 0,
        target,
        branch: cx.new(|cx| InputState::new(window, cx).placeholder("agent/task-name")),
        base: cx.new(|cx| InputState::new(window, cx).default_value(base_default)),
        main_workdir,
        error: None,
    });
    let repo_view = cx.entity().downgrade();
    let done = Rc::new(Cell::new(false));

    let submit: Rc<dyn Fn(&mut Window, &mut gpui_kit::App)> = {
        let state = state.clone();
        Rc::new(move |window: &mut Window, cx: &mut gpui_kit::App| {
            if done.get() {
                return;
            }
            let choice = match state.read(cx).choice(cx) {
                Ok(c) => c,
                Err(e) => {
                    state.update(cx, |s, cx| {
                        s.error = Some(e);
                        cx.notify();
                    });
                    return;
                }
            };
            done.set(true);
            let main = state.read(cx).main_workdir.clone();
            window.close_dialog(cx);
            repo_view
                .update(cx, |rv, cx| start_agent(rv, choice, main, window, cx))
                .ok();
        })
    };

    window.open_dialog(cx, move |dialog, _window, _cx| {
        let ok = submit.clone();
        let ok_key = submit.clone();
        dialog
            .title("New Agent")
            .w(px(560.))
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
                        Button::new("cancel")
                            .label("Cancel")
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(
                        Button::new("start")
                            .primary()
                            .label("Start Agent")
                            .on_click(move |_, window, cx| ok(window, cx)),
                    ),
            )
    });
}

/// Opens the agent's terminal, creating its worktree first if asked.
fn start_agent(
    rv: &mut RepoView,
    choice: AgentChoice,
    main_workdir: PathBuf,
    window: &mut Window,
    cx: &mut Context<RepoView>,
) {
    let command = choice.profile.command();
    let name = choice.profile.name.clone();
    match choice.target {
        AgentTarget::Existing(path) => {
            super::open_terminal_named(rv, path, command, Some(name), window, cx)
        }
        AgentTarget::NewWorktree { branch, base } => {
            let path = new_worktree_path(&main_workdir, &branch);
            if path.exists() {
                window.push_notification(
                    Notification::error(format!("{} already exists.", path.display()))
                        .title("New worktree"),
                    cx,
                );
                return;
            }
            let label = format!("New worktree {branch}");
            rv.run_git_op_then(
                GitOp::undoable(label),
                move |ctx| {
                    git_core::branch::validate_branch_name(&ctx.repo, &branch)?;
                    let target = WorktreeTarget::NewBranch {
                        name: branch,
                        start: base,
                    };
                    Ok(git_core::worktree::add_worktree(&ctx.repo, &path, target)?)
                },
                move |rv, wt, window, cx| {
                    super::open_terminal_named(rv, wt.path, command, Some(name), window, cx)
                },
                window,
                cx,
            )
            .detach();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TestRepo;

    #[test]
    fn worktree_path_is_next_to_the_repo() {
        assert_eq!(
            new_worktree_path(Path::new("/src/fuji"), "agent/fix bug"),
            PathBuf::from("/src/fuji-agent-fix-bug")
        );
    }

    #[test]
    fn choices_are_validated() {
        let profiles = super::super::profiles::default_profiles();
        let t = TestRepo::new();
        t.commit("init", &[("a.txt", "a")]);
        let wts = git_core::list_worktrees(t.path()).unwrap();
        let c = choice_from(&profiles, 0, &wts, Some(0), "", "").unwrap();
        assert_eq!(c.profile.name, "Claude Code");
        assert_eq!(c.target, AgentTarget::Existing(wts[0].path.clone()));
        assert!(choice_from(&profiles, 0, &wts, None, "  ", "main").is_err());
        assert!(choice_from(&profiles, 9, &wts, None, "x", "main").is_err());
        let c = choice_from(&profiles, 1, &wts, None, " agent/x ", " ").unwrap();
        assert_eq!(
            c.target,
            AgentTarget::NewWorktree {
                branch: "agent/x".into(),
                base: None
            }
        );
    }

    #[test]
    fn new_worktree_for_an_agent_is_created_from_base() {
        let t = TestRepo::new();
        t.commit("init", &[("a.txt", "a")]);
        let main = git_core::list_worktrees(t.path()).unwrap()[0].path.clone();
        let path = new_worktree_path(&main, "agent/one");
        let wt = git_core::worktree::add_worktree(
            &t.repo,
            &path,
            WorktreeTarget::NewBranch {
                name: "agent/one".into(),
                start: Some("main".into()),
            },
        )
        .unwrap();
        assert_eq!(wt.branch.as_deref(), Some("agent/one"));
        let all = git_core::list_worktrees(t.path()).unwrap();
        assert_eq!(worktree_label(&all, &path.join("sub")), "agent/one");
        let _ = std::fs::remove_dir_all(&path);
    }
}
