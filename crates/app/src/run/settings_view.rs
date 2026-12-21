//! Settings ▸ Run: the run commands, setup step, files to copy and first
//! port of the repository in the front tab. Every change is saved at once
//! to `<common git dir>/fuji/run.json`.

use std::path::PathBuf;

use git_core::run_config::{self, RunCommand, RunConfig};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{ActiveTheme as _, Sizable as _, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, ElementId, Entity, IntoElement, ParentElement as _,
    Render, Styled as _, Subscription, Window, div, px,
};

use crate::icons::IconName;
use crate::settings::row;

/// Where the edited config belongs.
struct Repo {
    name: String,
    common_dir: PathBuf,
    main: PathBuf,
}

struct CommandRow {
    name: Entity<InputState>,
    command: Entity<InputState>,
}

pub struct RunSettings {
    repo: Option<Repo>,
    rows: Vec<CommandRow>,
    setup: Entity<InputState>,
    copy: Entity<InputState>,
    port: Entity<InputState>,
    error: Option<String>,
    subs: Vec<Subscription>,
}

fn field(window: &mut Window, cx: &mut App, placeholder: &str, value: &str) -> Entity<InputState> {
    let (placeholder, value) = (placeholder.to_string(), value.to_string());
    cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder(placeholder)
            .default_value(value)
    })
}

/// `a, b c` → `["a", "b", "c"]`.
pub fn split_list(text: &str) -> Vec<String> {
    text.split([',', ' ', '\n'])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

impl RunSettings {
    /// The editor for the repository whose worktree is `workdir` (none
    /// open: `None`).
    pub fn new(
        repo: Option<&git_core::Repo>,
        main: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let repo = repo.map(|r| {
            let main = main.unwrap_or_else(|| r.workdir.clone());
            Repo {
                name: main
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default(),
                common_dir: r.common_dir.clone(),
                main,
            }
        });
        let config = repo
            .as_ref()
            .map(|r| {
                cx.try_global::<super::RunConfigs>()
                    .and_then(|g| g.map.get(&r.common_dir).cloned())
                    .unwrap_or_else(|| run_config::load(&r.common_dir, &r.main))
            })
            .unwrap_or_default();
        let setup = field(window, cx, "e.g. npm install", &config.setup);
        let copy = field(window, cx, ".env*", &config.copy.join(", "));
        let port = field(window, cx, "3000", &config.port_start.to_string());
        let mut this = Self {
            repo,
            rows: Vec::new(),
            setup,
            copy,
            port,
            error: None,
            subs: Vec::new(),
        };
        for f in [this.setup.clone(), this.copy.clone(), this.port.clone()] {
            this.watch(&f, window, cx);
        }
        this.set_rows(&config.commands, window, cx);
        this
    }

    fn watch(&mut self, f: &Entity<InputState>, window: &mut Window, cx: &mut Context<Self>) {
        self.subs.push(
            cx.subscribe_in(f, window, |this, _, ev: &InputEvent, _, cx| {
                if matches!(ev, InputEvent::Change) {
                    this.save(cx);
                }
            }),
        );
    }

    fn set_rows(&mut self, commands: &[RunCommand], window: &mut Window, cx: &mut Context<Self>) {
        self.rows.clear();
        for c in commands {
            self.push_row(&c.name, &c.command, window, cx);
        }
    }

    fn push_row(&mut self, name: &str, command: &str, window: &mut Window, cx: &mut Context<Self>) {
        let name = field(window, cx, "name", name);
        let command = field(window, cx, "command, {port} for the port", command);
        self.watch(&name, window, cx);
        self.watch(&command, window, cx);
        self.rows.push(CommandRow { name, command });
    }

    /// The config the fields hold.
    fn collect(&self, cx: &App) -> RunConfig {
        let value = |f: &Entity<InputState>| f.read(cx).value().to_string();
        RunConfig {
            commands: self
                .rows
                .iter()
                .map(|r| RunCommand {
                    name: value(&r.name).trim().to_string(),
                    command: value(&r.command).trim().to_string(),
                })
                .collect(),
            setup: value(&self.setup).trim().to_string(),
            copy: split_list(&value(&self.copy)),
            port_start: value(&self.port)
                .trim()
                .parse()
                .unwrap_or(run_config::DEFAULT_PORT_START),
        }
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        let Some(repo) = &self.repo else {
            return;
        };
        let config = self.collect(cx);
        self.error = super::save(&repo.common_dir, config, cx).err();
        cx.notify();
    }

    fn add(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.push_row("", "", window, cx);
        self.save(cx);
    }

    fn remove(&mut self, ix: usize, cx: &mut Context<Self>) {
        if ix < self.rows.len() {
            self.rows.remove(ix);
            self.save(cx);
        }
    }

    /// Puts back what the project suggests (package.json, Cargo.toml…).
    fn detect(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(repo) = &self.repo else {
            return;
        };
        let found = run_config::detect(&repo.main);
        self.set_rows(&found.commands, window, cx);
        // Re-watch: set_rows made new fields; old subscriptions drop with
        // their entities.
        self.setup
            .update(cx, |s, cx| s.set_value(found.setup.clone(), window, cx));
        self.save(cx);
    }

    fn commands(&self, cx: &mut Context<Self>) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        let rows = self.rows.iter().enumerate().map(|(ix, r)| {
            h_flex()
                .gap_2()
                .items_center()
                .child(
                    div()
                        .w(px(90.))
                        .flex_none()
                        .child(Input::new(&r.name).aria_label("Command name").small()),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(Input::new(&r.command).aria_label("Command").small()),
                )
                .child(
                    Button::new(ElementId::NamedInteger("run-remove".into(), ix as u64))
                        .ghost()
                        .xsmall()
                        .icon(IconName::X)
                        .tooltip("Remove")
                        .on_click(cx.listener(move |this, _, _, cx| this.remove(ix, cx))),
                )
        });
        v_flex()
            .gap_1()
            .children(rows)
            .when_empty(self.rows.is_empty(), muted)
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new("run-add")
                            .small()
                            .icon(IconName::Plus)
                            .label("Add Command")
                            .on_click(cx.listener(|this, _, window, cx| this.add(window, cx))),
                    )
                    .child(
                        Button::new("run-detect")
                            .small()
                            .ghost()
                            .label("Detect from Project")
                            .tooltip("package.json scripts, Cargo or Go")
                            .on_click(cx.listener(|this, _, window, cx| this.detect(window, cx))),
                    ),
            )
            .into_any_element()
    }
}

/// "No commands" under an empty list.
trait WhenEmpty {
    fn when_empty(self, empty: bool, color: gpui_kit::Hsla) -> Self;
}

impl WhenEmpty for gpui_kit::Div {
    fn when_empty(self, empty: bool, color: gpui_kit::Hsla) -> Self {
        if empty {
            self.child(div().text_sm().text_color(color).child("No commands yet."))
        } else {
            self
        }
    }
}

impl Render for RunSettings {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let Some(repo) = &self.repo else {
            return v_flex()
                .py_3()
                .text_sm()
                .text_color(muted)
                .child("Open a repository to set its run commands.");
        };
        let intro = div().py_2().text_sm().text_color(muted).child(format!(
            "For {}: every worktree uses these. Commands run in a terminal tab \
             in the worktree, with PORT set to the worktree's own port (and \
             {{port}} replaced by it). Saved in .git/fuji/run.json.",
            repo.name
        ));
        let commands = self.commands(cx);
        let mut out = v_flex()
            .child(intro)
            .child(row(
                "Commands",
                "Run, Restart and Stop from the toolbar's Run menu or the board.",
                commands,
                cx,
            ))
            .child(row(
                "Setup",
                "Runs in each new worktree before its agent starts.",
                Input::new(&self.setup)
                    .aria_label("Setup command")
                    .small()
                    .into_any_element(),
                cx,
            ))
            .child(row(
                "Copy into new worktrees",
                "From the main worktree, when missing. * matches within a name.",
                Input::new(&self.copy)
                    .aria_label("Files to copy")
                    .small()
                    .into_any_element(),
                cx,
            ))
            .child(row(
                "First port",
                "Each worktree gets its own 10 ports from here.",
                div()
                    .w(px(120.))
                    .child(Input::new(&self.port).aria_label("First port").small())
                    .into_any_element(),
                cx,
            ));
        if let Some(e) = &self.error {
            out = out.child(
                div()
                    .py_2()
                    .text_sm()
                    .text_color(crate::theme::removed(cx))
                    .child(format!("Couldn't save: {e}")),
            );
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_split_on_commas_and_spaces() {
        assert_eq!(
            split_list(".env*, config/keys  x"),
            vec![".env*", "config/keys", "x"]
        );
        assert!(split_list(" , ").is_empty());
    }
}
