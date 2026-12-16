//! Drag a branch (graph pill or sidebar row) and drop it on another branch
//! or on a commit row, like Adar / GitKraken.
//!
//! * Drag sources put a [`BranchDrag`] on the GPUI drag with
//!   `.on_drag(drag, drag::drag_chip)`; [`drag_chip`] also records the drag
//!   so every pane can highlight valid targets ([`active`] +
//!   [`is_valid_target`]).
//! * Drop targets call [`drop_on`] from their `on_drop::<BranchDrag>`
//!   listener. It resolves the possible actions in the background
//!   ([`resolve`]: `git_core::ops::drag_actions` for refs, plus a few
//!   actions of its own for bare commits) and opens a [`DropMenu`] at the
//!   pointer, which the pane renders with [`render_drop_menu`].
//! * Picking an entry runs it through `RepoView::run_git_op*` (undoable;
//!   conflicts show "Merge stopped with N conflicts" and select the working
//!   copy).
//!
//! "Interactive rebase…" is offered only once an interactive rebase view has
//! registered itself with [`register_interactive_rebase`].

use std::sync::OnceLock;

use git_core::ops::{DragAction, MergeMode};
use git_core::remote::PushOptions;
use git_core::{Oid, Repo};
use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::{ActiveTheme as _, WindowExt as _, h_flex};
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, DismissEvent, Entity, Focusable as _, Global,
    IntoElement, ParentElement as _, Pixels, Point, Render, SharedString, Styled as _,
    Subscription, Window, anchored, deferred, div, px,
};

use super::{Cx, Rv, merge_with_mode, run, run_outcome, short_rev};
use crate::dialogs;
use crate::repo_view::{GitOp, RepoView};

// ---------------------------------------------------------------------------
// What is dragged, and where it is dropped

/// A branch being dragged.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BranchDrag {
    /// Short name: `main`, or `origin/main` for a remote branch.
    pub name: String,
    /// A remote-tracking branch.
    pub remote: bool,
    /// The commit the branch points at, when known.
    pub tip: Option<Oid>,
}

impl BranchDrag {
    pub fn local(name: impl Into<String>, tip: Option<Oid>) -> Self {
        Self {
            name: name.into(),
            remote: false,
            tip,
        }
    }

    pub fn remote(name: impl Into<String>, tip: Option<Oid>) -> Self {
        Self {
            name: name.into(),
            remote: true,
            tip,
        }
    }

    /// `refs/heads/main` or `refs/remotes/origin/main`.
    pub fn full_ref(&self) -> String {
        full_ref(&self.name, self.remote)
    }
}

fn full_ref(name: &str, remote: bool) -> String {
    if remote {
        format!("refs/remotes/{name}")
    } else {
        format!("refs/heads/{name}")
    }
}

/// Where a branch was dropped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DropTarget {
    /// A branch pill or sidebar row.
    Branch { name: String, remote: bool },
    /// A commit row; `branches` / `remotes` are the branches pointing at it.
    Commit {
        oid: Oid,
        branches: Vec<String>,
        remotes: Vec<String>,
    },
}

impl DropTarget {
    /// `main`, `origin/main` or a short sha.
    pub fn label(&self) -> String {
        match self {
            DropTarget::Branch { name, .. } => name.clone(),
            DropTarget::Commit { oid, .. } => oid.short().to_string(),
        }
    }

    /// The refs (full names) to ask `drag_actions` about, local branches
    /// first, without the dragged branch itself.
    pub fn refs(&self, drag: &BranchDrag) -> Vec<String> {
        let source = drag.full_ref();
        let all: Vec<String> = match self {
            DropTarget::Branch { name, remote } => vec![full_ref(name, *remote)],
            DropTarget::Commit {
                branches, remotes, ..
            } => branches
                .iter()
                .map(|b| full_ref(b, false))
                .chain(
                    remotes
                        .iter()
                        .filter(|r| !r.ends_with("/HEAD"))
                        .map(|r| full_ref(r, true)),
                )
                .collect(),
        };
        all.into_iter().filter(|r| *r != source).collect()
    }
}

/// Cheap check used for highlighting while dragging (the real answer needs
/// git and comes from [`resolve`] on drop).
pub fn is_valid_target(drag: &BranchDrag, target: &DropTarget) -> bool {
    match target {
        DropTarget::Branch { name, remote } => !(name == &drag.name && *remote == drag.remote),
        DropTarget::Commit { oid, .. } => {
            drag.tip.as_ref() != Some(oid) || !target.refs(drag).is_empty()
        }
    }
}

/// What git says about dropping a branch on a bare commit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CommitFacts {
    /// The dragged branch is checked out here.
    pub source_is_current: bool,
    /// The dragged branch is checked out in another worktree.
    pub checked_out_elsewhere: bool,
    /// The commit is already in the dragged branch's history.
    pub commit_in_source: bool,
    /// The dragged branch's tip is in the commit's history (fast-forward).
    pub source_in_commit: bool,
    /// A merge / rebase / ... is in progress.
    pub busy: bool,
}

/// Actions for dropping `drag` on a commit no other branch points at.
pub fn commit_actions(drag: &BranchDrag, oid: &Oid, facts: CommitFacts) -> Vec<DragAction> {
    let mut out = Vec::new();
    if drag.remote || drag.tip.as_ref() == Some(oid) {
        return out;
    }
    let ff = facts.source_in_commit && !facts.commit_in_source;
    if facts.source_is_current {
        if facts.busy {
            return out;
        }
        if ff {
            out.push(DragAction::FastForward {
                branch: drag.name.clone(),
                to: oid.0.clone(),
                checked_out: true,
            });
        }
        if !facts.commit_in_source {
            out.push(DragAction::Rebase {
                source: drag.name.clone(),
                onto: oid.0.clone(),
            });
        }
    } else if ff && !facts.checked_out_elsewhere {
        out.push(DragAction::FastForward {
            branch: drag.name.clone(),
            to: oid.0.clone(),
            checked_out: false,
        });
    }
    out
}

fn is_ancestor(repo: &Repo, a: &str, b: &str) -> git_core::Result<bool> {
    let out = repo
        .read()
        .args(["merge-base", "--is-ancestor", a, b])
        .output()?;
    Ok(out.code == Some(0))
}

/// Everything dropping `drag` on `target` can do (blocking: call it on the
/// background executor). Empty when nothing applies.
pub fn resolve(
    repo: &Repo,
    drag: &BranchDrag,
    target: &DropTarget,
) -> git_core::Result<Vec<DragAction>> {
    let source = drag.full_ref();
    let mut actions: Vec<DragAction> = Vec::new();
    for r in target.refs(drag) {
        for a in git_core::ops::drag_actions(repo, &source, &r)? {
            if !actions.contains(&a) {
                actions.push(a);
            }
        }
    }
    let DropTarget::Commit { oid, .. } = target else {
        return Ok(actions);
    };
    if !actions.is_empty() || drag.remote {
        return Ok(actions);
    }
    let Some(tip) = repo.rev_parse(&source)? else {
        return Ok(actions);
    };
    let drag = BranchDrag {
        tip: Some(tip.clone()),
        ..drag.clone()
    };
    let current = repo.head_branch()?;
    let elsewhere = git_core::list_worktrees(&repo.workdir)
        .map(|wts| {
            wts.iter()
                .filter(|w| w.path != repo.workdir)
                .any(|w| w.branch.as_deref() == Some(drag.name.as_str()))
        })
        .unwrap_or(false);
    let facts = CommitFacts {
        source_is_current: current.as_deref() == Some(drag.name.as_str()),
        checked_out_elsewhere: elsewhere,
        commit_in_source: is_ancestor(repo, oid.as_str(), tip.as_str())?,
        source_in_commit: is_ancestor(repo, tip.as_str(), oid.as_str())?,
        busy: git_core::ops::operation_state(repo)?.is_some(),
    };
    Ok(commit_actions(&drag, oid, facts))
}

// ---------------------------------------------------------------------------
// The drop menu

/// Merge modes offered under "Merge X into Y".
pub const MERGE_MODES: [(MergeMode, &str); 4] = [
    (MergeMode::Default, "Merge (fast-forward when possible)"),
    (MergeMode::NoFf, "Always create a merge commit (--no-ff)"),
    (MergeMode::FfOnly, "Fast-forward only (--ff-only)"),
    (MergeMode::Squash, "Squash (stage the changes, no commit)"),
];

/// One line of the drop menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MenuEntry {
    /// Runs the action directly.
    Run { label: String, action: DragAction },
    /// A submenu with the [`MERGE_MODES`].
    Merge {
        label: String,
        source: String,
        target: String,
    },
    /// Hands over to the interactive rebase view.
    InteractiveRebase { label: String, onto: String },
}

#[cfg(test)]
impl MenuEntry {
    pub fn label(&self) -> &str {
        match self {
            MenuEntry::Run { label, .. }
            | MenuEntry::Merge { label, .. }
            | MenuEntry::InteractiveRebase { label, .. } => label,
        }
    }
}

/// Human label of an action ("Rebase feature onto main").
pub fn action_label(action: &DragAction) -> String {
    match action {
        DragAction::Merge { source, target } => {
            format!("Merge {} into {target}", short_rev(source))
        }
        DragAction::Rebase { source, onto } => {
            format!("Rebase {source} onto {}", short_rev(onto))
        }
        DragAction::FastForward { branch, to, .. } => {
            format!("Fast-forward {branch} to {}", short_rev(to))
        }
        DragAction::Push {
            source,
            remote,
            remote_branch,
            force,
        } => {
            if *force {
                format!("Force push {source} to {remote}/{remote_branch}…")
            } else {
                format!("Push {source} to {remote}/{remote_branch}")
            }
        }
    }
}

/// The drop menu for `actions`, in their order. `interactive`: an
/// interactive rebase view is available.
pub fn menu_entries(actions: &[DragAction], interactive: bool) -> Vec<MenuEntry> {
    let mut out = Vec::new();
    for a in actions {
        let label = action_label(a);
        match a {
            DragAction::Merge { source, target } => out.push(MenuEntry::Merge {
                label,
                source: source.clone(),
                target: target.clone(),
            }),
            DragAction::Rebase { source, onto } => {
                out.push(MenuEntry::Run {
                    label,
                    action: a.clone(),
                });
                if interactive {
                    out.push(MenuEntry::InteractiveRebase {
                        label: format!("Interactive rebase {source} onto {}…", short_rev(onto)),
                        onto: onto.clone(),
                    });
                }
            }
            _ => out.push(MenuEntry::Run {
                label,
                action: a.clone(),
            }),
        }
    }
    out
}

/// Title line of the drop menu.
pub fn menu_title(drag: &BranchDrag, target: &DropTarget) -> String {
    format!("Drop {} on {}", drag.name, target.label())
}

/// Opens the interactive rebase of the checked-out branch onto a revision.
pub type InteractiveRebaseFn = fn(&mut RepoView, String, &mut Window, &mut Context<RepoView>);

static INTERACTIVE_REBASE: OnceLock<InteractiveRebaseFn> = OnceLock::new();

/// Called once by the interactive rebase view so the drop menu offers
/// "Interactive rebase…".
#[allow(dead_code)] // registered by the interactive rebase view
pub fn register_interactive_rebase(f: InteractiveRebaseFn) {
    let _ = INTERACTIVE_REBASE.set(f);
}

fn interactive_rebase() -> Option<InteractiveRebaseFn> {
    INTERACTIVE_REBASE.get().copied()
}

/// Runs a drop action. `mode` only matters for merges.
pub fn run_action(rv: Rv, action: DragAction, mode: MergeMode, window: &mut Window, cx: Cx) {
    let label = action_label(&action);
    match action {
        DragAction::Merge { source, target } => {
            merge_with_mode(rv, source, target, mode, window, cx)
        }
        DragAction::Rebase { onto, .. } => run_outcome(
            rv,
            label,
            "Rebase",
            move |ctx| Ok(git_core::ops::rebase(&ctx.repo, &onto)?),
            window,
            cx,
        ),
        DragAction::FastForward {
            to,
            checked_out: true,
            ..
        } => run_outcome(
            rv,
            label,
            "Fast-forward",
            move |ctx| {
                let opts = git_core::ops::MergeOptions {
                    mode: MergeMode::FfOnly,
                    message: None,
                };
                Ok(git_core::ops::merge(&ctx.repo, &to, &opts)?)
            },
            window,
            cx,
        ),
        DragAction::FastForward {
            branch,
            to,
            checked_out: false,
        } => rv
            .run_git_op(
                GitOp::undoable(label),
                move |ctx| {
                    git_core::branch::fast_forward_branch(&ctx.repo, &branch, &to)?;
                    Ok(())
                },
                window,
                cx,
            )
            .detach(),
        DragAction::Push {
            source,
            remote,
            remote_branch,
            force,
        } => {
            if !force {
                push(rv, source, remote, remote_branch, false, window, cx);
                return;
            }
            let this = cx.entity().downgrade();
            dialogs::confirm(
                window,
                cx,
                format!("Force push {source} to {remote}/{remote_branch}?"),
                format!(
                    "{remote}/{remote_branch} has commits that are not in {source}. They are \
                     replaced on the remote (only if nobody pushed since the last fetch). \
                     This cannot be undone from here."
                ),
                "Force Push",
                true,
                move |window, cx| {
                    let (s, r, b) = (source.clone(), remote.clone(), remote_branch.clone());
                    run(&this, window, cx, move |rv, window, cx| {
                        push(rv, s, r, b, true, window, cx)
                    });
                },
            );
        }
    }
}

fn push(
    rv: Rv,
    source: String,
    remote: String,
    remote_branch: String,
    force: bool,
    window: &mut Window,
    cx: Cx,
) {
    let verb = if force { "Force push" } else { "Push" };
    rv.run_git_op(
        GitOp::new(format!("{verb} {source} to {remote}/{remote_branch}")),
        move |ctx| {
            let lease = if force {
                let tracking = format!("refs/remotes/{remote}/{remote_branch}");
                Some(ctx.repo.rev_parse(&tracking)?.ok_or_else(|| {
                    anyhow::anyhow!("{remote}/{remote_branch} is not known locally; fetch first")
                })?)
            } else {
                None
            };
            let has_upstream = ctx
                .repo
                .config_get(&format!("branch.{source}.remote"))?
                .is_some();
            let opts = PushOptions {
                remote: Some(remote),
                local_branch: Some(source),
                remote_branch: Some(remote_branch),
                set_upstream: !has_upstream,
                force_with_lease: lease,
                ..Default::default()
            };
            git_core::remote::push(&ctx.repo, &opts, &ctx.net, &mut ctx.progress_sink())?;
            Ok(())
        },
        window,
        cx,
    )
    .detach();
}

fn build_menu(
    repo: Entity<RepoView>,
    title: String,
    entries: Vec<MenuEntry>,
    window: &mut Window,
    cx: &mut App,
) -> Entity<PopupMenu> {
    PopupMenu::build(window, cx, move |mut menu, window, cx| {
        menu = menu.label(title).separator();
        for entry in entries {
            match entry {
                MenuEntry::Run { label, action } => {
                    let repo = repo.clone();
                    menu = menu.item(PopupMenuItem::new(label).on_click(move |_, window, cx| {
                        let action = action.clone();
                        repo.update(cx, |rv, cx| {
                            run_action(rv, action, MergeMode::Default, window, cx)
                        });
                    }));
                }
                MenuEntry::Merge {
                    label,
                    source,
                    target,
                } => {
                    let repo = repo.clone();
                    menu = menu.submenu(label, window, cx, move |mut sub, _, _| {
                        for (mode, text) in MERGE_MODES {
                            let (repo, s, t) = (repo.clone(), source.clone(), target.clone());
                            sub = sub.item(PopupMenuItem::new(text).on_click(
                                move |_, window, cx| {
                                    let (s, t) = (s.clone(), t.clone());
                                    repo.update(cx, |rv, cx| {
                                        merge_with_mode(rv, s, t, mode, window, cx)
                                    });
                                },
                            ));
                        }
                        sub
                    });
                }
                MenuEntry::InteractiveRebase { label, onto } => {
                    let repo = repo.clone();
                    menu = menu.item(PopupMenuItem::new(label).on_click(move |_, window, cx| {
                        if let Some(open) = interactive_rebase() {
                            let onto = onto.clone();
                            repo.update(cx, |rv, cx| open(rv, onto, window, cx));
                        }
                    }));
                }
            }
        }
        menu
    })
}

/// An open drop menu, owned by the pane the branch was dropped on.
pub struct DropMenu {
    position: Point<Pixels>,
    menu: Entity<PopupMenu>,
    _dismiss: Subscription,
}

/// The pane's open drop menu as a deferred overlay at the drop point.
pub fn render_drop_menu(menu: &Option<DropMenu>) -> Option<AnyElement> {
    menu.as_ref().map(|m| {
        deferred(
            anchored()
                .position(m.position)
                .snap_to_window_with_margin(px(8.))
                .child(m.menu.clone()),
        )
        .with_priority(gpui_kit::base::POPUP_PRIORITY)
        .into_any_element()
    })
}

/// Handles a drop of `drag` on `target` in pane `P`: resolves the actions
/// in the background, then opens the menu at the pointer in `slot(pane)`
/// (or explains that nothing applies).
pub fn drop_on<P: 'static>(
    repo: Entity<RepoView>,
    drag: BranchDrag,
    target: DropTarget,
    slot: fn(&mut P) -> &mut Option<DropMenu>,
    window: &mut Window,
    cx: &mut Context<P>,
) {
    end_drag(cx);
    if !is_valid_target(&drag, &target) {
        return;
    }
    let position = window.mouse_position();
    let git = repo.read(cx).repo().clone();
    let (d, t) = (drag.clone(), target.clone());
    let task = cx.background_spawn(async move { resolve(&git, &d, &t) });
    cx.spawn_in(window, async move |this, cx| {
        let result = task.await;
        this.update_in(cx, |this, window, cx| {
            let title = menu_title(&drag, &target);
            match result {
                Err(e) => {
                    window.push_notification(Notification::error(e.to_string()).title(title), cx)
                }
                Ok(actions) if actions.is_empty() => window.push_notification(
                    Notification::info(format!(
                        "Nothing to do when dropping {} on {}.",
                        drag.name,
                        target.label()
                    )),
                    cx,
                ),
                Ok(actions) => {
                    let entries = menu_entries(&actions, interactive_rebase().is_some());
                    let menu = build_menu(repo, title, entries, window, cx);
                    menu.focus_handle(cx).focus(window, cx);
                    let dismiss =
                        cx.subscribe_in(&menu, window, move |this, _, _: &DismissEvent, _, cx| {
                            *slot(this) = None;
                            cx.notify();
                        });
                    *slot(this) = Some(DropMenu {
                        position,
                        menu,
                        _dismiss: dismiss,
                    });
                    cx.notify();
                }
            }
        })
        .ok();
    })
    .detach();
}

// ---------------------------------------------------------------------------
// The drag itself

#[derive(Default)]
struct ActiveDrag(Option<BranchDrag>);

impl Global for ActiveDrag {}

/// The branch being dragged right now, if any.
pub fn active(cx: &App) -> Option<BranchDrag> {
    if !cx.has_active_drag() {
        return None;
    }
    cx.try_global::<ActiveDrag>().and_then(|d| d.0.clone())
}

fn end_drag(cx: &mut App) {
    cx.set_global(ActiveDrag(None));
}

/// The drag preview: a chip with the branch name.
pub struct DragChip {
    label: SharedString,
}

impl Render for DragChip {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        h_flex()
            .gap_1()
            .px_2()
            .py_0p5()
            .rounded(px(5.))
            .border_1()
            .border_color(theme.ring)
            .bg(theme.popover)
            .text_color(theme.popover_foreground)
            .text_xs()
            .shadow_md()
            .child(self.label.clone())
            .child(
                div()
                    .text_color(theme.muted_foreground)
                    .child("→ drop on a branch or commit"),
            )
    }
}

/// `on_drag` constructor for branch drag sources: records the drag and
/// returns the preview chip.
pub fn drag_chip(
    drag: &BranchDrag,
    _offset: Point<Pixels>,
    _window: &mut Window,
    cx: &mut App,
) -> Entity<DragChip> {
    cx.set_global(ActiveDrag(Some(drag.clone())));
    let glyph = if drag.remote { "☁" } else { "⎇" };
    let label: SharedString = format!("{glyph} {}", drag.name).into();
    cx.new(|_| DragChip { label })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TestRepo;

    fn oid(c: char) -> Oid {
        Oid(c.to_string().repeat(40))
    }

    #[test]
    fn target_refs_skip_the_source_and_remote_head() {
        let drag = BranchDrag::local("feature", None);
        let t = DropTarget::Commit {
            oid: oid('a'),
            branches: vec!["feature".into(), "main".into()],
            remotes: vec!["origin/HEAD".into(), "origin/main".into()],
        };
        assert_eq!(
            t.refs(&drag),
            vec!["refs/heads/main", "refs/remotes/origin/main"]
        );
        let t = DropTarget::Branch {
            name: "origin/feature".into(),
            remote: true,
        };
        assert_eq!(t.refs(&drag), vec!["refs/remotes/origin/feature"]);
        assert_eq!(t.label(), "origin/feature");
    }

    #[test]
    fn valid_targets() {
        let drag = BranchDrag::local("feature", Some(oid('f')));
        let same = DropTarget::Branch {
            name: "feature".into(),
            remote: false,
        };
        assert!(!is_valid_target(&drag, &same));
        // Same name, but the remote branch: a push target.
        let remote = DropTarget::Branch {
            name: "feature".into(),
            remote: true,
        };
        assert!(is_valid_target(&drag, &remote));
        let own_row = DropTarget::Commit {
            oid: oid('f'),
            branches: vec!["feature".into()],
            remotes: vec![],
        };
        assert!(!is_valid_target(&drag, &own_row));
        let shared_row = DropTarget::Commit {
            oid: oid('f'),
            branches: vec!["feature".into(), "main".into()],
            remotes: vec![],
        };
        assert!(is_valid_target(&drag, &shared_row));
        let other = DropTarget::Commit {
            oid: oid('c'),
            branches: vec![],
            remotes: vec![],
        };
        assert!(is_valid_target(&drag, &other));
    }

    #[test]
    fn commit_only_actions() {
        let drag = BranchDrag::local("feature", Some(oid('f')));
        let c = oid('c');
        // Checked out, commit elsewhere: rebase onto it.
        let facts = CommitFacts {
            source_is_current: true,
            ..Default::default()
        };
        assert_eq!(
            commit_actions(&drag, &c, facts),
            vec![DragAction::Rebase {
                source: "feature".into(),
                onto: c.0.clone()
            }]
        );
        // Checked out and behind the commit: fast-forward first, then rebase.
        let facts = CommitFacts {
            source_is_current: true,
            source_in_commit: true,
            ..Default::default()
        };
        let a = commit_actions(&drag, &c, facts);
        assert!(matches!(
            &a[0],
            DragAction::FastForward {
                checked_out: true,
                ..
            }
        ));
        assert_eq!(a.len(), 2);
        // Busy: nothing for the checked-out branch.
        let facts = CommitFacts {
            source_is_current: true,
            busy: true,
            ..Default::default()
        };
        assert!(commit_actions(&drag, &c, facts).is_empty());
        // Not checked out, behind: fast-forward the branch ref.
        let facts = CommitFacts {
            source_in_commit: true,
            ..Default::default()
        };
        assert_eq!(
            commit_actions(&drag, &c, facts),
            vec![DragAction::FastForward {
                branch: "feature".into(),
                to: c.0.clone(),
                checked_out: false
            }]
        );
        // ...unless another worktree has it.
        let facts = CommitFacts {
            source_in_commit: true,
            checked_out_elsewhere: true,
            ..Default::default()
        };
        assert!(commit_actions(&drag, &c, facts).is_empty());
        // Remote branches can't be moved.
        let r = BranchDrag::remote("origin/feature", None);
        let facts = CommitFacts {
            source_in_commit: true,
            ..Default::default()
        };
        assert!(commit_actions(&r, &c, facts).is_empty());
    }

    #[test]
    fn menu_building() {
        let actions = vec![
            DragAction::FastForward {
                branch: "main".into(),
                to: "feature".into(),
                checked_out: true,
            },
            DragAction::Merge {
                source: "feature".into(),
                target: "main".into(),
            },
            DragAction::Rebase {
                source: "feature".into(),
                onto: "c".repeat(40),
            },
            DragAction::Push {
                source: "feature".into(),
                remote: "origin".into(),
                remote_branch: "feature".into(),
                force: false,
            },
            DragAction::Push {
                source: "feature".into(),
                remote: "origin".into(),
                remote_branch: "main".into(),
                force: true,
            },
        ];
        let labels = |entries: &[MenuEntry]| {
            entries
                .iter()
                .map(|e| e.label().to_string())
                .collect::<Vec<_>>()
        };
        let plain = menu_entries(&actions, false);
        assert_eq!(
            labels(&plain),
            vec![
                "Fast-forward main to feature",
                "Merge feature into main",
                "Rebase feature onto ccccccc",
                "Push feature to origin/feature",
                "Force push feature to origin/main…",
            ]
        );
        assert!(matches!(&plain[1], MenuEntry::Merge { source, target, .. }
            if source == "feature" && target == "main"));
        let with_i = menu_entries(&actions, true);
        assert_eq!(with_i.len(), plain.len() + 1);
        assert_eq!(
            with_i[3],
            MenuEntry::InteractiveRebase {
                label: "Interactive rebase feature onto ccccccc…".into(),
                onto: "c".repeat(40),
            }
        );
        assert_eq!(MERGE_MODES[0].0, MergeMode::Default);
        assert_eq!(MERGE_MODES.len(), 4);
        assert_eq!(
            menu_title(
                &BranchDrag::local("feature", None),
                &DropTarget::Branch {
                    name: "main".into(),
                    remote: false
                }
            ),
            "Drop feature on main"
        );
    }

    fn head(t: &TestRepo) -> Oid {
        Oid(t.git(&["rev-parse", "HEAD"]).trim().to_string())
    }

    /// main: base ← m1 (checked out); feature: base ← f1; old: base.
    fn repo() -> (TestRepo, Oid, Oid) {
        let t = TestRepo::new();
        t.commit("base", &[("a", "1")]);
        t.git(&["branch", "feature"]);
        t.git(&["branch", "old"]);
        t.commit("m1", &[("m", "1")]);
        let m1 = head(&t);
        t.git(&["switch", "-q", "feature"]);
        t.commit("f1", &[("f", "1")]);
        let f1 = head(&t);
        t.git(&["switch", "-q", "main"]);
        (t, m1, f1)
    }

    #[test]
    fn resolves_drops_with_git() {
        let (t, m1, f1) = repo();
        let feature = BranchDrag::local("feature", Some(f1.clone()));
        let on_main = DropTarget::Branch {
            name: "main".into(),
            remote: false,
        };
        assert_eq!(
            resolve(&t.repo, &feature, &on_main).unwrap(),
            vec![DragAction::Merge {
                source: "feature".into(),
                target: "main".into()
            }]
        );
        // main (checked out) onto feature: rebase.
        let main = BranchDrag::local("main", Some(m1.clone()));
        let on_feature = DropTarget::Branch {
            name: "feature".into(),
            remote: false,
        };
        assert_eq!(
            resolve(&t.repo, &main, &on_feature).unwrap(),
            vec![DragAction::Rebase {
                source: "main".into(),
                onto: "feature".into()
            }]
        );
        // A commit row carrying a branch resolves through that branch.
        let row = DropTarget::Commit {
            oid: f1.clone(),
            branches: vec!["feature".into()],
            remotes: vec![],
        };
        assert_eq!(
            resolve(&t.repo, &main, &row).unwrap(),
            resolve(&t.repo, &main, &on_feature).unwrap()
        );
        // "old" (not checked out, behind m1) onto the commit m1 as if no
        // branch pointed there: fast-forward the branch.
        let old = BranchDrag::local("old", None);
        let bare = DropTarget::Commit {
            oid: m1.clone(),
            branches: vec![],
            remotes: vec![],
        };
        assert_eq!(
            resolve(&t.repo, &old, &bare).unwrap(),
            vec![DragAction::FastForward {
                branch: "old".into(),
                to: m1.0.clone(),
                checked_out: false
            }]
        );
        // main onto the commit f1 (no branches): rebase onto the commit.
        let bare_f1 = DropTarget::Commit {
            oid: f1.clone(),
            branches: vec![],
            remotes: vec![],
        };
        assert_eq!(
            resolve(&t.repo, &main, &bare_f1).unwrap(),
            vec![DragAction::Rebase {
                source: "main".into(),
                onto: f1.0.clone()
            }]
        );
        // Dropping on itself: nothing.
        let self_drop = DropTarget::Branch {
            name: "feature".into(),
            remote: false,
        };
        assert!(resolve(&t.repo, &feature, &self_drop).unwrap().is_empty());
    }

    #[test]
    fn remote_drops_pull_and_push() {
        let (t, _m1, _f1) = repo();
        t.add_bare_origin();
        t.git(&["push", "-q", "origin", "main", "feature"]);
        // Local feature gains a commit: push it onto origin/feature.
        t.git(&["switch", "-q", "feature"]);
        t.commit("f2", &[("f", "2")]);
        t.git(&["switch", "-q", "main"]);
        let feature = BranchDrag::local("feature", None);
        let on_remote = DropTarget::Branch {
            name: "origin/feature".into(),
            remote: true,
        };
        assert_eq!(
            resolve(&t.repo, &feature, &on_remote).unwrap(),
            vec![DragAction::Push {
                source: "feature".into(),
                remote: "origin".into(),
                remote_branch: "feature".into(),
                force: false
            }]
        );
        // main moves back one commit locally: origin/main dropped on main
        // fast-forwards it (a pull without fetching).
        t.git(&["reset", "-q", "--hard", "HEAD~1"]);
        let origin_main = BranchDrag::remote("origin/main", None);
        let on_main = DropTarget::Branch {
            name: "main".into(),
            remote: false,
        };
        let a = resolve(&t.repo, &origin_main, &on_main).unwrap();
        assert_eq!(
            a.first(),
            Some(&DragAction::FastForward {
                branch: "main".into(),
                to: "origin/main".into(),
                checked_out: true
            })
        );
    }
}
