//! Rendering of the Containers pane. State is always glyph + word + colour
//! (blue running, grey stopped, gold paused, orange dead), never colour
//! alone.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, Context, Div, Hsla, InteractiveElement as _, IntoElement, ParentElement as _,
    Render, SharedString, StatefulInteractiveElement as _, Styled as _, Window, div, px,
};

use super::engine::{Container, Image, Op, State, Volume, Why, human_size};
use super::store::Scope;
use super::{ContainersPane, MissingRow, RuntimeState};
use crate::icons::IconName;
use crate::theme;

fn state_color(state: State, cx: &App) -> Hsla {
    match state {
        State::Running => theme::added(cx),
        State::Paused | State::Restarting => theme::modified(cx),
        State::Dead => theme::removed(cx),
        _ => theme::neutral(cx),
    }
}

/// "▶ Running" on a tinted pill.
fn state_pill(glyph: &str, word: &str, color: Hsla) -> Div {
    h_flex()
        .flex_none()
        .w(px(92.))
        .gap_1()
        .px_1p5()
        .rounded(theme::CHIP_RADIUS)
        .bg(color.opacity(0.14))
        .text_xs()
        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
        .text_color(color)
        .child(glyph.to_string())
        .child(word.to_string())
}

fn section(title: impl Into<SharedString>, cx: &App) -> Div {
    h_flex()
        .pt_4()
        .pb_1()
        .gap_2()
        .items_center()
        .text_xs()
        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
        .text_color(cx.theme().muted_foreground)
        .child(title.into().to_uppercase())
}

fn row(cx: &App) -> Div {
    h_flex()
        .w_full()
        .min_h(px(40.))
        .px_2()
        .py_1()
        .gap_3()
        .items_center()
        .rounded(px(6.))
        .hover(|s| s.bg(theme::surface_raised(cx)))
}

fn mono(text: impl Into<SharedString>, cx: &App) -> Div {
    div()
        .truncate()
        .font_family(cx.theme().mono_font_family.clone())
        .text_xs()
        .child(text.into())
}

impl ContainersPane {
    fn render_header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let runtime = match &self.runtime {
            RuntimeState::Found(rt) => Some(rt.display_name()),
            _ => None,
        };
        let ready = self.snapshot.is_some() && self.error.is_none();
        let owned = self.owned();
        let any_stopped = owned.iter().any(|(c, _, _)| !c.state.is_up());
        let any_running = owned.iter().any(|(c, _, _)| c.state.is_up());
        let auto = self.auto_start_on(cx);
        let scopes = crate::ui::shell_segment_track("containers-scope", cx).children(
            Scope::ALL.into_iter().map(|scope| {
                let label: SharedString = match (scope, &self.group) {
                    (Scope::Group, Some(g)) => format!("Group: {g}").into(),
                    _ => scope.label().into(),
                };
                let icon = match scope {
                    Scope::Worktree => IconName::FolderGit2,
                    Scope::Repository => IconName::GitFork,
                    Scope::Group => IconName::Layers,
                    Scope::All => IconName::Container,
                };
                let tip: SharedString = match scope {
                    Scope::Worktree => "Containers of this tab's worktree".into(),
                    Scope::Repository => "Containers of every worktree of this repository".into(),
                    Scope::Group if self.group.is_none() => {
                        "This tab isn't in a group, so this shows only this tab".into()
                    }
                    Scope::Group => "Containers of every tab in this tab's group".into(),
                    Scope::All => {
                        "Everything the runtime has, including containers no repository owns".into()
                    }
                };
                crate::ui::shell_segment(
                    SharedString::from(format!("scope-{}", scope.label())),
                    icon,
                    label,
                    scope == self.scope,
                    cx,
                )
                .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                .on_click(cx.listener(move |this, _, _, cx| this.set_scope(scope, cx)))
            }),
        );
        crate::ui::pane_header("Containers", cx)
            .when_some(runtime, |d, name| d.child(crate::ui::chip(name, cx)))
            .child(scopes)
            .child(div().flex_1())
            .when(self.loading_shown(), |d| {
                d.child(div().text_xs().text_color(muted).child("Reading…"))
            })
            .child(
                Checkbox::new("containers-auto-start")
                    .label("Start on open")
                    .checked(auto)
                    .tooltip("Start this worktree's stopped containers when its tab opens")
                    .on_click(cx.listener(|this, v: &bool, _, cx| this.set_auto_start(*v, cx))),
            )
            .child(
                Button::new("containers-start-all")
                    .small()
                    .outline()
                    .icon(IconName::Play)
                    .label("Start All")
                    .tooltip("Start every stopped container linked to a worktree in this view")
                    .disabled(!ready || !any_stopped)
                    .on_click(cx.listener(|this, _, _, cx| this.start_all(cx))),
            )
            .child(
                Button::new("containers-stop-all")
                    .small()
                    .outline()
                    .icon(IconName::Square)
                    .label("Stop All")
                    .tooltip("Stop every running container linked to a worktree in this view")
                    .disabled(!ready || !any_running)
                    .on_click(cx.listener(|this, _, _, cx| this.stop_all(cx))),
            )
            .child(
                Button::new("containers-refresh")
                    .small()
                    .ghost()
                    .icon(IconName::RotateCcw)
                    .tooltip("Read again")
                    .on_click(cx.listener(|this, _, _, cx| this.reload_roots(cx))),
            )
    }

    fn in_scope_owned(&self, roots: Option<&Vec<usize>>) -> bool {
        roots.is_some_and(|v| v.iter().any(|i| *i < self.in_scope))
    }

    fn loading_shown(&self) -> bool {
        self.snapshot.is_none() && matches!(self.runtime, RuntimeState::Unknown)
    }

    fn render_container(
        &self,
        ix: usize,
        c: &Container,
        why: Option<&Why>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        let busy = self.busy.contains(&c.id);
        let (glyph, word) = c.state.badge();
        let color = state_color(c.state, cx);
        let word = match (c.state, c.exit_code) {
            (State::Exited, Some(code)) if code != 0 => format!("Exit {code}"),
            _ => word.to_string(),
        };
        let health = c.health.as_deref().map(|h| match h {
            "healthy" => "✓ healthy".to_string(),
            "unhealthy" => "! unhealthy".to_string(),
            other => format!("… {other}"),
        });
        let mut detail = vec![c.image.clone()];
        if let (Some(p), Some(s)) = (c.compose_project(), c.compose_service()) {
            detail.push(format!("{p} › {s}"));
        }
        if let Some(why) = why {
            detail.push(why.label());
        }
        if let Some(h) = health {
            detail.push(h);
        }
        let id = c.id.clone();
        let name = c.name.clone();
        let up = c.state.is_up();
        let paused = c.state == State::Paused;
        let root = self.owners.containers.get(&c.id).map(|(i, _)| *i);
        let manual = matches!(why, Some(Why::Manual));
        let linked = why.is_some();
        let mut actions = h_flex().flex_none().gap_1().items_center();
        if up {
            actions = actions
                .child(
                    Button::new(("c-stop", ix))
                        .xsmall()
                        .outline()
                        .icon(IconName::Square)
                        .label("Stop")
                        .disabled(busy)
                        .on_click(cx.listener({
                            let id = id.clone();
                            let name = name.clone();
                            move |this, _, _, cx| {
                                this.run(Op::Stop(vec![name.clone()]), vec![id.clone()], cx)
                            }
                        })),
                )
                .child(
                    Button::new(("c-restart", ix))
                        .xsmall()
                        .ghost()
                        .icon(IconName::RotateCw)
                        .tooltip("Restart")
                        .disabled(busy)
                        .on_click(cx.listener({
                            let id = id.clone();
                            let name = name.clone();
                            move |this, _, _, cx| {
                                this.run(Op::Restart(vec![name.clone()]), vec![id.clone()], cx)
                            }
                        })),
                )
                .child(
                    Button::new(("c-pause", ix))
                        .xsmall()
                        .ghost()
                        .icon(if paused {
                            IconName::Play
                        } else {
                            IconName::Pause
                        })
                        .tooltip(if paused { "Resume" } else { "Pause" })
                        .disabled(busy)
                        .on_click(cx.listener({
                            let id = id.clone();
                            let name = name.clone();
                            move |this, _, _, cx| {
                                let op = if paused {
                                    Op::Unpause(vec![name.clone()])
                                } else {
                                    Op::Pause(vec![name.clone()])
                                };
                                this.run(op, vec![id.clone()], cx)
                            }
                        })),
                );
        } else {
            actions = actions.child(
                Button::new(("c-start", ix))
                    .xsmall()
                    .outline()
                    .icon(IconName::Play)
                    .label("Start")
                    .disabled(busy)
                    .on_click(cx.listener({
                        let id = id.clone();
                        let name = name.clone();
                        move |this, _, _, cx| {
                            this.run(Op::Start(vec![name.clone()]), vec![id.clone()], cx)
                        }
                    })),
            );
        }
        actions = actions
            .child(
                Button::new(("c-logs", ix))
                    .xsmall()
                    .ghost()
                    .icon(IconName::ScrollText)
                    .tooltip("Follow the logs in Fuji's terminal")
                    .on_click(cx.listener({
                        let name = name.clone();
                        move |this, _, window, cx| {
                            this.in_terminal(
                                root,
                                &format!("logs -f --tail 200 {name}"),
                                window,
                                cx,
                            )
                        }
                    })),
            )
            .when(up && !paused, |d| {
                d.child(
                    Button::new(("c-shell", ix))
                        .xsmall()
                        .ghost()
                        .icon(IconName::Terminal)
                        .tooltip("Open a shell inside the container in Fuji's terminal")
                        .on_click(cx.listener({
                            let name = name.clone();
                            move |this, _, window, cx| {
                                this.in_terminal(
                                    root,
                                    &format!(
                                        "exec -it {name} sh -c 'command -v bash >/dev/null && exec bash || exec sh'"
                                    ),
                                    window,
                                    cx,
                                )
                            }
                        })),
                )
            })
            .child(if linked {
                Button::new(("c-unlink", ix))
                    .xsmall()
                    .ghost()
                    .icon(IconName::Unlink)
                    .tooltip(if manual {
                        "Unlink from this worktree"
                    } else {
                        "Not part of this repository: stop listing it here"
                    })
                    .on_click(cx.listener({
                        let name = name.clone();
                        move |this, _, _, cx| this.unlink(name.clone(), cx)
                    }))
            } else {
                Button::new(("c-link", ix))
                    .xsmall()
                    .outline()
                    .icon(IconName::Link)
                    .label("Link Here")
                    .tooltip("Link this container to this tab's worktree")
                    .on_click(cx.listener({
                        let name = name.clone();
                        move |this, _, _, cx| this.link_here(name.clone(), cx)
                    }))
            })
            .child(
                Button::new(("c-remove", ix))
                    .xsmall()
                    .ghost()
                    .icon(IconName::Trash)
                    .tooltip("Remove the container…")
                    .disabled(busy)
                    .on_click(cx.listener({
                        let id = id.clone();
                        let name = name.clone();
                        let compose = c.compose_project().is_some();
                        move |this, _, window, cx| {
                            let message = if compose {
                                format!(
                                    "{name} will be stopped and deleted. Its volumes stay. \
                                     Compose can create it again (compose up)."
                                )
                            } else {
                                format!(
                                    "{name} will be stopped and deleted, with anything it wrote \
                                     outside its volumes and mounts. Its volumes stay."
                                )
                            };
                            this.confirm_remove(
                                Op::RemoveContainers(vec![name.clone()]),
                                id.clone(),
                                message,
                                window,
                                cx,
                            )
                        }
                    })),
            );
        let ports = h_flex()
            .gap_1()
            .children(c.ports.iter().take(3).enumerate().map(|(pi, p)| {
                let url = format!("http://localhost:{}", p.host);
                let tip: SharedString = format!("Open {url}").into();
                div()
                    .id(("c-port", ix * 16 + pi))
                    .px_1()
                    .rounded(theme::CHIP_RADIUS)
                    .border_1()
                    .border_color(theme::hairline(cx))
                    .text_xs()
                    .cursor_pointer()
                    .hover(|s| s.bg(theme::surface_raised(cx)))
                    .child(p.label())
                    .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                    .on_click(move |_, _, cx| cx.open_url(&url))
            }));
        row(cx)
            .child(state_pill(glyph, &word, color))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(gpui_kit::FontWeight::MEDIUM)
                                    .truncate()
                                    .child(c.name.clone()),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(muted)
                                    .child(c.short_id().to_string()),
                            )
                            .child(ports),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(muted)
                            .truncate()
                            .child(detail.join(" · ")),
                    ),
            )
            .when(busy, |d| {
                d.child(div().text_xs().text_color(muted).child("Working…"))
            })
            .child(actions)
            .into_any_element()
    }

    fn render_missing(&self, ix: usize, m: &MissingRow, cx: &mut Context<Self>) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        let s = &m.seen;
        let compose = match (&s.compose_project, &s.compose_dir) {
            (Some(p), Some(d)) => Some((p.clone(), d.clone(), s.compose_files.clone())),
            _ => None,
        };
        let mut detail = vec![
            s.image.clone(),
            format!("last seen {}", s.state.to_lowercase()),
        ];
        if let (Some(p), Some(svc)) = (&s.compose_project, &s.compose_service) {
            detail.insert(1, format!("{p} › {svc}"));
        }
        let name = s.name.clone();
        let busy = self.busy.contains(&name);
        row(cx)
            .child(state_pill("✕", "Removed", theme::neutral(cx)))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .text_sm()
                            .text_color(muted)
                            .truncate()
                            .child(s.name.clone()),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(muted)
                            .truncate()
                            .child(detail.join(" · ")),
                    ),
            )
            .child(
                h_flex()
                    .flex_none()
                    .gap_1()
                    .when_some(compose, |d, (project, dir, files)| {
                        let key = name.clone();
                        d.child(
                            Button::new(("m-up", ix))
                                .xsmall()
                                .outline()
                                .icon(IconName::Play)
                                .label("Compose Up")
                                .tooltip(format!(
                                    "Create and start {project} again from its compose files"
                                ))
                                .disabled(busy)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.run(
                                        Op::ComposeUp {
                                            project: project.clone(),
                                            dir: dir.clone(),
                                            files: files.clone(),
                                        },
                                        vec![key.clone()],
                                        cx,
                                    )
                                })),
                        )
                    })
                    .child(
                        Button::new(("m-forget", ix))
                            .xsmall()
                            .ghost()
                            .label("Forget")
                            .tooltip("Stop listing this removed container")
                            .on_click(
                                cx.listener(move |this, _, _, cx| this.forget(name.clone(), cx)),
                            ),
                    ),
            )
            .into_any_element()
    }

    fn owner_chips(&self, roots: Option<&Vec<usize>>, cx: &App) -> Div {
        let muted = cx.theme().muted_foreground;
        let names: Vec<String> = roots
            .map(|v| {
                v.iter()
                    .filter_map(|i| self.root_labels.get(*i).cloned())
                    .collect()
            })
            .unwrap_or_default();
        div()
            .flex_none()
            .max_w(px(220.))
            .truncate()
            .text_xs()
            .text_color(muted)
            .child(if names.is_empty() {
                "not linked".to_string()
            } else {
                names.join(", ")
            })
    }

    fn render_image(&self, ix: usize, img: &Image, cx: &mut Context<Self>) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        let used: Vec<&str> = self
            .snapshot
            .as_ref()
            .map(|s| {
                s.containers
                    .iter()
                    .filter(|c| c.image_id == img.id)
                    .map(|c| c.name.as_str())
                    .collect()
            })
            .unwrap_or_default();
        let id = img.id.clone();
        let label = img.display();
        let busy = self.busy.contains(&id);
        let in_use = !used.is_empty();
        row(cx)
            .child(Icon::new(IconName::Package).size(px(14.)).text_color(muted))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(mono(label.clone(), cx).text_sm())
                    .child(div().text_xs().text_color(muted).truncate().child(format!(
                        "{} · {}{}",
                        img.short_id(),
                        human_size(img.size),
                        if in_use {
                            format!(" · used by {}", used.join(", "))
                        } else {
                            " · unused".into()
                        }
                    ))),
            )
            .child(self.owner_chips(self.owners.images.get(&img.id), cx))
            .child(
                Button::new(("i-remove", ix))
                    .xsmall()
                    .ghost()
                    .icon(IconName::Trash)
                    .tooltip(if in_use {
                        "Remove the containers that use it first"
                    } else {
                        "Remove the image…"
                    })
                    .disabled(busy || in_use)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.confirm_remove(
                            Op::RemoveImage(id.clone()),
                            id.clone(),
                            format!(
                                "{label} will be deleted from this computer. It can be pulled or \
                                 built again."
                            ),
                            window,
                            cx,
                        )
                    })),
            )
            .into_any_element()
    }

    fn render_volume(&self, ix: usize, vol: &Volume, cx: &mut Context<Self>) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        let used: Vec<&str> = self
            .snapshot
            .as_ref()
            .map(|s| {
                s.containers
                    .iter()
                    .filter(|c| c.volume_names().any(|v| v == vol.name))
                    .map(|c| c.name.as_str())
                    .collect()
            })
            .unwrap_or_default();
        let name = vol.name.clone();
        let busy = self.busy.contains(&name);
        let in_use = !used.is_empty();
        row(cx)
            .child(
                Icon::new(IconName::HardDrive)
                    .size(px(14.))
                    .text_color(muted),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(mono(vol.name.clone(), cx).text_sm())
                    .child(div().text_xs().text_color(muted).truncate().child(format!(
                        "{}{}",
                        vol.driver,
                        if in_use {
                            format!(" · used by {}", used.join(", "))
                        } else {
                            " · unused".into()
                        }
                    ))),
            )
            .child(self.owner_chips(self.owners.volumes.get(&vol.name), cx))
            .child(
                Button::new(("v-remove", ix))
                    .xsmall()
                    .ghost()
                    .icon(IconName::Trash)
                    .tooltip(if in_use {
                        "Remove the containers that use it first"
                    } else {
                        "Remove the volume and its data…"
                    })
                    .disabled(busy || in_use)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.confirm_remove(
                            Op::RemoveVolume(name.clone()),
                            name.clone(),
                            format!(
                                "The volume {name} and all the data in it (a database, uploads…) \
                                 will be deleted. This can't be undone."
                            ),
                            window,
                            cx,
                        )
                    })),
            )
            .into_any_element()
    }

    fn render_body(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        match (&self.runtime, &self.error, &self.snapshot) {
            (RuntimeState::Missing, _, _) => {
                return crate::ui::empty_state(
                    IconName::Container,
                    "No container runtime found",
                    Some(
                        "Fuji looks for the docker command (Docker Desktop, OrbStack, Colima, \
                         Rancher Desktop) or podman. Install one, then press Read again."
                            .into(),
                    ),
                    cx,
                )
                .child(
                    Button::new("containers-retry")
                        .small()
                        .label("Read Again")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.runtime = RuntimeState::Unknown;
                            this.reload_roots(cx)
                        })),
                )
                .into_any_element();
            }
            (RuntimeState::Found(rt), Some(e), _) => {
                let title = format!("{} isn't answering", rt.display_name());
                let hint = format!(
                    "Start {} and press Read Again.\n{}",
                    rt.display_name(),
                    e.lines().next().unwrap_or_default()
                );
                return crate::ui::empty_state(IconName::Container, title, Some(hint.into()), cx)
                    .child(
                        Button::new("containers-retry")
                            .small()
                            .label("Read Again")
                            .on_click(cx.listener(|this, _, _, cx| this.reload_roots(cx))),
                    )
                    .into_any_element();
            }
            (_, _, None) => {
                return crate::ui::empty_state_plain(
                    IconName::Container,
                    "Reading containers…",
                    None,
                    cx,
                )
                .into_any_element();
            }
            _ => {}
        }
        let Some(snap) = self.snapshot.clone() else {
            return div().into_any_element();
        };
        let mut col = v_flex().w_full().px(theme::PAD_X).pb_4();
        let mut any = false;
        let mut ix = 0;
        let workdir_key = super::engine::norm(&self.workdir(cx).to_string_lossy());
        for (ri, label) in self
            .root_labels
            .clone()
            .into_iter()
            .enumerate()
            .take(self.in_scope)
        {
            let live: Vec<(&Container, &Why)> = snap
                .containers
                .iter()
                .filter_map(|c| match self.owners.containers.get(&c.id) {
                    Some((i, why)) if *i == ri => Some((c, why)),
                    _ => None,
                })
                .collect();
            let gone: Vec<MissingRow> = self
                .missing
                .iter()
                .filter(|m| m.root == ri)
                .cloned()
                .collect();
            if live.is_empty() && gone.is_empty() {
                continue;
            }
            any = true;
            let running = live.iter().filter(|(c, _)| c.state.is_up()).count();
            let this_tab = self.roots.get(ri).is_some_and(|r| r.key == workdir_key);
            let path = self
                .roots
                .get(ri)
                .map(|r| r.path.to_string_lossy().into_owned())
                .unwrap_or_default();
            col = col.child(
                section(label, cx)
                    .when(this_tab, |d| d.child(crate::ui::chip("this tab", cx)))
                    .child(
                        div()
                            .font_weight(gpui_kit::FontWeight::NORMAL)
                            .child(format!("{running} of {} running", live.len())),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_weight(gpui_kit::FontWeight::NORMAL)
                            .child(path),
                    ),
            );
            for (c, why) in live {
                col = col.child(self.render_container(ix, c, Some(why), cx));
                ix += 1;
            }
            for m in &gone {
                col = col.child(self.render_missing(ix, m, cx));
                ix += 1;
            }
        }
        if self.scope == Scope::All {
            let loose: Vec<&Container> = snap
                .containers
                .iter()
                .filter(|c| {
                    self.owners
                        .containers
                        .get(&c.id)
                        .is_none_or(|(i, _)| *i >= self.in_scope)
                })
                .collect();
            if !loose.is_empty() {
                any = true;
                col = col.child(section("Not linked to a worktree", cx));
                for c in loose {
                    col = col.child(self.render_container(ix, c, None, cx));
                    ix += 1;
                }
            }
        }
        if !any {
            let hint = match self.scope {
                Scope::All => "The runtime has no containers.".to_string(),
                _ => "Fuji links a container to a worktree when Compose started it there, it is \
                      a Dev Container of it, or it mounts a folder inside it (-v $PWD:/app). \
                      Others can be linked by hand from the All scope."
                    .to_string(),
            };
            col = col.child(div().h(px(260.)).child(crate::ui::empty_state(
                IconName::Container,
                "No containers here",
                Some(hint.into()),
                cx,
            )));
        }
        let all = self.scope == Scope::All;
        let images: Vec<&Image> = snap
            .images
            .iter()
            .filter(|i| all || self.in_scope_owned(self.owners.images.get(&i.id)))
            .collect();
        if !images.is_empty() {
            let total: u64 = images.iter().map(|i| i.size).sum();
            let shown = self.show_images;
            col = col.child(
                section(
                    format!("Images · {} · {}", images.len(), human_size(total)),
                    cx,
                )
                .child(
                    Button::new("containers-toggle-images")
                        .xsmall()
                        .ghost()
                        .label(if shown { "Hide" } else { "Show" })
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.show_images = !this.show_images;
                            cx.notify();
                        })),
                ),
            );
            if shown {
                for (i, img) in images.into_iter().enumerate() {
                    col = col.child(self.render_image(i, img, cx));
                }
            }
        }
        let volumes: Vec<&Volume> = snap
            .volumes
            .iter()
            .filter(|v| all || self.in_scope_owned(self.owners.volumes.get(&v.name)))
            .collect();
        if !volumes.is_empty() {
            let shown = self.show_volumes;
            col = col.child(
                section(format!("Volumes · {}", volumes.len()), cx).child(
                    Button::new("containers-toggle-volumes")
                        .xsmall()
                        .ghost()
                        .label(if shown { "Hide" } else { "Show" })
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.show_volumes = !this.show_volumes;
                            cx.notify();
                        })),
                ),
            );
            if shown {
                for (i, vol) in volumes.into_iter().enumerate() {
                    col = col.child(self.render_volume(i, vol, cx));
                }
            }
        }
        let _ = muted;
        div()
            .id("containers-scroll")
            .size_full()
            .overflow_y_scroll()
            .child(col)
            .into_any_element()
    }
}

impl Render for ContainersPane {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.roots.is_empty() && !self.loading_roots_started() {
            self.reload_roots(cx);
        }
        v_flex()
            .id("containers-pane")
            .key_context("ContainersPane")
            .track_focus(&self.focus_handle)
            .size_full()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(self.render_header(cx))
            .child(div().flex_1().min_h_0().child(self.render_body(cx)))
    }
}
