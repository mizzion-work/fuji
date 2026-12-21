//! Sidebar actions: what double-click and the context menus do. Every write
//! goes through `RepoView::run_git_op*`.

use std::path::PathBuf;

use git_core::remote::{FetchOptions, PushOptions};
use git_core::worktree::WorktreeTarget;
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::component::notification::Notification;
use gpui_kit::{App, Context, Entity, Window};

use super::tree::{Row, RowKind, Section};
use crate::branch_ops::{
    Cx, Rv, checkout_branch as checkout, checkout_detached, checkout_remote, create_tag,
    delete_branch, delete_tag, merge_into_current, rebase_current_onto,
};
use crate::dialogs::{self, Field};
use crate::repo_view::{GitOp, RepoView, Selection, push_branch};

/// Double-click / Enter on a row.
pub fn activate(repo: &Entity<RepoView>, row: &Row, window: &mut Window, cx: &mut App) {
    let row = row.clone();
    repo.update(cx, |rv, cx| match &row.kind {
        RowKind::Branch {
            name,
            is_head: false,
            ..
        } => checkout(rv, name.clone(), window, cx),
        RowKind::RemoteBranch { short_name, .. } => {
            checkout_remote(rv, short_name.clone(), window, cx)
        }
        RowKind::Tag { name, .. } => checkout_detached(rv, name.clone(), window, cx),
        RowKind::Worktree {
            path,
            is_current: false,
            prunable: false,
            ..
        } => rv.open_repository(path.clone(), cx),
        RowKind::Submodule {
            path,
            initialized: true,
        } => {
            let full = rv.repo().workdir.join(path);
            rv.open_repository(full, cx)
        }
        _ => {}
    });
}

/// Single click on a leaf: select / reveal what it points at.
pub fn click(repo: &Entity<RepoView>, row: &Row, cx: &mut App) {
    let row = row.clone();
    repo.update(cx, |rv, cx| match &row.kind {
        RowKind::Stash { index, oid, .. } => {
            rv.select(
                Selection::Stash {
                    index: *index,
                    oid: oid.clone(),
                },
                cx,
            );
            cx.emit(crate::repo_view::RepoEvent::Reveal(oid.clone()));
        }
        _ => {
            if let Some(oid) = row.oid() {
                rv.reveal(oid.clone(), cx);
            }
        }
    });
}

/// Builds the context menu of a row.
pub fn context_menu(repo: &Entity<RepoView>, row: &Row, menu: PopupMenu, cx: &App) -> PopupMenu {
    let rv = repo.read(cx);
    let current = rv.model().current_branch().map(str::to_string);
    let in_progress = rv.model().op_state.is_some();
    let mut m = Menu {
        menu: Some(menu),
        repo: repo.clone(),
    };
    match row.kind.clone() {
        RowKind::Branch {
            name,
            is_head,
            upstream,
            ..
        } => {
            if !is_head {
                let n = name.clone();
                m.item("Checkout", move |rv, w, cx| checkout(rv, n.clone(), w, cx));
            }
            let n = name.clone();
            m.item("New Branch from Here…", move |rv, w, cx| {
                new_branch_from(rv, n.clone(), w, cx)
            });
            let n = name.clone();
            m.item("Rename…", move |rv, w, cx| {
                rename_branch(rv, n.clone(), w, cx)
            });
            if let (Some(cur), false) = (&current, is_head) {
                let (n, c) = (name.clone(), cur.clone());
                m.item_enabled(
                    format!("Merge into {cur}"),
                    !in_progress,
                    move |rv, w, cx| merge_into_current(rv, n.clone(), c.clone(), w, cx),
                );
                let (n, c) = (name.clone(), cur.clone());
                m.item_enabled(
                    format!("Rebase {cur} onto {name}"),
                    !in_progress,
                    move |rv, w, cx| rebase_current_onto(rv, c.clone(), n.clone(), w, cx),
                );
            }
            m.separator();
            let n = name.clone();
            m.item("Push", move |rv, w, cx| push_branch(rv, n.clone(), w, cx));
            if let Some(up) = upstream.clone() {
                let n = name.clone();
                let label = if is_head {
                    format!("Pull from {up}")
                } else {
                    format!("Fast-forward to {up}")
                };
                m.item(label, move |rv, w, cx| {
                    pull_branch(rv, n.clone(), is_head, w, cx)
                });
            }
            let n = name.clone();
            m.item("Set Upstream…", move |rv, w, cx| {
                set_upstream(rv, n.clone(), upstream.clone(), w, cx)
            });
            m.separator();
            let n = name.clone();
            m.item("Create Tag Here…", move |rv, w, cx| {
                create_tag(rv, n.clone(), w, cx)
            });
            let n = name.clone();
            m.item("Add Worktree for Branch…", move |rv, w, cx| {
                add_worktree(
                    rv,
                    Some(WorktreeTarget::ExistingBranch(n.clone())),
                    &n,
                    w,
                    cx,
                )
            });
            m.separator();
            let n = name.clone();
            m.item_enabled("Delete…", !is_head, move |rv, w, cx| {
                delete_branch(rv, n.clone(), w, cx)
            });
        }
        RowKind::RemoteBranch {
            remote,
            branch,
            short_name,
            ..
        } => {
            let s = short_name.clone();
            m.item("Checkout", move |rv, w, cx| {
                checkout_remote(rv, s.clone(), w, cx)
            });
            let s = short_name.clone();
            m.item("New Branch from Here…", move |rv, w, cx| {
                new_branch_from(rv, s.clone(), w, cx)
            });
            if let Some(cur) = &current {
                let (s, c) = (short_name.clone(), cur.clone());
                m.item_enabled(
                    format!("Merge into {cur}"),
                    !in_progress,
                    move |rv, w, cx| merge_into_current(rv, s.clone(), c.clone(), w, cx),
                );
                let (s, c) = (short_name.clone(), cur.clone());
                m.item_enabled(
                    format!("Rebase {cur} onto {short_name}"),
                    !in_progress,
                    move |rv, w, cx| rebase_current_onto(rv, c.clone(), s.clone(), w, cx),
                );
            }
            m.separator();
            let s = short_name.clone();
            m.item("Create Tag Here…", move |rv, w, cx| {
                create_tag(rv, s.clone(), w, cx)
            });
            m.separator();
            m.item("Delete from Remote…", move |rv, w, cx| {
                delete_remote_branch(rv, remote.clone(), branch.clone(), w, cx)
            });
        }
        RowKind::Tag { name, .. } => {
            let n = name.clone();
            m.item("Checkout (Detached)", move |rv, w, cx| {
                checkout_detached(rv, n.clone(), w, cx)
            });
            let n = name.clone();
            m.item("New Branch from Here…", move |rv, w, cx| {
                new_branch_from(rv, n.clone(), w, cx)
            });
            m.separator();
            let n = name.clone();
            m.item("Delete Tag…", move |rv, w, cx| {
                delete_tag(rv, n.clone(), w, cx)
            });
        }
        RowKind::Stash { index, message, .. } => {
            m.item("Apply", move |rv, w, cx| {
                stash_apply(rv, index, false, w, cx)
            });
            m.item("Pop", move |rv, w, cx| stash_apply(rv, index, true, w, cx));
            m.item("Branch from Stash…", move |rv, w, cx| {
                stash_branch(rv, index, w, cx)
            });
            m.separator();
            m.item("Drop…", move |rv, w, cx| {
                stash_drop(rv, index, message.clone(), w, cx)
            });
        }
        RowKind::Worktree {
            path,
            locked,
            is_current,
            is_main,
            prunable,
            ..
        } => {
            if !is_current && !prunable {
                let p = path.clone();
                m.item("Open in New Tab", move |rv, _, cx| {
                    rv.open_repository(p.clone(), cx)
                });
            }
            if !prunable {
                let p = path.clone();
                m.item("Open Terminal Here", move |rv, w, cx| {
                    crate::terminal::open_terminal_in(rv, p.clone(), None, w, cx)
                });
                let p = path.clone();
                m.item("Start Agent Here…", move |rv, w, cx| {
                    crate::terminal::start_agent_dialog(rv, Some(p.clone()), w, cx)
                });
            }
            let p = path.clone();
            if locked {
                m.item("Unlock", move |rv, w, cx| {
                    worktree_lock(rv, p.clone(), false, w, cx)
                });
            } else {
                m.item("Lock", move |rv, w, cx| {
                    worktree_lock(rv, p.clone(), true, w, cx)
                });
            }
            m.separator();
            let p = path.clone();
            m.item_enabled(
                "Remove…",
                !is_main && !is_current && !locked,
                move |rv, w, cx| worktree_remove(rv, p.clone(), w, cx),
            );
        }
        RowKind::Submodule { path, initialized } => {
            m.item_enabled("Open in New Tab", initialized, move |rv, _, cx| {
                let full = rv.repo().workdir.join(&path);
                rv.open_repository(full, cx)
            });
        }
        RowKind::Section { section, .. } => {
            m.item(section.create_label(), move |rv, w, cx| {
                create_in(section, rv, w, cx)
            });
            if section == Section::Remotes {
                m.separator();
                m.item("Fetch All", move |_, w, cx| {
                    w.dispatch_action(Box::new(crate::actions::Fetch), cx)
                });
            }
        }
        RowKind::Remote { .. } => {
            m.item("Fetch All", move |_, w, cx| {
                w.dispatch_action(Box::new(crate::actions::Fetch), cx)
            });
        }
        _ => {}
    }
    m.menu.take().unwrap_or_else(|| unreachable!())
}

/// Small helper so menu items get `&mut RepoView` directly.
struct Menu {
    menu: Option<PopupMenu>,
    repo: Entity<RepoView>,
}

impl Menu {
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
            .on_click(move |_, window, cx| {
                repo.update(cx, |rv, cx| f(rv, window, cx));
            });
        self.menu = self.menu.take().map(|m| m.item(item));
    }

    fn separator(&mut self) {
        self.menu = self.menu.take().map(|m| m.separator());
    }
}

// ---------------------------------------------------------------------------
// Operations

fn weak(cx: &Context<RepoView>) -> gpui_kit::WeakEntity<RepoView> {
    cx.entity().downgrade()
}

/// The create flow of a section: its header's "+" button, ⌘N in the
/// sidebar and the first item of the header's context menu.
pub fn create_in(section: Section, rv: Rv, window: &mut Window, cx: Cx) {
    match section {
        Section::Branches => new_branch_from(rv, "HEAD".into(), window, cx),
        Section::Remotes => add_remote(rv, window, cx),
        Section::Tags => create_tag(rv, "HEAD".into(), window, cx),
        Section::Stashes => stash_changes(rv, window, cx),
        Section::Worktrees => add_worktree(rv, None, "worktree", window, cx),
        Section::Submodules => add_submodule(rv, window, cx),
    }
}

/// Name suggested for a new remote: `origin` when there is none yet,
/// otherwise empty (the user picks, e.g. `upstream`).
pub fn suggested_remote_name(existing: &[&str]) -> &'static str {
    if existing.is_empty() { "origin" } else { "" }
}

/// `git remote add`, then fetch it so its branches show right away.
pub fn add_remote(rv: Rv, window: &mut Window, cx: Cx) {
    let this = weak(cx);
    let existing: Vec<&str> = rv
        .model()
        .refs
        .as_ref()
        .map(|r| r.remotes.iter().map(|r| r.name.as_str()).collect())
        .unwrap_or_default();
    let suggestion = suggested_remote_name(&existing);
    dialogs::prompt(
        window,
        cx,
        "Add Remote",
        vec![
            Field::new("Name")
                .initial(suggestion)
                .placeholder("upstream"),
            Field::new("URL").placeholder("git@github.com:owner/repo.git"),
        ],
        "Add & Fetch",
        move |v, window, cx| {
            let (name, url) = (v[0].clone(), v[1].clone());
            if name.is_empty() || url.is_empty() {
                return;
            }
            this.update(cx, |rv, cx| {
                rv.run_git_op(
                    GitOp::new(format!("Add remote {name}")),
                    move |ctx| {
                        git_core::remote::add_remote(&ctx.repo, &name, &url)?;
                        let opts = FetchOptions {
                            remote: Some(name),
                            ..Default::default()
                        };
                        git_core::remote::fetch(
                            &ctx.repo,
                            &opts,
                            &ctx.net,
                            &mut ctx.progress_sink(),
                        )?;
                        Ok(())
                    },
                    window,
                    cx,
                )
                .detach();
            })
            .ok();
        },
    );
}

/// Stashes every local change (untracked files too, like the toolbar's
/// Stash) with an optional message.
pub fn stash_changes(_rv: Rv, window: &mut Window, cx: Cx) {
    let this = weak(cx);
    dialogs::prompt(
        window,
        cx,
        "Stash Changes",
        vec![Field::new("Message (optional)").placeholder("WIP: what you were doing")],
        "Stash",
        move |v, window, cx| {
            let message = v[0].clone();
            this.update(cx, |rv, cx| {
                rv.run_git_op_then(
                    GitOp::undoable("Stash changes"),
                    move |ctx| {
                        let msg = (!message.is_empty()).then_some(message.as_str());
                        Ok(git_core::stash::save(&ctx.repo, msg, true, false, &[])?)
                    },
                    |_, oid, window, cx| {
                        if oid.is_none() {
                            window.push_notification(
                                Notification::info("There are no local changes to stash."),
                                cx,
                            );
                        }
                    },
                    window,
                    cx,
                )
                .detach();
            })
            .ok();
        },
    );
}

/// `git submodule add`: clones it and stages the gitlink and `.gitmodules`
/// (commit them like any other change).
pub fn add_submodule(_rv: Rv, window: &mut Window, cx: Cx) {
    let this = weak(cx);
    dialogs::prompt(
        window,
        cx,
        "Add Submodule",
        vec![
            Field::new("URL").placeholder("https://github.com/owner/repo.git"),
            Field::new("Path (empty: the repository name)").placeholder("libs/repo"),
        ],
        "Add Submodule",
        move |v, window, cx| {
            let (url, path) = (v[0].clone(), v[1].clone());
            if url.is_empty() {
                return;
            }
            this.update(cx, |rv, cx| {
                rv.run_git_op(
                    GitOp::new(format!("Add submodule {url}")),
                    move |ctx| {
                        git_core::remote::add_submodule(
                            &ctx.repo,
                            &url,
                            &path,
                            &ctx.net,
                            &mut ctx.progress_sink(),
                        )?;
                        Ok(())
                    },
                    window,
                    cx,
                )
                .detach();
            })
            .ok();
        },
    );
}

pub fn new_branch_from(_rv: Rv, start: String, window: &mut Window, cx: Cx) {
    let this = weak(cx);
    let suggestion = if start == "HEAD" {
        String::new()
    } else {
        format!("{}-copy", start.rsplit('/').next().unwrap_or(&start))
    };
    dialogs::prompt(
        window,
        cx,
        format!("New branch from {start}"),
        vec![
            Field::new("Name")
                .initial(suggestion)
                .placeholder("feature/name"),
        ],
        "Create & Checkout",
        move |v, window, cx| {
            let (name, start) = (v[0].clone(), start.clone());
            if name.is_empty() {
                return;
            }
            this.update(cx, |rv, cx| {
                rv.run_git_op(
                    GitOp::undoable(format!("Create branch {name}")),
                    move |ctx| {
                        git_core::branch::validate_branch_name(&ctx.repo, &name)?;
                        Ok(git_core::branch::create(
                            &ctx.repo,
                            &name,
                            Some(&start),
                            true,
                        )?)
                    },
                    window,
                    cx,
                )
                .detach();
            })
            .ok();
        },
    );
}

pub fn rename_branch(_rv: Rv, old: String, window: &mut Window, cx: Cx) {
    let this = weak(cx);
    dialogs::prompt(
        window,
        cx,
        format!("Rename {old}"),
        vec![Field::new("New name").initial(old.clone())],
        "Rename",
        move |v, window, cx| {
            let (new, old) = (v[0].clone(), old.clone());
            if new.is_empty() || new == old {
                return;
            }
            this.update(cx, |rv, cx| {
                rv.run_git_op(
                    GitOp::undoable(format!("Rename {old} to {new}")),
                    move |ctx| {
                        git_core::branch::validate_branch_name(&ctx.repo, &new)?;
                        Ok(git_core::branch::rename(&ctx.repo, &old, &new)?)
                    },
                    window,
                    cx,
                )
                .detach();
            })
            .ok();
        },
    );
}

/// Pull the checked-out branch, or fast-forward another one to its upstream
/// (fetching that remote first).
pub fn pull_branch(rv: Rv, name: String, is_head: bool, window: &mut Window, cx: Cx) {
    if is_head {
        window.dispatch_action(Box::new(crate::actions::Pull), cx);
        return;
    }
    let upstream = rv
        .model()
        .refs
        .as_ref()
        .and_then(|r| r.branches.iter().find(|b| b.name == name))
        .and_then(|b| b.upstream.clone());
    let Some(upstream) = upstream else { return };
    rv.run_git_op(
        GitOp::undoable(format!("Fast-forward {name} to {}", upstream.short_name)),
        move |ctx| {
            if let Some(remote) = &upstream.remote {
                let opts = FetchOptions {
                    remote: Some(remote.clone()),
                    ..Default::default()
                };
                git_core::remote::fetch(&ctx.repo, &opts, &ctx.net, &mut ctx.progress_sink())?;
            }
            git_core::branch::fast_forward_branch(&ctx.repo, &name, &upstream.full_name)?;
            Ok(())
        },
        window,
        cx,
    )
    .detach();
}

pub fn set_upstream(_rv: Rv, name: String, current: Option<String>, window: &mut Window, cx: Cx) {
    let this = weak(cx);
    let initial = current.unwrap_or_else(|| format!("origin/{name}"));
    dialogs::prompt(
        window,
        cx,
        format!("Upstream of {name}"),
        vec![
            Field::new("Remote branch")
                .initial(initial)
                .placeholder("origin/main"),
        ],
        "Set Upstream",
        move |v, window, cx| {
            let (up, name) = (v[0].clone(), name.clone());
            if up.is_empty() {
                return;
            }
            this.update(cx, |rv, cx| {
                rv.run_git_op(
                    GitOp::new(format!("Set upstream of {name} to {up}")),
                    move |ctx| Ok(git_core::branch::set_upstream(&ctx.repo, &name, &up)?),
                    window,
                    cx,
                )
                .detach();
            })
            .ok();
        },
    );
}

pub fn delete_remote_branch(_rv: Rv, remote: String, branch: String, window: &mut Window, cx: Cx) {
    let this = weak(cx);
    dialogs::confirm(
        window,
        cx,
        format!("Delete {remote}/{branch} from {remote}?"),
        "The branch is deleted on the remote server. This cannot be undone from here.",
        "Delete from Remote",
        true,
        move |window, cx| {
            let (remote, branch) = (remote.clone(), branch.clone());
            this.update(cx, |rv, cx| {
                rv.run_git_op(
                    GitOp::new(format!("Delete {remote}/{branch}")),
                    move |ctx| {
                        let opts = PushOptions {
                            remote: Some(remote),
                            remote_branch: Some(branch),
                            delete: true,
                            ..Default::default()
                        };
                        git_core::remote::push(
                            &ctx.repo,
                            &opts,
                            &ctx.net,
                            &mut ctx.progress_sink(),
                        )?;
                        Ok(())
                    },
                    window,
                    cx,
                )
                .detach();
            })
            .ok();
        },
    );
}

pub fn stash_apply(rv: Rv, index: usize, pop: bool, window: &mut Window, cx: Cx) {
    let label = if pop {
        format!("Pop stash@{{{index}}}")
    } else {
        format!("Apply stash@{{{index}}}")
    };
    rv.run_git_op_outcome(
        GitOp::undoable(label),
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

pub fn stash_drop(_rv: Rv, index: usize, message: String, window: &mut Window, cx: Cx) {
    let this = weak(cx);
    dialogs::confirm(
        window,
        cx,
        format!("Drop stash@{{{index}}}?"),
        crate::ui::keys(&format!(
            "“{message}” will be deleted. You can undo this with ⌘Z."
        )),
        "Drop",
        true,
        move |window, cx| {
            this.update(cx, |rv, cx| {
                rv.run_git_op(
                    GitOp::undoable(format!("Drop stash@{{{index}}}")),
                    move |ctx| Ok(git_core::stash::drop(&ctx.repo, index)?),
                    window,
                    cx,
                )
                .detach();
            })
            .ok();
        },
    );
}

pub fn stash_branch(_rv: Rv, index: usize, window: &mut Window, cx: Cx) {
    let this = weak(cx);
    dialogs::prompt(
        window,
        cx,
        format!("Branch from stash@{{{index}}}"),
        vec![Field::new("Branch name")],
        "Create Branch",
        move |v, window, cx| {
            let name = v[0].clone();
            if name.is_empty() {
                return;
            }
            this.update(cx, |rv, cx| {
                rv.run_git_op_outcome(
                    GitOp::undoable(format!("Branch {name} from stash")),
                    move |ctx| Ok(git_core::stash::stash_branch(&ctx.repo, index, &name)?),
                    window,
                    cx,
                )
                .detach();
            })
            .ok();
        },
    );
}

/// Default location for a new worktree: next to the main worktree.
pub fn default_worktree_path(workdir: &std::path::Path, hint: &str) -> PathBuf {
    let base = workdir
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "repo".into());
    let hint: String = hint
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

/// `target == None` asks for a new branch name too (empty = detached HEAD).
pub fn add_worktree(
    rv: Rv,
    target: Option<WorktreeTarget>,
    hint: &str,
    window: &mut Window,
    cx: Cx,
) {
    let this = weak(cx);
    let path = default_worktree_path(&rv.repo().workdir, hint);
    let mut fields = vec![Field::new("Folder").initial(path.display().to_string())];
    if target.is_none() {
        fields.push(Field::new("New branch (empty: detached at HEAD)").placeholder("feature/name"));
    }
    dialogs::prompt(
        window,
        cx,
        "Add Worktree",
        fields,
        "Add Worktree",
        move |v, window, cx| {
            let path = PathBuf::from(&v[0]);
            if v[0].is_empty() {
                return;
            }
            let target = match &target {
                Some(t) => t.clone(),
                None if v[1].is_empty() => WorktreeTarget::Detached("HEAD".into()),
                None => WorktreeTarget::NewBranch {
                    name: v[1].clone(),
                    start: None,
                },
            };
            this.update(cx, |rv, cx| {
                rv.run_git_op_then(
                    GitOp::new(format!("Add worktree {}", path.display())),
                    move |ctx| Ok(git_core::worktree::add_worktree(&ctx.repo, &path, target)?),
                    |rv, wt, window, cx| {
                        crate::run::after_worktree_created(rv, wt.path.clone(), window, cx);
                        rv.open_repository(wt.path, cx)
                    },
                    window,
                    cx,
                )
                .detach();
            })
            .ok();
        },
    );
}

pub fn worktree_remove(_rv: Rv, path: PathBuf, window: &mut Window, cx: Cx) {
    let this = weak(cx);
    dialogs::confirm(
        window,
        cx,
        "Remove worktree?",
        format!(
            "{} will be deleted from disk. Worktrees with uncommitted changes are refused.",
            path.display()
        ),
        "Remove",
        true,
        move |window, cx| {
            let path = path.clone();
            this.update(cx, |rv, cx| {
                rv.run_git_op(
                    GitOp::new(format!("Remove worktree {}", path.display())),
                    move |ctx| {
                        Ok(git_core::worktree::remove_worktree(
                            &ctx.repo, &path, false,
                        )?)
                    },
                    window,
                    cx,
                )
                .detach();
            })
            .ok();
        },
    );
}

pub fn worktree_lock(rv: Rv, path: PathBuf, lock: bool, window: &mut Window, cx: Cx) {
    let label = if lock {
        "Lock worktree"
    } else {
        "Unlock worktree"
    };
    rv.run_git_op(
        GitOp::new(label),
        move |ctx| {
            if lock {
                git_core::worktree::lock_worktree(&ctx.repo, &path, None)?;
            } else {
                git_core::worktree::unlock_worktree(&ctx.repo, &path)?;
            }
            Ok(())
        },
        window,
        cx,
    )
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn first_remote_is_origin() {
        assert_eq!(suggested_remote_name(&[]), "origin");
        assert_eq!(suggested_remote_name(&["origin"]), "");
    }

    #[test]
    fn worktree_path_is_a_sibling() {
        assert_eq!(
            default_worktree_path(Path::new("/src/fuji"), "feature/x y"),
            PathBuf::from("/src/fuji-feature-x-y")
        );
    }
}
