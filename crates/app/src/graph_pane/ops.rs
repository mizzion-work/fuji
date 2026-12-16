//! Context menus of the graph pane (commit rows, ref pills) and the git
//! writes behind them. Every write goes through `RepoView::run_git_op*`.

use std::path::PathBuf;

use git_core::Oid;
use git_core::branch::ResetMode;
use git_core::ops::MergeOptions;
use git_core::worktree::WorktreeTarget;
use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::{App, ClipboardItem, Context, Entity, WeakEntity, Window};

use super::rows::{Pill, PillKind};
use crate::dialogs::{self, Field};
use crate::repo_view::{GitOp, RepoView, push_branch};

type Rv<'a> = &'a mut RepoView;
type Cx<'a, 'b> = &'a mut Context<'b, RepoView>;

/// A commit row a menu acts on.
#[derive(Debug, Clone)]
pub struct CommitTarget {
    pub oid: Oid,
    pub subject: String,
    /// `Some(n)` for `stash@{n}`.
    pub stash: Option<usize>,
    /// Local branches pointing here (checkout shortcuts).
    pub branches: Vec<String>,
}

/// State of the repository a menu needs to enable items.
#[derive(Debug, Clone)]
pub struct RepoState {
    pub current: Option<String>,
    pub head: Option<Oid>,
    pub in_progress: bool,
}

impl RepoState {
    pub fn read(rv: &RepoView) -> Self {
        let m = rv.model();
        Self {
            current: m.current_branch().map(str::to_string),
            head: m.head_oid(),
            in_progress: m.op_state.is_some(),
        }
    }

    /// "main" or "HEAD" (detached) for labels.
    fn current_label(&self) -> String {
        self.current.clone().unwrap_or_else(|| "HEAD".into())
    }
}

/// Menu builder whose items get `&mut RepoView`.
struct Menu {
    menu: Option<PopupMenu>,
    repo: Entity<RepoView>,
}

impl Menu {
    fn new(menu: PopupMenu, repo: &Entity<RepoView>) -> Self {
        Self {
            menu: Some(menu),
            repo: repo.clone(),
        }
    }

    fn item(&mut self, label: impl Into<String>, f: impl Fn(Rv, &mut Window, Cx) + 'static) {
        self.item_enabled(label, true, f);
    }

    fn item_enabled(
        &mut self,
        label: impl Into<String>,
        enabled: bool,
        f: impl Fn(Rv, &mut Window, Cx) + 'static,
    ) {
        let repo = self.repo.clone();
        let item = PopupMenuItem::new(label.into())
            .disabled(!enabled)
            .on_click(move |_, window, cx| repo.update(cx, |rv, cx| f(rv, window, cx)));
        self.push(item);
    }

    fn copy(&mut self, label: impl Into<String>, text: String) {
        let item = PopupMenuItem::new(label.into()).on_click(move |_, _, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string(text.clone()))
        });
        self.push(item);
    }

    fn push(&mut self, item: PopupMenuItem) {
        self.menu = self.menu.take().map(|m| m.item(item));
    }

    fn separator(&mut self) {
        self.menu = self.menu.take().map(|m| m.separator());
    }

    fn map(&mut self, f: impl FnOnce(PopupMenu) -> PopupMenu) {
        self.menu = self.menu.take().map(f);
    }

    fn finish(mut self) -> PopupMenu {
        self.menu.take().unwrap_or_else(|| unreachable!())
    }
}

// ---------------------------------------------------------------------------
// Menus

/// Context menu of one commit (or stash) row.
pub fn commit_menu(
    repo: &Entity<RepoView>,
    target: CommitTarget,
    state: RepoState,
    menu: PopupMenu,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    let mut m = Menu::new(menu, repo);
    let short = target.oid.short().to_string();
    let cur = state.current_label();
    let busy = state.in_progress;
    let is_head = state.head.as_ref() == Some(&target.oid);

    if let Some(index) = target.stash {
        m.item_enabled("Apply Stash", !busy, move |rv, w, cx| {
            stash_apply(rv, index, false, w, cx)
        });
        m.item_enabled("Pop Stash", !busy, move |rv, w, cx| {
            stash_apply(rv, index, true, w, cx)
        });
        let subject = target.subject.clone();
        m.item("Drop Stash…", move |rv, w, cx| {
            stash_drop(rv, index, subject.clone(), w, cx)
        });
        m.separator();
        m.copy("Copy SHA", target.oid.0.clone());
        m.copy("Copy Message", target.subject.clone());
        return m.finish();
    }

    for b in target
        .branches
        .iter()
        .filter(|b| state.current.as_ref() != Some(*b))
    {
        let b = b.clone();
        m.item_enabled(format!("Checkout {b}"), !busy, move |rv, w, cx| {
            checkout_branch(rv, b.clone(), w, cx)
        });
    }
    let oid = target.oid.clone();
    m.item_enabled(
        format!("Checkout {short} (detached HEAD)"),
        !busy,
        move |rv, w, cx| checkout_detached(rv, oid.clone(), w, cx),
    );
    let oid = target.oid.clone();
    m.item("Create Branch Here…", move |rv, w, cx| {
        create_branch(rv, oid.clone(), w, cx)
    });
    let oid = target.oid.clone();
    m.item("Create Tag Here…", move |rv, w, cx| {
        create_tag(rv, oid.clone(), w, cx)
    });
    let oid = target.oid.clone();
    m.item("Create Worktree Here…", move |rv, w, cx| {
        create_worktree(rv, oid.clone(), w, cx)
    });
    m.separator();

    let oid = target.oid.clone();
    m.item_enabled(
        format!("Cherry-pick onto {cur}"),
        !busy && !is_head,
        move |rv, w, cx| cherry_pick(rv, vec![oid.clone()], w, cx),
    );
    let oid = target.oid.clone();
    m.item_enabled(format!("Revert {short}"), !busy, move |rv, w, cx| {
        revert(rv, vec![oid.clone()], w, cx)
    });
    if let Some(current) = state.current.clone() {
        let (oid, c) = (target.oid.clone(), current.clone());
        m.item_enabled(
            format!("Merge {short} into {current}"),
            !busy && !is_head,
            move |rv, w, cx| merge_into_current(rv, oid.0.clone(), c.clone(), w, cx),
        );
        let (oid, c) = (target.oid.clone(), current.clone());
        m.item_enabled(
            format!("Rebase {current} onto {short}"),
            !busy && !is_head,
            move |rv, w, cx| rebase_current_onto(rv, c.clone(), oid.0.clone(), w, cx),
        );
    }
    let oid = target.oid.clone();
    m.item_enabled("Interactive Rebase from Here…", !busy && !is_head, move |_, w, cx| {
        crate::rebase_view::open(cx.entity(), oid.clone(), w, cx)
    });
    {
        let repo = repo.clone();
        let oid = target.oid.clone();
        let label = format!("Reset {cur} to {short}");
        let enabled = !busy && !is_head;
        m.map(|menu| {
            if !enabled {
                return menu.item(PopupMenuItem::new(label).disabled(true));
            }
            menu.submenu(label, window, cx, move |sub, _, _| {
                let mut s = Menu::new(sub, &repo);
                for (name, mode) in [
                    ("Soft — keep index and files", ResetMode::Soft),
                    ("Mixed — keep files, reset index", ResetMode::Mixed),
                    ("Hard — discard all changes…", ResetMode::Hard),
                ] {
                    let oid = oid.clone();
                    s.item(name, move |rv, w, cx| reset(rv, oid.clone(), mode, w, cx));
                }
                s.finish()
            })
        });
    }
    m.separator();
    m.copy("Copy SHA", target.oid.0.clone());
    m.copy("Copy Short SHA", short);
    m.copy("Copy Subject", target.subject.clone());
    m.finish()
}

/// Context menu when several commits are selected. `targets` oldest first.
pub fn multi_menu(
    repo: &Entity<RepoView>,
    targets: Vec<CommitTarget>,
    state: RepoState,
    menu: PopupMenu,
) -> PopupMenu {
    let mut m = Menu::new(menu, repo);
    let n = targets.len();
    let oids: Vec<Oid> = targets
        .iter()
        .filter(|t| t.stash.is_none())
        .map(|t| t.oid.clone())
        .collect();
    let cur = state.current_label();
    let busy = state.in_progress || oids.is_empty();
    let o = oids.clone();
    m.item_enabled(
        format!("Cherry-pick {} commits onto {cur}", oids.len()),
        !busy,
        move |rv, w, cx| cherry_pick(rv, o.clone(), w, cx),
    );
    // Newest first, so later changes are undone before the ones they build on.
    let mut newest_first = oids.clone();
    newest_first.reverse();
    m.item_enabled(
        format!("Revert {} commits", oids.len()),
        !busy,
        move |rv, w, cx| revert(rv, newest_first.clone(), w, cx),
    );
    m.separator();
    let newest: Vec<&CommitTarget> = targets.iter().rev().collect();
    m.copy(
        format!("Copy {n} SHAs"),
        newest
            .iter()
            .map(|t| t.oid.0.as_str())
            .collect::<Vec<_>>()
            .join("\n"),
    );
    m.copy(
        format!("Copy {n} Subjects"),
        newest
            .iter()
            .map(|t| format!("{} {}", t.oid.short(), t.subject))
            .collect::<Vec<_>>()
            .join("\n"),
    );
    m.finish()
}

/// Context menu of a ref pill.
pub fn pill_menu(
    repo: &Entity<RepoView>,
    pill: Pill,
    oid: Oid,
    state: RepoState,
    menu: PopupMenu,
) -> PopupMenu {
    let mut m = Menu::new(menu, repo);
    let busy = state.in_progress;
    let name = pill.name.clone();
    match &pill.kind {
        PillKind::Branch { is_head, .. } => {
            if !is_head {
                let n = name.clone();
                m.item_enabled(format!("Checkout {name}"), !busy, move |rv, w, cx| {
                    checkout_branch(rv, n.clone(), w, cx)
                });
            }
            if let (Some(cur), false) = (state.current.clone(), *is_head) {
                let (n, c) = (name.clone(), cur.clone());
                m.item_enabled(
                    format!("Merge {name} into {cur}"),
                    !busy,
                    move |rv, w, cx| merge_into_current(rv, n.clone(), c.clone(), w, cx),
                );
                let (n, c) = (name.clone(), cur.clone());
                m.item_enabled(
                    format!("Rebase {cur} onto {name}"),
                    !busy,
                    move |rv, w, cx| rebase_current_onto(rv, c.clone(), n.clone(), w, cx),
                );
            }
            m.separator();
            let n = name.clone();
            m.item(format!("Push {name}"), move |rv, w, cx| {
                push_branch(rv, n.clone(), w, cx)
            });
            if !is_head {
                let n = name.clone();
                m.item(format!("Delete {name}…"), move |rv, w, cx| {
                    delete_branch(rv, n.clone(), w, cx)
                });
            }
        }
        PillKind::Remote => {
            let n = name.clone();
            m.item_enabled(format!("Checkout {name}"), !busy, move |rv, w, cx| {
                checkout_remote(rv, n.clone(), w, cx)
            });
            if let Some(cur) = state.current.clone() {
                let (n, c) = (name.clone(), cur.clone());
                m.item_enabled(
                    format!("Merge {name} into {cur}"),
                    !busy,
                    move |rv, w, cx| merge_into_current(rv, n.clone(), c.clone(), w, cx),
                );
                let (n, c) = (name.clone(), cur.clone());
                m.item_enabled(
                    format!("Rebase {cur} onto {name}"),
                    !busy,
                    move |rv, w, cx| rebase_current_onto(rv, c.clone(), n.clone(), w, cx),
                );
            }
        }
        PillKind::Tag => {
            let n = name.clone();
            m.item_enabled(
                format!("Checkout {name} (detached HEAD)"),
                !busy,
                move |rv, w, cx| checkout_detached(rv, Oid(n.clone()), w, cx),
            );
            let n = name.clone();
            m.item(format!("Delete Tag {name}…"), move |rv, w, cx| {
                delete_tag(rv, n.clone(), w, cx)
            });
        }
        PillKind::DetachedHead | PillKind::Stash => {
            let o = oid.clone();
            m.item("Create Branch Here…", move |rv, w, cx| {
                create_branch(rv, o.clone(), w, cx)
            });
        }
    }
    m.separator();
    m.copy("Copy Name", name);
    m.finish()
}

// ---------------------------------------------------------------------------
// Operations

fn weak(cx: &Context<RepoView>) -> WeakEntity<RepoView> {
    cx.entity().downgrade()
}

pub fn checkout_branch(rv: Rv, name: String, window: &mut Window, cx: Cx) {
    rv.run_git_op(
        GitOp::undoable(format!("Checkout {name}")),
        move |ctx| Ok(git_core::branch::checkout_branch(&ctx.repo, &name)?),
        window,
        cx,
    )
    .detach();
}

fn checkout_remote(rv: Rv, remote_branch: String, window: &mut Window, cx: Cx) {
    rv.run_git_op(
        GitOp::undoable(format!("Checkout {remote_branch}")),
        move |ctx| {
            git_core::branch::checkout_remote_branch(&ctx.repo, &remote_branch)?;
            Ok(())
        },
        window,
        cx,
    )
    .detach();
}

/// `rev` may be an oid or a tag name.
fn checkout_detached(rv: Rv, rev: Oid, window: &mut Window, cx: Cx) {
    let label = if rev.0.len() == 40 || rev.0.len() == 64 {
        rev.short().to_string()
    } else {
        rev.0.clone()
    };
    rv.run_git_op(
        GitOp::undoable(format!("Checkout {label} (detached)")),
        move |ctx| {
            Ok(git_core::branch::checkout_detached(
                &ctx.repo,
                rev.as_str(),
            )?)
        },
        window,
        cx,
    )
    .detach();
}

fn create_branch(_rv: Rv, at: Oid, window: &mut Window, cx: Cx) {
    let this = weak(cx);
    dialogs::prompt(
        window,
        cx,
        format!("New branch at {}", at.short()),
        vec![Field::new("Name").placeholder("feature/name")],
        "Create & Checkout",
        move |v, window, cx| {
            let (name, at) = (v[0].clone(), at.clone());
            if name.is_empty() {
                return;
            }
            run(&this, window, cx, move |rv, window, cx| {
                rv.run_git_op(
                    GitOp::undoable(format!("Create branch {name}")),
                    move |ctx| {
                        git_core::branch::validate_branch_name(&ctx.repo, &name)?;
                        Ok(git_core::branch::create(
                            &ctx.repo,
                            &name,
                            Some(at.as_str()),
                            true,
                        )?)
                    },
                    window,
                    cx,
                )
                .detach();
            });
        },
    );
}

fn create_tag(_rv: Rv, at: Oid, window: &mut Window, cx: Cx) {
    let this = weak(cx);
    dialogs::prompt(
        window,
        cx,
        format!("New tag at {}", at.short()),
        vec![
            Field::new("Name").placeholder("v1.0.0"),
            Field::new("Message (optional, makes an annotated tag)"),
        ],
        "Create Tag",
        move |v, window, cx| {
            let (name, message, at) = (v[0].clone(), v[1].clone(), at.clone());
            if name.is_empty() {
                return;
            }
            run(&this, window, cx, move |rv, window, cx| {
                rv.run_git_op(
                    GitOp::undoable(format!("Create tag {name}")),
                    move |ctx| {
                        let msg = (!message.is_empty()).then_some(message.as_str());
                        Ok(git_core::branch::create_tag(
                            &ctx.repo,
                            &name,
                            at.as_str(),
                            msg,
                        )?)
                    },
                    window,
                    cx,
                )
                .detach();
            });
        },
    );
}

/// Folder for a new worktree: next to the main worktree, named after the
/// branch (`repo-feature-x`).
pub fn worktree_path(workdir: &std::path::Path, branch: &str) -> PathBuf {
    let base = workdir
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "repo".into());
    let hint: String = branch
        .chars()
        .map(|c| {
            if c == '/' || c.is_whitespace() {
                '-'
            } else {
                c
            }
        })
        .collect();
    workdir
        .parent()
        .unwrap_or(workdir)
        .join(format!("{base}-{hint}"))
}

fn create_worktree(rv: Rv, at: Oid, window: &mut Window, cx: Cx) {
    let this = weak(cx);
    let workdir = rv.repo().workdir.clone();
    dialogs::prompt(
        window,
        cx,
        format!("New worktree at {}", at.short()),
        vec![
            Field::new("New branch").placeholder("feature/name"),
            Field::new("Folder (empty: next to this repository)"),
        ],
        "Create Worktree",
        move |v, window, cx| {
            let (name, at) = (v[0].clone(), at.clone());
            if name.is_empty() {
                return;
            }
            let path = if v[1].is_empty() {
                worktree_path(&workdir, &name)
            } else {
                PathBuf::from(&v[1])
            };
            run(&this, window, cx, move |rv, window, cx| {
                rv.run_git_op_then(
                    GitOp::new(format!("Create worktree {name}")),
                    move |ctx| {
                        git_core::branch::validate_branch_name(&ctx.repo, &name)?;
                        let target = WorktreeTarget::NewBranch {
                            name,
                            start: Some(at.0),
                        };
                        Ok(git_core::worktree::add_worktree(&ctx.repo, &path, target)?)
                    },
                    |rv, wt, _, cx| rv.open_repository(wt.path, cx),
                    window,
                    cx,
                )
                .detach();
            });
        },
    );
}

fn cherry_pick(rv: Rv, oids: Vec<Oid>, window: &mut Window, cx: Cx) {
    let label = match oids.as_slice() {
        [one] => format!("Cherry-pick {}", one.short()),
        many => format!("Cherry-pick {} commits", many.len()),
    };
    rv.run_git_op_outcome(
        GitOp::undoable(label),
        move |ctx| Ok(git_core::branch::cherry_pick(&ctx.repo, &oids)?),
        window,
        cx,
    )
    .detach();
}

fn revert(rv: Rv, oids: Vec<Oid>, window: &mut Window, cx: Cx) {
    let label = match oids.as_slice() {
        [one] => format!("Revert {}", one.short()),
        many => format!("Revert {} commits", many.len()),
    };
    rv.run_git_op_outcome(
        GitOp::undoable(label),
        move |ctx| Ok(git_core::branch::revert(&ctx.repo, &oids)?),
        window,
        cx,
    )
    .detach();
}

fn merge_into_current(rv: Rv, source: String, current: String, window: &mut Window, cx: Cx) {
    let shown = short_rev(&source);
    rv.run_git_op_outcome(
        GitOp::undoable(format!("Merge {shown} into {current}")),
        move |ctx| {
            Ok(git_core::ops::merge(
                &ctx.repo,
                &source,
                &MergeOptions::default(),
            )?)
        },
        window,
        cx,
    )
    .detach();
}

fn rebase_current_onto(rv: Rv, current: String, onto: String, window: &mut Window, cx: Cx) {
    let shown = short_rev(&onto);
    rv.run_git_op_outcome(
        GitOp::undoable(format!("Rebase {current} onto {shown}")),
        move |ctx| Ok(git_core::ops::rebase(&ctx.repo, &onto)?),
        window,
        cx,
    )
    .detach();
}

/// Full oids shortened for labels; names kept.
fn short_rev(rev: &str) -> &str {
    if rev.len() == 40 && rev.chars().all(|c| c.is_ascii_hexdigit()) {
        &rev[..7]
    } else {
        rev
    }
}

fn reset(rv: Rv, to: Oid, mode: ResetMode, window: &mut Window, cx: Cx) {
    let current = RepoState::read(rv).current_label();
    let label = format!(
        "Reset {current} to {} ({})",
        to.short(),
        match mode {
            ResetMode::Soft => "soft",
            ResetMode::Mixed => "mixed",
            ResetMode::Hard => "hard",
        }
    );
    let title = format!("{label}?");
    let go = move |rv: Rv, window: &mut Window, cx: Cx| {
        let to = to.clone();
        rv.run_git_op(
            GitOp::undoable(label.clone()),
            move |ctx| Ok(git_core::branch::reset(&ctx.repo, to.as_str(), mode)?),
            window,
            cx,
        )
        .detach();
    };
    if mode != ResetMode::Hard {
        go(rv, window, cx);
        return;
    }
    let this = weak(cx);
    dialogs::confirm(
        window,
        cx,
        title,
        "A hard reset discards every uncommitted change to tracked files. \
         The branch move can be undone with ⌘Z; discarded changes cannot.",
        "Reset Hard",
        true,
        move |window, cx| {
            let go = go.clone();
            run(&this, window, cx, move |rv, window, cx| go(rv, window, cx));
        },
    );
}

fn stash_apply(rv: Rv, index: usize, pop: bool, window: &mut Window, cx: Cx) {
    let verb = if pop { "Pop" } else { "Apply" };
    rv.run_git_op_outcome(
        GitOp::undoable(format!("{verb} stash@{{{index}}}")),
        move |ctx| {
            Ok(if pop {
                git_core::stash::pop(&ctx.repo, index)?
            } else {
                git_core::stash::apply(&ctx.repo, index)?
            })
        },
        window,
        cx,
    )
    .detach();
}

fn stash_drop(_rv: Rv, index: usize, message: String, window: &mut Window, cx: Cx) {
    let this = weak(cx);
    dialogs::confirm(
        window,
        cx,
        format!("Drop stash@{{{index}}}?"),
        format!("“{message}” is deleted. You can undo this with ⌘Z."),
        "Drop",
        true,
        move |window, cx| {
            run(&this, window, cx, move |rv, window, cx| {
                rv.run_git_op(
                    GitOp::undoable(format!("Drop stash@{{{index}}}")),
                    move |ctx| Ok(git_core::stash::drop(&ctx.repo, index)?),
                    window,
                    cx,
                )
                .detach();
            });
        },
    );
}

enum Deleted {
    Yes,
    NotMerged,
}

fn delete_branch(_rv: Rv, name: String, window: &mut Window, cx: Cx) {
    let this = weak(cx);
    dialogs::confirm(
        window,
        cx,
        format!("Delete branch {name}?"),
        "The branch is deleted locally. You can undo this with ⌘Z.",
        "Delete",
        true,
        move |window, cx| {
            let name = name.clone();
            let again = this.clone();
            run(&this, window, cx, move |rv, window, cx| {
                let n = name.clone();
                rv.run_git_op_then(
                    GitOp::undoable(format!("Delete branch {name}")),
                    move |ctx| match git_core::branch::delete(&ctx.repo, &n, false) {
                        Ok(()) => Ok(Deleted::Yes),
                        Err(e) if e.stderr().is_some_and(|s| s.contains("not fully merged")) => {
                            Ok(Deleted::NotMerged)
                        }
                        Err(e) => Err(e.into()),
                    },
                    move |_, result, window, cx| {
                        if let Deleted::NotMerged = result {
                            force_delete(again.clone(), name.clone(), window, cx);
                        }
                    },
                    window,
                    cx,
                )
                .detach();
            });
        },
    );
}

fn force_delete(this: WeakEntity<RepoView>, name: String, window: &mut Window, cx: &mut App) {
    dialogs::confirm(
        window,
        cx,
        format!("{name} is not fully merged"),
        "Its commits are not on any other branch. Delete it anyway? You can undo this with ⌘Z.",
        "Force Delete",
        true,
        move |window, cx| {
            let name = name.clone();
            run(&this, window, cx, move |rv, window, cx| {
                rv.run_git_op(
                    GitOp::undoable(format!("Delete branch {name}")),
                    move |ctx| Ok(git_core::branch::delete(&ctx.repo, &name, true)?),
                    window,
                    cx,
                )
                .detach();
            });
        },
    );
}

fn delete_tag(_rv: Rv, name: String, window: &mut Window, cx: Cx) {
    let this = weak(cx);
    dialogs::confirm(
        window,
        cx,
        format!("Delete tag {name}?"),
        "The tag is deleted locally (not on remotes). You can undo this with ⌘Z.",
        "Delete",
        true,
        move |window, cx| {
            let name = name.clone();
            run(&this, window, cx, move |rv, window, cx| {
                rv.run_git_op(
                    GitOp::undoable(format!("Delete tag {name}")),
                    move |ctx| Ok(git_core::branch::delete_tag(&ctx.repo, &name)?),
                    window,
                    cx,
                )
                .detach();
            });
        },
    );
}

/// Runs `f` on the repo view if it still exists (dialog callbacks).
fn run(
    this: &WeakEntity<RepoView>,
    window: &mut Window,
    cx: &mut App,
    f: impl FnOnce(Rv, &mut Window, Cx),
) {
    this.update(cx, |rv, cx| f(rv, window, cx)).ok();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn worktree_folder_sits_next_to_the_repo() {
        let p = worktree_path(Path::new("/src/fuji"), "feature/new ui");
        assert_eq!(p, Path::new("/src/fuji-feature-new-ui"));
    }

    #[test]
    fn short_revs_in_labels() {
        assert_eq!(short_rev(&"a".repeat(40)), "aaaaaaa");
        assert_eq!(short_rev("origin/main"), "origin/main");
    }
}
