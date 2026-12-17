//! Git LFS panel (Repository ▸ Git LFS…): which files are LFS pointers and
//! whether their content is downloaded, fetch / pull, file locks with their
//! owners, and the tracked patterns in `.gitattributes`.
//!
//! Everything runs `git lfs` through `RepoView::run_git_op*` (background,
//! askpass for the network ones). Without git-lfs the panel still lists the
//! tracked patterns (read from `.gitattributes`) and says how to install it.
//! Status is always glyph + word + colour, never colour alone.

use std::collections::HashMap;
use std::ops::Range;

use git_core::lfs::{self, LfsFile, Lock, Overview, Track};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Sizable as _, WindowExt as _, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Div, Entity, Hsla, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, SharedString, StatefulInteractiveElement as _,
    Styled as _, Subscription, Task, UniformListScrollHandle, Window, div, px, relative,
    uniform_list,
};

use crate::actions::CommandEntry;
use crate::dialogs;
use crate::icons::IconName;
use crate::model::RefreshScope;
use crate::repo_view::{GitOp, RepoView};
use crate::theme;

gpui_kit::actions!(git_lfs, [OpenGitLfs]);

/// Palette entries owned by this module.
pub fn commands() -> Vec<CommandEntry> {
    vec![CommandEntry {
        category: "Repository",
        name: "Git LFS…",
        action: || Box::new(OpenGitLfs),
    }]
}

/// Registers this module's actions on the `RepoView` element.
pub fn bind_actions(el: Div, cx: &mut Context<RepoView>) -> Div {
    el.on_action(cx.listener(|_, _: &OpenGitLfs, window, cx| {
        open(cx.entity(), window, cx);
    }))
}

/// Opens the panel for `repo` as a sheet.
pub fn open(repo: Entity<RepoView>, window: &mut Window, cx: &mut App) {
    let view = cx.new(|cx| LfsView::new(repo, window, cx));
    window.open_sheet(cx, move |sheet, window, _| {
        let h = (window.viewport_size().height - px(110.)).max(px(240.));
        sheet
            .size(relative(0.8))
            .title("Git LFS")
            .child(div().h(h).w_full().child(view.clone()))
    });
}

enum Load<T> {
    Loading,
    Loaded(T),
    Failed(String),
}

pub struct LfsView {
    repo: Entity<RepoView>,
    overview: Load<Overview>,
    /// `None`: not asked (git-lfs missing or not an LFS repository).
    locks: Option<Load<Vec<Lock>>>,
    /// Write in progress ("Pulling…"): buttons are disabled meanwhile.
    busy: Option<SharedString>,
    pattern: Entity<InputState>,
    lockable: bool,
    scroll: UniformListScrollHandle,
    _task: Option<Task<()>>,
    _subs: Vec<Subscription>,
}

impl LfsView {
    fn new(repo: Entity<RepoView>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let pattern = cx.new(|cx| InputState::new(window, cx).placeholder("*.psd"));
        let subs =
            vec![
                cx.subscribe_in(&pattern, window, |this, _, ev: &InputEvent, window, cx| {
                    if matches!(ev, InputEvent::PressEnter { .. }) {
                        this.track(window, cx);
                    }
                }),
            ];
        let mut this = Self {
            repo,
            overview: Load::Loading,
            locks: None,
            busy: None,
            pattern,
            lockable: false,
            scroll: UniformListScrollHandle::new(),
            _task: None,
            _subs: subs,
        };
        this.reload(window, cx);
        this
    }

    /// Re-reads the overview (local only), then the locks (network).
    fn reload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let repo = self.repo.read(cx).repo().clone();
        self._task = Some(cx.spawn_in(window, async move |this, cx| {
            let result = cx
                .background_spawn(async move { lfs::overview(&repo) })
                .await;
            this.update_in(cx, |this, window, cx| {
                let ask_locks = matches!(&result, Ok(o) if o.version.is_some() && o.uses_lfs);
                this.overview = match result {
                    Ok(o) => Load::Loaded(o),
                    Err(e) => Load::Failed(e.to_string()),
                };
                if ask_locks {
                    this.load_locks(window, cx);
                } else {
                    this.locks = None;
                }
                cx.notify();
            })
            .ok();
        }));
    }

    fn load_locks(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.locks = Some(Load::Loading);
        let me = cx.entity().downgrade();
        self.repo.update(cx, |rv, cx| {
            rv.run_git_op_then(
                GitOp::new("Git LFS locks").refresh(RefreshScope::NONE),
                // A server without locking is not an error worth a popup.
                |ctx| Ok(lfs::locks(&ctx.repo, &ctx.net).map_err(|e| e.to_string())),
                move |_, result, _, cx| {
                    me.update(cx, |this, cx| {
                        this.locks = Some(match result {
                            Ok(l) => Load::Loaded(l),
                            Err(e) => Load::Failed(e),
                        });
                        cx.notify();
                    })
                    .ok();
                },
                window,
                cx,
            )
            .detach();
        });
        cx.notify();
    }

    /// Runs a write, then reloads the panel (also after a failure, whose
    /// message the operation shows as a notification).
    fn run<T, F>(
        &mut self,
        label: &str,
        refresh: RefreshScope,
        f: F,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) where
        T: Send + 'static,
        F: FnOnce(&crate::repo_view::OpContext) -> anyhow::Result<T> + Send + 'static,
    {
        if self.busy.is_some() {
            return;
        }
        self.busy = Some(format!("{label}…").into());
        let me = cx.entity().downgrade();
        let task = self.repo.update(cx, |rv, cx| {
            rv.run_git_op(GitOp::new(label).refresh(refresh), f, window, cx)
        });
        cx.spawn_in(window, async move |_, cx| {
            task.await;
            me.update_in(cx, |this, window, cx| {
                this.busy = None;
                this.reload(window, cx);
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn fetch(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.run(
            "Git LFS Fetch",
            RefreshScope::NONE,
            |ctx| {
                lfs::fetch(&ctx.repo, &ctx.net, &mut ctx.progress_sink())?;
                Ok(())
            },
            window,
            cx,
        );
    }

    /// Downloads and checks out `paths`, or everything when empty.
    fn pull(&mut self, paths: Vec<String>, window: &mut Window, cx: &mut Context<Self>) {
        let label = if paths.len() == 1 {
            "Git LFS Download"
        } else {
            "Git LFS Pull"
        };
        self.run(
            label,
            RefreshScope::STATUS,
            move |ctx| {
                lfs::pull(&ctx.repo, &ctx.net, &paths, &mut ctx.progress_sink())?;
                Ok(())
            },
            window,
            cx,
        );
    }

    fn set_up(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.run(
            "Set Up Git LFS",
            RefreshScope::NONE,
            |ctx| Ok(lfs::install_local(&ctx.repo)?),
            window,
            cx,
        );
    }

    fn track(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let pattern = self.pattern.read(cx).value().trim().to_string();
        if pattern.is_empty() {
            return;
        }
        let lockable = self.lockable;
        self.pattern.update(cx, |s, cx| s.set_value("", window, cx));
        self.run(
            &format!("Track {pattern}"),
            RefreshScope::STATUS,
            move |ctx| Ok(lfs::track(&ctx.repo, &pattern, lockable)?),
            window,
            cx,
        );
    }

    fn untrack(&mut self, pattern: String, window: &mut Window, cx: &mut Context<Self>) {
        self.run(
            &format!("Untrack {pattern}"),
            RefreshScope::STATUS,
            move |ctx| Ok(lfs::untrack(&ctx.repo, &pattern)?),
            window,
            cx,
        );
    }

    fn lock(&mut self, path: String, window: &mut Window, cx: &mut Context<Self>) {
        self.run(
            &format!("Lock {path}"),
            RefreshScope::NONE,
            move |ctx| Ok(lfs::lock(&ctx.repo, &ctx.net, &path)?),
            window,
            cx,
        );
    }

    fn unlock(&mut self, path: String, force: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.run(
            &format!("Unlock {path}"),
            RefreshScope::NONE,
            move |ctx| Ok(lfs::unlock(&ctx.repo, &ctx.net, &path, force)?),
            window,
            cx,
        );
    }

    /// Asks before removing someone else's lock.
    fn force_unlock(&mut self, lock: &Lock, window: &mut Window, cx: &mut Context<Self>) {
        let me = cx.entity().downgrade();
        let path = lock.path.clone();
        dialogs::confirm_dangerous(
            window,
            cx,
            "Remove Someone Else's Lock?",
            format!(
                "{} is locked by {}. Removing the lock lets others change it while they \
                 may still be working on it.",
                lock.path, lock.owner
            ),
            "Force Unlock",
            move |window, cx| {
                let path = path.clone();
                me.update(cx, |this, cx| this.unlock(path, true, window, cx))
                    .ok();
            },
        );
    }

    fn locks_by_path(&self) -> HashMap<String, Lock> {
        match &self.locks {
            Some(Load::Loaded(l)) => l.iter().map(|l| (l.path.clone(), l.clone())).collect(),
            _ => HashMap::new(),
        }
    }

    fn files(&self) -> &[LfsFile] {
        match &self.overview {
            Load::Loaded(Overview { files: Some(f), .. }) => f,
            _ => &[],
        }
    }

    fn can_lock(&self) -> bool {
        matches!(self.locks, Some(Load::Loaded(_)))
    }
}

// ---------------------------------------------------------------- rendering

/// "✓ Downloaded" / "↓ Pointer only": the content state of one file.
pub fn file_state(f: &LfsFile, cx: &App) -> (&'static str, &'static str, Hsla) {
    if f.downloaded {
        ("✓", "Downloaded", theme::accent(cx))
    } else {
        ("↓", "Pointer only", theme::modified(cx))
    }
}

/// "12.4 MB".
pub fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut v = bytes as f64;
    let mut u = 0;
    while v >= 1000. && u + 1 < UNITS.len() {
        v /= 1000.;
        u += 1;
    }
    if u == 0 {
        format!("{bytes} B")
    } else {
        format!("{v:.1} {}", UNITS[u])
    }
}

/// "Locked by Ann (you)" / "Locked by Bob".
pub fn lock_text(lock: &Lock) -> String {
    match lock.ours {
        Some(true) => format!("Locked by {} (you)", lock.owner),
        _ => format!("Locked by {}", lock.owner),
    }
}

fn section(title: impl Into<SharedString>, cx: &App) -> Div {
    div()
        .pt_3()
        .pb_1()
        .text_xs()
        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
        .text_color(cx.theme().muted_foreground)
        .child(title.into().to_uppercase())
}

fn note(text: impl Into<SharedString>, color: Hsla, cx: &App) -> Div {
    div()
        .px_3()
        .py_2()
        .rounded(px(6.))
        .border_1()
        .border_color(color.opacity(0.5))
        .bg(theme::surface_raised(cx))
        .text_sm()
        .child(text.into())
}

impl LfsView {
    fn header(&self, cx: &mut Context<Self>) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        let busy = self.busy.is_some();
        let Load::Loaded(o) = &self.overview else {
            let text = match &self.overview {
                Load::Failed(e) => e.clone(),
                _ => "Reading…".into(),
            };
            return div()
                .text_sm()
                .text_color(muted)
                .child(text)
                .into_any_element();
        };
        let installed = o.version.is_some();
        let status = match (&o.version, o.uses_lfs) {
            (Some(v), true) => format!("This repository uses Git LFS · git-lfs {v}"),
            (Some(v), false) => format!("This repository doesn't use Git LFS · git-lfs {v}"),
            (None, true) => "This repository uses Git LFS · git-lfs isn't installed".into(),
            (None, false) => "This repository doesn't use Git LFS".into(),
        };
        let mut col = v_flex().gap_2().child(
            h_flex()
                .gap_2()
                .items_center()
                .child(div().flex_1().min_w_0().text_sm().child(status))
                .when_some(self.busy.clone(), |d, b| {
                    d.child(div().text_xs().text_color(muted).child(b))
                })
                .child(
                    Button::new("lfs-refresh")
                        .small()
                        .ghost()
                        .icon(IconName::RotateCcw)
                        .tooltip("Read again")
                        .disabled(busy)
                        .on_click(cx.listener(|this, _, window, cx| this.reload(window, cx))),
                )
                .when(installed && o.uses_lfs, |d| {
                    d.child(
                        Button::new("lfs-fetch")
                            .small()
                            .outline()
                            .icon(IconName::CloudDownload)
                            .label("Fetch")
                            .tooltip("Download LFS content for the current branch without changing files")
                            .disabled(busy)
                            .on_click(cx.listener(|this, _, window, cx| this.fetch(window, cx))),
                    )
                    .child(
                        Button::new("lfs-pull")
                            .small()
                            .outline()
                            .icon(IconName::ArrowDownToLine)
                            .label("Pull")
                            .tooltip("Download LFS content and replace pointer files with it")
                            .disabled(busy)
                            .on_click(
                                cx.listener(|this, _, window, cx| this.pull(Vec::new(), window, cx)),
                            ),
                    )
                }),
        );
        if !installed {
            col = col.child(note(
                "git-lfs isn't installed, so LFS files stay as small pointer files. \
                 Install it with `brew install git-lfs`, then press Read again.",
                theme::modified(cx),
                cx,
            ));
        } else if o.uses_lfs && !o.filters_installed {
            col = col.child(
                note(
                    "Git LFS isn't set up for this repository, so checkouts and pulls \
                     leave pointer files.",
                    theme::modified(cx),
                    cx,
                )
                .child(
                    div().pt_2().child(
                        Button::new("lfs-install")
                            .small()
                            .label("Set Up in This Repository")
                            .tooltip("git lfs install --local")
                            .disabled(busy)
                            .on_click(cx.listener(|this, _, window, cx| this.set_up(window, cx))),
                    ),
                ),
            );
        }
        col.into_any_element()
    }

    fn tracked(&self, cx: &mut Context<Self>) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        let busy = self.busy.is_some();
        let (tracked, installed): (&[Track], bool) = match &self.overview {
            Load::Loaded(o) => (&o.tracked, o.version.is_some()),
            _ => (&[], false),
        };
        let mut col = v_flex().gap_1().child(section("Tracked patterns", cx));
        if tracked.is_empty() {
            col = col.child(div().text_sm().text_color(muted).child("None"));
        }
        for (i, t) in tracked.iter().enumerate() {
            let pattern = t.pattern.clone();
            col = col.child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .text_sm()
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .truncate()
                                    .font_family(cx.theme().mono_font_family.clone())
                                    .child(t.pattern.clone()),
                            )
                            .child(div().text_xs().text_color(muted).truncate().child(
                                if t.lockable {
                                    format!("{} · lockable", t.source)
                                } else {
                                    t.source.clone()
                                },
                            )),
                    )
                    .when(installed, |d| {
                        d.child(
                            Button::new(("lfs-untrack", i))
                                .xsmall()
                                .ghost()
                                .label("Untrack")
                                .tooltip("git lfs untrack: files already in LFS stay there")
                                .disabled(busy)
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.untrack(pattern.clone(), window, cx)
                                })),
                        )
                    }),
            );
        }
        if installed {
            col = col.child(
                v_flex()
                    .pt_2()
                    .gap_1p5()
                    .child(
                        h_flex()
                            .gap_2()
                            .child(div().flex_1().child(Input::new(&self.pattern).aria_label("Pattern to track").small()))
                            .child(
                                Button::new("lfs-track")
                                    .small()
                                    .label("Track")
                                    .tooltip("git lfs track: adds the pattern to .gitattributes")
                                    .disabled(busy)
                                    .on_click(
                                        cx.listener(|this, _, window, cx| this.track(window, cx)),
                                    ),
                            ),
                    )
                    .child(
                        Checkbox::new("lfs-lockable")
                            .label("Lockable (read-only until locked)")
                            .checked(self.lockable)
                            .on_click(cx.listener(|this, v: &bool, _, cx| {
                                this.lockable = *v;
                                cx.notify();
                            })),
                    ),
            );
        }
        col.into_any_element()
    }

    fn locks_list(&self, cx: &mut Context<Self>) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        let busy = self.busy.is_some();
        let mut col = v_flex().gap_1().child(section("Locks", cx));
        match &self.locks {
            None => {
                return col
                    .child(div().text_sm().text_color(muted).child("—"))
                    .into_any_element();
            }
            Some(Load::Loading) => {
                return col
                    .child(
                        div()
                            .text_sm()
                            .text_color(muted)
                            .child("Asking the server…"),
                    )
                    .into_any_element();
            }
            Some(Load::Failed(e)) => {
                return col
                    .child(
                        div()
                            .text_sm()
                            .text_color(muted)
                            .child(format!("Locks unavailable: {e}")),
                    )
                    .into_any_element();
            }
            Some(Load::Loaded(l)) if l.is_empty() => {
                col = col.child(div().text_sm().text_color(muted).child("No locked files"));
            }
            Some(Load::Loaded(l)) => {
                for (i, lock) in l.iter().enumerate() {
                    let ours = lock.ours == Some(true);
                    let path = lock.path.clone();
                    let theirs = lock.clone();
                    col = col.child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .text_sm()
                            .child(Icon::new(IconName::Lock).size(px(13.)).text_color(if ours {
                                theme::accent(cx)
                            } else {
                                muted
                            }))
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .child(div().truncate().child(lock.path.clone()))
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(muted)
                                            .truncate()
                                            .child(lock_text(lock)),
                                    ),
                            )
                            .child(if ours {
                                Button::new(("lfs-unlock", i))
                                    .xsmall()
                                    .ghost()
                                    .label("Unlock")
                                    .disabled(busy)
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.unlock(path.clone(), false, window, cx)
                                    }))
                            } else {
                                Button::new(("lfs-force-unlock", i))
                                    .xsmall()
                                    .ghost()
                                    .label("Force Unlock…")
                                    .disabled(busy)
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.force_unlock(&theirs, window, cx)
                                    }))
                            }),
                    );
                }
            }
        }
        col.child(
            div().pt_1().child(
                Button::new("lfs-reload-locks")
                    .xsmall()
                    .ghost()
                    .label("Refresh Locks")
                    .disabled(busy)
                    .on_click(cx.listener(|this, _, window, cx| this.load_locks(window, cx))),
            ),
        )
        .into_any_element()
    }

    fn file_row(
        &self,
        ix: usize,
        locks: &HashMap<String, Lock>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(f) = self.files().get(ix) else {
            return div().into_any_element();
        };
        let muted = cx.theme().muted_foreground;
        let busy = self.busy.is_some();
        let (mark, word, color) = file_state(f, cx);
        let lock = locks.get(&f.path);
        let path = f.path.clone();
        let tip = format!("{}\nLFS object {}", f.path, f.oid);
        h_flex()
            .id(("lfs-file", ix))
            .h(px(28.))
            .w_full()
            .px_2()
            .gap_2()
            .items_center()
            .text_sm()
            .hover(|s| s.bg(cx.theme().list_hover))
            .child(
                h_flex()
                    .w(px(112.))
                    .flex_none()
                    .gap_1()
                    .text_xs()
                    .text_color(color)
                    .child(div().w(px(10.)).child(mark))
                    .child(word),
            )
            .child(
                div()
                    .id(("lfs-path", ix))
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(f.path.clone())
                    .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx)),
            )
            .when_some(lock, |d, lock| {
                let ours = lock.ours == Some(true);
                d.child(
                    h_flex()
                        .flex_none()
                        .gap_1()
                        .items_center()
                        .text_xs()
                        .text_color(if ours { theme::accent(cx) } else { muted })
                        .child(Icon::new(IconName::Lock).size(px(12.)))
                        .child(lock_text(lock)),
                )
            })
            .child(
                div()
                    .w(px(72.))
                    .flex_none()
                    .text_xs()
                    .text_color(muted)
                    .text_right()
                    .child(f.size.map(human_size).unwrap_or_default()),
            )
            .child(
                h_flex()
                    .w(px(150.))
                    .flex_none()
                    .gap_1()
                    .justify_end()
                    .when(!f.downloaded, |d| {
                        let path = path.clone();
                        d.child(
                            Button::new(("lfs-download", ix))
                                .xsmall()
                                .ghost()
                                .label("Download")
                                .tooltip("git lfs pull --include this file")
                                .disabled(busy)
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.pull(vec![path.clone()], window, cx)
                                })),
                        )
                    })
                    .when(self.can_lock() && lock.is_none(), |d| {
                        let path = path.clone();
                        d.child(
                            Button::new(("lfs-lock", ix))
                                .xsmall()
                                .ghost()
                                .label("Lock")
                                .tooltip("Tell others you're editing this file")
                                .disabled(busy)
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.lock(path.clone(), window, cx)
                                })),
                        )
                    })
                    .when(lock.is_some_and(|l| l.ours == Some(true)), |d| {
                        let path = path.clone();
                        d.child(
                            Button::new(("lfs-file-unlock", ix))
                                .xsmall()
                                .ghost()
                                .label("Unlock")
                                .disabled(busy)
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.unlock(path.clone(), false, window, cx)
                                })),
                        )
                    }),
            )
            .into_any_element()
    }

    fn files_list(&self, cx: &mut Context<Self>) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        let files = self.files();
        let missing = files.iter().filter(|f| !f.downloaded).count();
        let summary = match &self.overview {
            Load::Loaded(Overview { files: None, .. }) => {
                "Install git-lfs to see which files are in LFS.".to_string()
            }
            Load::Loaded(_) if files.is_empty() => "No files in LFS".to_string(),
            Load::Loaded(_) => {
                let n = files.len();
                let s = if n == 1 { "" } else { "s" };
                if missing == 0 {
                    format!("{n} file{s} · ✓ all downloaded")
                } else {
                    format!("{n} file{s} · ↓ {missing} not downloaded (pointer only)")
                }
            }
            _ => String::new(),
        };
        let count = files.len();
        v_flex()
            .size_full()
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(section("Files", cx))
                    .child(div().pt_2().text_xs().text_color(muted).child(summary)),
            )
            .child(
                uniform_list(
                    "lfs-files",
                    count,
                    cx.processor(|this, range: Range<usize>, _, cx| {
                        let locks = this.locks_by_path();
                        range
                            .map(|ix| this.file_row(ix, &locks, cx))
                            .collect::<Vec<_>>()
                    }),
                )
                .flex_1()
                .track_scroll(&self.scroll),
            )
            .into_any_element()
    }
}

impl Render for LfsView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let hairline = theme::hairline(cx);
        v_flex().size_full().gap_2().child(self.header(cx)).child(
            h_flex()
                .flex_1()
                .min_h_0()
                .items_start()
                .gap_4()
                .child(
                    v_flex()
                        .id("lfs-side")
                        .w(px(300.))
                        .h_full()
                        .flex_none()
                        .pr_3()
                        .border_r_1()
                        .border_color(hairline)
                        .overflow_y_scroll()
                        .child(self.tracked(cx))
                        .child(self.locks_list(cx)),
                )
                .child(div().flex_1().min_w_0().h_full().child(self.files_list(cx))),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_read_naturally() {
        assert_eq!(human_size(0), "0 B");
        assert_eq!(human_size(999), "999 B");
        assert_eq!(human_size(1_500), "1.5 KB");
        assert_eq!(human_size(12_400_000), "12.4 MB");
    }

    #[test]
    fn lock_owner_text() {
        let mut l = Lock {
            id: "1".into(),
            path: "a.psd".into(),
            owner: "Ann".into(),
            locked_at: String::new(),
            ours: Some(true),
        };
        assert_eq!(lock_text(&l), "Locked by Ann (you)");
        l.ours = Some(false);
        assert_eq!(lock_text(&l), "Locked by Ann");
        l.ours = None;
        assert_eq!(lock_text(&l), "Locked by Ann");
    }
}
