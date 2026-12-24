//! Fuji ▸ Settings… (⌘,): one window with a section list on the left —
//! General, Graph, Diff, Terminal, Integrations, Git. General also holds
//! Updates (channel, automatic checks, Check Now / Restart to Update).
//!
//! Every change applies at once: workspace settings go through the
//! workspace (state.json), view preferences through [`update_ui_prefs`]
//! (open panes observe them), terminal options through
//! [`update_terminal_config`] (terminal.json). The one exception is the Git
//! identity, which writes `~/.gitconfig` only when you press Save.

use std::rc::Rc;

use git_core::identity::{self, ConfigFile, Identity};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::searchable_list::{SearchableListItem, SearchableVec};
use gpui_kit::component::select::{Select, SelectEvent, SelectState};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, IndexPath, Selectable as _, Sizable as _,
    WindowExt as _, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, ElementId, Entity, InteractiveElement as _,
    IntoElement, ParentElement as _, PathPromptOptions, Render, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, WeakEntity, Window, div, px,
    TestSupportExt as _,
};

use crate::icons::IconName;
use crate::state::{
    COMMITS_PER_PAGE_CHOICES, ChangesSortPref, DateStylePref, DiffContextPref, DiffLayoutPref,
    EDITOR_PRESETS, MAX_FETCH_MINUTES, PaneStylePref, PixelStylePref, PullPref, TERMINAL_APPS, ThemePref,
    UiPrefsStore, ui_prefs, update_ui_prefs,
};
use crate::terminal::{
    CursorStylePref, FONT_SIZES, SCROLLBACK_CHOICES, TerminalConfigStore, terminal_config,
    update_terminal_config,
};
use crate::theme;
use gpui_kit::component::ThemeMode;
use crate::workspace::Workspace;

/// Parses the fetch interval field: whole minutes, 0 = off.
pub fn parse_minutes(text: &str) -> Option<u32> {
    let t = text.trim();
    let t = t.strip_suffix("min").unwrap_or(t).trim();
    t.parse::<u32>().ok().filter(|m| *m <= MAX_FETCH_MINUTES)
}

/// Human text for an interval.
pub fn interval_text(minutes: u32) -> String {
    match minutes {
        0 => "Off".into(),
        1 => "Every minute".into(),
        m => format!("Every {m} minutes"),
    }
}

/// "10,000" for menus.
fn thousands(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

fn font_size_label(size: f32) -> String {
    if size <= 0.0 {
        "Theme size".into()
    } else {
        format!("{size} pt")
    }
}

/// One entry of the Interface font / Code font menus. `family` is what the
/// preference stores; empty is the default.
#[derive(Debug, Clone, PartialEq)]
pub struct FontItem {
    label: SharedString,
    family: SharedString,
}

impl SearchableListItem for FontItem {
    type Value = SharedString;

    fn title(&self) -> SharedString {
        self.label.clone()
    }

    fn value(&self) -> &SharedString {
        &self.family
    }
}

/// "Default (Menlo)" first, then every installed family.
fn font_items(default_name: &str, families: &[String]) -> Vec<FontItem> {
    std::iter::once(FontItem {
        label: format!("Default ({default_name})").into(),
        family: SharedString::default(),
    })
    .chain(families.iter().map(|f| FontItem {
        label: f.clone().into(),
        family: f.clone().into(),
    }))
    .collect()
}

/// Row of `choice` in [`font_items`]: the default when it is empty or not
/// installed.
fn font_row(items: &[FontItem], choice: &str) -> usize {
    let choice = choice.trim();
    if choice.is_empty() {
        return 0;
    }
    items
        .iter()
        .position(|i| i.family.as_ref() == choice)
        .unwrap_or(0)
}

type FontSelect = Entity<SelectState<SearchableVec<FontItem>>>;

fn font_select(
    items: Vec<FontItem>,
    choice: &str,
    window: &mut Window,
    cx: &mut App,
) -> FontSelect {
    let row = font_row(&items, choice);
    cx.new(|cx| {
        SelectState::new(
            SearchableVec::new(items),
            Some(IndexPath::default().row(row)),
            window,
            cx,
        )
        .searchable(true)
    })
}

/// One page of the Settings window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Section {
    General,
    Graph,
    Diff,
    Terminal,
    Integrations,
    Git,
    Mobile,
    Run,
}

impl Section {
    pub const ALL: [Section; 8] = [
        Self::General,
        Self::Graph,
        Self::Diff,
        Self::Terminal,
        Self::Run,
        Self::Integrations,
        Self::Git,
        Self::Mobile,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::General => "General",
            Self::Graph => "Graph",
            Self::Diff => "Diff",
            Self::Terminal => "Terminal",
            Self::Integrations => "Integrations",
            Self::Git => "Git",
            Self::Mobile => "Mobile",
            Self::Run => "Run",
        }
    }

    fn icon(self) -> IconName {
        match self {
            Self::General => IconName::SlidersHorizontal,
            Self::Graph => IconName::GitGraph,
            Self::Diff => IconName::FileDiff,
            Self::Terminal => IconName::SquareTerminal,
            Self::Integrations => IconName::Blocks,
            Self::Git => IconName::GitBranch,
            Self::Mobile => IconName::Smartphone,
            Self::Run => IconName::Play,
        }
    }
}

/// Opens the Settings window for `workspace`. Safe to call from inside a
/// `Workspace` update (the action handler): it opens on the next effect
/// cycle, when the workspace can be read.
pub fn open(workspace: Entity<Workspace>, window: &mut Window, cx: &mut App) {
    window.defer(cx, move |window, cx| show(workspace, window, cx));
}

/// The section the next Settings window opens at.
struct NextSection(Section);

impl gpui_kit::Global for NextSection {}

/// Opens Settings at `section` (from anywhere: dispatches the usual
/// Settings action).
pub fn open_at(section: Section, window: &mut Window, cx: &mut App) {
    cx.set_global(NextSection(section));
    window.dispatch_action(Box::new(crate::actions::OpenSettings), cx);
}

fn show(workspace: Entity<Workspace>, window: &mut Window, cx: &mut App) {
    if window.has_active_dialog(cx) {
        return;
    }
    let view = cx.new(|cx| SettingsView::new(workspace.downgrade(), window, cx));
    window.open_dialog(cx, move |dialog, _window, _cx| {
        dialog
            .title("Settings")
            .w(px(860.))
            .child(view.clone())
            .footer(
                h_flex().w_full().justify_end().child(
                    Button::new("settings-done")
                        .primary()
                        .label("Done")
                        .on_click(|_, window, cx| window.close_dialog(cx)),
                ),
            )
    });
}

/// Where the Git identity form stands.
#[derive(Debug, Clone, PartialEq, Eq)]
enum IdentityState {
    Loading,
    /// What `~/.gitconfig` holds (the form is unchanged when it matches).
    Loaded(Identity),
    Saving,
    Saved(Identity),
    Failed(String),
}

pub struct SettingsView {
    workspace: WeakEntity<Workspace>,
    section: Section,
    /// The view as last laid out: narrow dialogs get an icon-only nav.
    size: crate::ui::Measured,
    fetch_input: Entity<InputState>,
    clone_input: Entity<InputState>,
    editor_input: Entity<InputState>,
    font_input: Entity<InputState>,
    ui_font: FontSelect,
    code_font: FontSelect,
    launcher_name: Entity<InputState>,
    launcher_command: Entity<InputState>,
    git_name: Entity<InputState>,
    git_email: Entity<InputState>,
    identity: IdentityState,
    git_version: Option<String>,
    /// gpg / ssh-keygen / gpgsm as git would find them (`None`: loading).
    sig_helpers: Option<git_core::signature::Helpers>,
    /// Settings ▸ Run for the front tab's repository.
    run: Entity<crate::run::RunSettings>,
    _subs: Vec<Subscription>,
}

fn input(window: &mut Window, cx: &mut App, placeholder: &str, value: &str) -> Entity<InputState> {
    let (placeholder, value) = (placeholder.to_string(), value.to_string());
    cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder(placeholder)
            .default_value(value)
    })
}

impl SettingsView {
    fn new(workspace: WeakEntity<Workspace>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let (fetch, clone_dir, default_clone) = workspace
            .upgrade()
            .map(|ws| {
                let s = ws.read(cx).settings();
                (
                    s.fetch_interval_minutes,
                    s.clone_dir
                        .clone()
                        .map(|d| d.display().to_string())
                        .unwrap_or_default(),
                    s.effective_clone_dir().display().to_string(),
                )
            })
            .unwrap_or_default();
        let general = ui_prefs(cx).general;
        let term = terminal_config(cx);
        let fetch_input = input(window, cx, "minutes, 0 = off", &fetch.to_string());
        let clone_input = input(window, cx, &default_clone, &clone_dir);
        let editor_input = input(window, cx, "Default text editor", &general.editor_command);
        let font_input = input(window, cx, "Code font", &term.font_family);
        let families = crate::fonts::installed_families(cx);
        let ui_items = font_items(&crate::fonts::default_ui_label(cx), &families);
        let code_items = font_items(&crate::fonts::default_mono_label(cx), &families);
        let ui_font = font_select(ui_items, &general.ui_font, window, cx);
        let code_font = font_select(code_items, &general.code_font, window, cx);
        let launcher_name = input(window, cx, "Name", "");
        let launcher_command = input(window, cx, "Command, e.g. aider", "");
        let git_name = input(window, cx, "Your Name", "");
        let git_email = input(window, cx, "you@example.com", "");

        let mut subs = vec![
            cx.observe_global::<UiPrefsStore>(|_, cx| cx.notify()),
            cx.observe_global::<TerminalConfigStore>(|_, cx| cx.notify()),
            cx.observe_global::<crate::updates::Updater>(|_, cx| cx.notify()),
            cx.observe_global::<crate::mobile::Mobile>(|_, cx| cx.notify()),
            // Theme files loaded, changed or broke.
            cx.observe_global::<gpui_kit::component::ThemeRegistry>(|_, cx| cx.notify()),
            cx.subscribe_in(
                &fetch_input,
                window,
                |this, state, ev: &InputEvent, _, cx| {
                    if matches!(ev, InputEvent::Change)
                        && let Some(m) = parse_minutes(&state.read(cx).value())
                    {
                        this.workspace
                            .update(cx, |ws, cx| ws.set_fetch_interval(m, cx))
                            .ok();
                        cx.notify();
                    }
                },
            ),
            cx.subscribe_in(
                &clone_input,
                window,
                |this, state, ev: &InputEvent, _, cx| {
                    if matches!(ev, InputEvent::Change) {
                        let text = state.read(cx).value().trim().to_string();
                        let dir = (!text.is_empty()).then(|| crate::clone::expand_home(&text));
                        if dir.as_ref().is_none_or(|d| d.is_absolute()) {
                            this.workspace
                                .update(cx, |ws, cx| ws.set_clone_dir(dir, cx))
                                .ok();
                        }
                    }
                },
            ),
            cx.subscribe_in(&editor_input, window, |_, state, ev: &InputEvent, _, cx| {
                if matches!(ev, InputEvent::Change) {
                    let cmd = state.read(cx).value().trim().to_string();
                    update_ui_prefs(cx, |p| p.general.editor_command = cmd);
                }
            }),
            cx.subscribe_in(&font_input, window, |_, state, ev: &InputEvent, _, cx| {
                if matches!(ev, InputEvent::Change) {
                    let font = state.read(cx).value().trim().to_string();
                    update_terminal_config(cx, |c| c.font_family = font);
                }
            }),
            cx.subscribe_in(&ui_font, window, |_, _, ev: &SelectEvent<_>, _, cx| {
                let SelectEvent::Confirm(family) = ev;
                let family = family.as_ref().map(|f| f.to_string()).unwrap_or_default();
                update_ui_prefs(cx, |p| p.general.ui_font = family);
            }),
            cx.subscribe_in(&code_font, window, |_, _, ev: &SelectEvent<_>, _, cx| {
                let SelectEvent::Confirm(family) = ev;
                let family = family.as_ref().map(|f| f.to_string()).unwrap_or_default();
                update_ui_prefs(cx, |p| p.general.code_font = family);
            }),
            cx.subscribe_in(
                &launcher_command,
                window,
                |this, _, ev: &InputEvent, window, cx| {
                    if matches!(ev, InputEvent::PressEnter { .. }) {
                        this.add_launcher(window, cx);
                    }
                },
            ),
        ];
        for field in [&git_name, &git_email] {
            subs.push(cx.subscribe_in(
                field,
                window,
                |this, _, ev: &InputEvent, window, cx| match ev {
                    InputEvent::Change => cx.notify(),
                    InputEvent::PressEnter { .. } => this.save_identity(window, cx),
                    _ => {}
                },
            ));
        }
        if let Some(ws) = workspace.upgrade() {
            subs.push(cx.observe(&ws, |_, _, cx| cx.notify()));
        }

        let front = workspace
            .upgrade()
            .and_then(|ws| ws.read(cx).active_view().cloned());
        let (repo, main) = front
            .map(|v| {
                let v = v.read(cx);
                (Some(v.repo().clone()), Some(crate::run::main_workdir(v)))
            })
            .unwrap_or((None, None));
        let run = cx.new(|cx| crate::run::RunSettings::new(repo.as_ref(), main, window, cx));
        let section = if cx.has_global::<NextSection>() {
            cx.remove_global::<NextSection>().0
        } else {
            Section::General
        };
        let this = Self {
            workspace,
            section,
            size: Default::default(),
            fetch_input,
            clone_input,
            editor_input,
            font_input,
            ui_font,
            code_font,
            launcher_name,
            launcher_command,
            git_name,
            git_email,
            identity: IdentityState::Loading,
            git_version: None,
            sig_helpers: None,
            run,
            _subs: subs,
        };
        this.load_git(window, cx);
        this
    }

    fn load_git(&self, window: &mut Window, cx: &mut Context<Self>) {
        // Signing helpers as the open repository sees them (its config may
        // name another program), else as the global config does.
        let dir = self
            .workspace
            .upgrade()
            .and_then(|ws| {
                ws.read(cx)
                    .active_view()
                    .map(|v| v.read(cx).repo().workdir.clone())
            })
            .or_else(|| std::env::var_os("HOME").map(std::path::PathBuf::from))
            .unwrap_or_else(std::env::temp_dir);
        cx.spawn_in(window, async move |this, cx| {
            let (id, version, helpers) = cx
                .background_spawn(async move {
                    (
                        identity::identity(&ConfigFile::Global),
                        identity::version(),
                        git_core::signature::helpers(&dir),
                    )
                })
                .await;
            this.update_in(cx, |this, window, cx| {
                this.git_version = version.ok();
                this.sig_helpers = Some(helpers);
                match id {
                    Ok(id) => {
                        let name = id.name.clone().unwrap_or_default();
                        let email = id.email.clone().unwrap_or_default();
                        this.git_name
                            .update(cx, |s, cx| s.set_value(name, window, cx));
                        this.git_email
                            .update(cx, |s, cx| s.set_value(email, window, cx));
                        this.identity = IdentityState::Loaded(id);
                    }
                    Err(e) => this.identity = IdentityState::Failed(e.to_string()),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// The identity typed in the form.
    fn typed_identity(&self, cx: &App) -> (String, String) {
        (
            self.git_name.read(cx).value().trim().to_string(),
            self.git_email.read(cx).value().trim().to_string(),
        )
    }

    fn identity_dirty(&self, cx: &App) -> bool {
        let stored = match &self.identity {
            IdentityState::Loaded(id) | IdentityState::Saved(id) => id,
            IdentityState::Failed(_) => return true,
            IdentityState::Loading | IdentityState::Saving => return false,
        };
        let (name, email) = self.typed_identity(cx);
        stored.name.clone().unwrap_or_default() != name
            || stored.email.clone().unwrap_or_default() != email
    }

    fn save_identity(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.identity_dirty(cx) {
            return;
        }
        let (name, email) = self.typed_identity(cx);
        self.identity = IdentityState::Saving;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    identity::set_identity(&ConfigFile::Global, &name, &email)?;
                    identity::identity(&ConfigFile::Global)
                })
                .await;
            this.update(cx, |this, cx| {
                this.identity = match result {
                    Ok(id) => IdentityState::Saved(id),
                    Err(e) => IdentityState::Failed(e.to_string()),
                };
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn add_launcher(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.launcher_name.read(cx).value().to_string();
        let command = self.launcher_command.read(cx).value().to_string();
        let mut added = false;
        update_terminal_config(cx, |c| added = c.add_launcher(&name, &command));
        if added {
            for field in [&self.launcher_name, &self.launcher_command] {
                field.update(cx, |s, cx| s.set_value("", window, cx));
            }
        }
        cx.notify();
    }

    // ------------------------------------------------------------ pages

    fn general(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let g = ui_prefs(cx).general;
        let (theme_pref, minutes) = self
            .workspace
            .upgrade()
            .map(|ws| {
                let ws = ws.read(cx);
                (ws.theme_pref(), ws.settings().fetch_interval_minutes)
            })
            .unwrap_or((ThemePref::System, 0));
        let muted = cx.theme().muted_foreground;

        let themes = [
            (ThemePref::System, "System", IconName::Monitor),
            (ThemePref::Light, "Light", IconName::Sun),
            (ThemePref::Dark, "Dark", IconName::Moon),
        ];
        let appearance = crate::ui::shell_segment_track("appearance", cx).children(
            themes.iter().map(|(pref, name, icon)| {
                let ws = self.workspace.clone();
                let pref = *pref;
                crate::ui::shell_segment(
                    SharedString::from(format!("appearance-{name}")),
                    *icon,
                    *name,
                    pref == theme_pref,
                    cx,
                )
                .on_click(move |_, window, cx| {
                    ws.update(cx, |ws, cx| ws.set_theme(pref, window, cx)).ok();
                })
            }),
        );

        let light_theme = theme_menu(ThemeMode::Light, cx);
        let dark_theme = theme_menu(ThemeMode::Dark, cx);
        let theme_files = theme_files_control(cx);

        let level = crate::zoom::current(cx);
        let zoom = menu_button(
            "zoom",
            &format!("{level}%"),
            crate::zoom::STEPS
                .iter()
                .map(|z| {
                    let z = *z;
                    let pick: Pick = Rc::new(move |cx: &mut App| {
                        update_ui_prefs(cx, |p| p.zoom = crate::zoom::stored(z))
                    });
                    (format!("{z}%"), z == level, pick)
                })
                .collect(),
        );
        let panes = segments(
            "pane-style",
            vec![
                (PaneStylePref::Attached, "Attached".into()),
                (PaneStylePref::Islands, "Islands".into()),
            ],
            g.pane_style,
            |v, cx| update_ui_prefs(cx, |p| p.general.pane_style = v),
            cx,
        );
        let pixel = segments(
            "pixel-style",
            vec![
                (PixelStylePref::Off, "Off".into()),
                (PixelStylePref::Art, "Art".into()),
                (PixelStylePref::Full, "Full".into()),
            ],
            g.pixel_style,
            |v, cx| update_ui_prefs(cx, |p| p.general.pixel_style = v),
            cx,
        );
        // A taste of the art next to the choice, in the current theme.
        let pixel = h_flex()
            .gap_3()
            .items_center()
            .child(pixel)
            .when(g.pixel_style != PixelStylePref::Off, |d| {
                d.child(crate::pixel::art(48, 20, 2., 5, cx))
            })
            .into_any_element();
        let dates = segments(
            "dates",
            vec![
                (DateStylePref::Relative, "3 hours ago".into()),
                (DateStylePref::Absolute, "Oct 19, 11:24".into()),
            ],
            g.dates,
            |d, cx| update_ui_prefs(cx, |p| p.general.dates = d),
            cx,
        );
        let pull = menu_button(
            "pull-mode",
            g.pull.label(),
            PullPref::ALL
                .iter()
                .map(|m| {
                    let m = *m;
                    let pick: Pick =
                        Rc::new(move |cx: &mut App| update_ui_prefs(cx, |p| p.general.pull = m));
                    (m.label().to_string(), m == g.pull, pick)
                })
                .collect(),
        );

        let choose = {
            let clone_input = self.clone_input.clone();
            Button::new("choose-clone-dir")
                .small()
                .icon(IconName::FolderOpen)
                .label("Choose…")
                .on_click(move |_, window, cx| {
                    let paths = cx.prompt_for_paths(PathPromptOptions {
                        files: false,
                        directories: true,
                        multiple: false,
                        prompt: Some("Choose".into()),
                    });
                    let input = clone_input.clone();
                    window
                        .spawn(cx, async move |cx| {
                            if let Ok(Ok(Some(paths))) = paths.await
                                && let Some(p) = paths.into_iter().next()
                            {
                                cx.update(|window, cx| {
                                    input.update(cx, |s, cx| {
                                        s.set_value(p.display().to_string(), window, cx)
                                    })
                                })
                                .ok();
                            }
                        })
                        .detach();
                })
        };
        let channel = segments(
            "update-channel",
            updater::Channel::ALL
                .iter()
                .map(|c| (*c, c.label().to_string()))
                .collect(),
            g.update_channel,
            |c, cx| {
                update_ui_prefs(cx, |p| p.general.update_channel = c);
                crate::updates::channel_changed(cx);
            },
            cx,
        );
        let update_phase = crate::updates::phase(cx);
        let update_button = {
            use crate::updates::Phase;
            let busy = matches!(
                update_phase,
                Phase::Checking | Phase::Downloading { .. } | Phase::Installing { .. }
            );
            let button = match &update_phase {
                Phase::Ready { .. } => Button::new("update-action")
                    .small()
                    .primary()
                    .label("Restart to Update"),
                Phase::Installed { .. } => Button::new("update-action")
                    .small()
                    .primary()
                    .label("Restart Fuji"),
                Phase::Manual { .. } => Button::new("update-action")
                    .small()
                    .label("Open Release Page"),
                _ => Button::new("update-action")
                    .small()
                    .label("Check Now")
                    .disabled(busy),
            };
            let check_now = !matches!(
                update_phase,
                Phase::Ready { .. } | Phase::Installed { .. } | Phase::Manual { .. }
            );
            h_flex()
                .justify_end()
                .child(button.on_click(move |_, window, cx| {
                    let w = Some(window.window_handle());
                    if check_now {
                        crate::updates::check(w, cx);
                    } else {
                        crate::updates::restart_to_update(w, cx);
                    }
                }))
                .into_any_element()
        };
        let target = crate::cli::launcher_dir()
            .map(|p| p.display().to_string())
            .unwrap_or_default();

        vec![
            group("Appearance", cx),
            row(
                "Theme",
                "Follow the system or pick one.",
                h_flex().child(appearance).into_any_element(),
                cx,
            ),
            row(
                "Light theme",
                "Used in light mode.",
                light_theme,
                cx,
            ),
            row("Dark theme", "Used in dark mode.", dark_theme, cx),
            row(
                "Theme files",
                "Add your own: JSON files in the format of Fuji's built-in theme. \
                 Saved changes load right away. Colours for added, removed and \
                 conflicted changes stay the same in every theme.",
                theme_files,
                cx,
            ),
            row(
                "Panes",
                "Attached: panes touch, with a line between them. Islands: the \
                 tabs, the toolbar and each pane are rounded cards with a \
                 small gap around them.",
                panes,
                cx,
            ),
            row(
                "Pixel style",
                "Art: a dithered pixel scene on the Welcome screen and in empty \
                 panes. Full: the art plus square corners. The graph, file lists \
                 and diffs stay plain so text is easy to read.",
                pixel,
                cx,
            ),
            row(
                "Interface size",
                "Scales text across the app. Also View ▸ Zoom In / Zoom Out.",
                zoom,
                cx,
            ),
            row(
                "Interface font",
                font_hint(
                    "Menus, lists, labels and commit messages.",
                    &g.ui_font,
                    cx,
                ),
                div()
                    .w(px(260.))
                    .child(
                        Select::new(&self.ui_font)
                            .small()
                            .search_placeholder("Search fonts")
                            .menu_max_h(px(320.)),
                    )
                    .into_any_element(),
                cx,
            ),
            row(
                "Code font",
                font_hint(
                    "Diffs, hashes, blame, the editor and the terminal \
                     (unless Terminal sets its own).",
                    &g.code_font,
                    cx,
                ),
                v_flex()
                    .gap_1p5()
                    .child(
                        div().w(px(260.)).child(
                            Select::new(&self.code_font)
                                .small()
                                .search_placeholder("Search fonts")
                                .menu_max_h(px(320.)),
                        ),
                    )
                    .child(
                        div()
                            .font_family(cx.theme().mono_font_family.clone())
                            .text_sm()
                            .text_color(muted)
                            .child("a1b2c3d  fn main() { let x = 0O; }  -> != =>"),
                    )
                    .into_any_element(),
                cx,
            ),
            row(
                "Dates",
                "In the graph, commit details, blame and file history.",
                dates,
                cx,
            ),
            group("Behavior", cx),
            row(
                "Background fetch",
                format!(
                    "{}. Fetches all remotes with prune and never asks for credentials. \
                     0 turns it off.",
                    interval_text(minutes)
                ),
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(
                        div()
                            .w(px(80.))
                            .child(Input::new(&self.fetch_input).aria_label("Background fetch interval in minutes").small()),
                    )
                    .child(div().text_sm().text_color(muted).child("minutes"))
                    .into_any_element(),
                cx,
            ),
            row(
                "Pull button",
                "What Pull does when the branch has diverged.",
                pull,
                cx,
            ),
            switch_row(
                "confirm-dangerous",
                "Confirm dangerous actions",
                "Force push, hard reset and discarding changes ask first.",
                g.confirm_dangerous,
                |on, cx| update_ui_prefs(cx, |p| p.general.confirm_dangerous = on),
                cx,
            ),
            switch_row(
                "keep-running",
                "Keep running when the window closes",
                if cfg!(target_os = "macos") {
                    "The close button hides Fuji, so terminals and agents keep running. \
                     Quit (⌘Q, or the menu bar icon) closes it."
                } else {
                    "The close button minimizes Fuji, so terminals and agents keep running. \
                     File ▸ Quit closes it."
                },
                g.keep_running_on_close,
                |on, cx| update_ui_prefs(cx, |p| p.general.keep_running_on_close = on),
                cx,
            ),
            switch_row(
                "system-stats",
                "Show system stats",
                "CPU, GPU, memory and temperature in the status bar; click them for \
                 disk, network and the last two minutes.",
                g.system_stats,
                |on, cx| update_ui_prefs(cx, |p| p.general.system_stats = on),
                cx,
            ),
            // Widgets and the menu bar icon exist on macOS only.
            if cfg!(target_os = "macos") {
                switch_row(
                    "widgets",
                    "Keep widgets up to date",
                    "Fuji's desktop and Notification Center widgets show agents that need \
                     you or finished, board cards and system stats. Add them from the \
                     desktop's Edit Widgets.",
                    g.widgets,
                    |on, cx| update_ui_prefs(cx, |p| p.general.widgets = on),
                    cx,
                )
            } else {
                div().into_any_element()
            },
            if cfg!(target_os = "macos") {
                switch_row(
                    "menu-bar-icon",
                    "Show Fuji in the menu bar",
                    "Quick access to your repositories from the macOS menu bar.",
                    g.menu_bar_icon,
                    |on, cx| update_ui_prefs(cx, |p| p.general.menu_bar_icon = on),
                    cx,
                )
            } else {
                div().into_any_element()
            },
            group("Updates", cx),
            row(
                "Channel",
                "Beta also gets pre-releases. Both come from the fuji repository's GitHub Releases.",
                channel,
                cx,
            ),
            switch_row(
                "check-for-updates",
                "Check automatically",
                "On launch and every 6 hours. Updates download in the background and Fuji \
                 asks before restarting.",
                g.check_for_updates,
                |on, cx| update_ui_prefs(cx, |p| p.general.check_for_updates = on),
                cx,
            ),
            row(
                "Version",
                format!(
                    "Fuji {}. {}",
                    crate::updates::current_version(),
                    crate::updates::status_text(&update_phase)
                ),
                update_button,
                cx,
            ),
            group("Files", cx),
            row(
                "Clone folder",
                "Where Clone Repository… puts new clones.",
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(Input::new(&self.clone_input).aria_label("Clone folder").small()),
                    )
                    .child(choose)
                    .into_any_element(),
                cx,
            ),
            if cfg!(windows) {
                row(
                    "Command line",
                    "Fuji's installer can add `fuji` and `yama` (Fuji in the \
                     terminal) to your PATH (the “Add fuji to PATH” option).",
                    div().into_any_element(),
                    cx,
                )
            } else {
            row(
                "Command line",
                format!("Writes `fuji` and `yama` (Fuji in the terminal) launchers to {target}."),
                h_flex()
                    .child(
                        Button::new("install-cli")
                            .small()
                            .icon(IconName::SquareTerminal)
                            .label("Install Command Line Tools")
                            .on_click(|_, window, cx| crate::workspace::install_cli(window, cx)),
                    )
                    .into_any_element(),
                cx,
            )
            },
        ]
    }

    fn graph(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let g = ui_prefs(cx).graph;
        let per_page = menu_button(
            "commits-per-page",
            &thousands(g.commits_per_page),
            COMMITS_PER_PAGE_CHOICES
                .iter()
                .map(|n| {
                    let n = *n;
                    let pick: Pick = Rc::new(move |cx: &mut App| {
                        update_ui_prefs(cx, |p| p.graph.commits_per_page = n)
                    });
                    (thousands(n), n == g.commits_per_page, pick)
                })
                .collect(),
        );
        vec![
            group("Show in the graph", cx),
            switch_row(
                "show-remotes",
                "Remote branches",
                "Commits only reachable from remote-tracking branches.",
                g.show_remotes,
                |on, cx| update_ui_prefs(cx, |p| p.graph.show_remotes = on),
                cx,
            ),
            switch_row(
                "show-tags",
                "Tags",
                "Tag chips on commits.",
                g.show_tags,
                |on, cx| update_ui_prefs(cx, |p| p.graph.show_tags = on),
                cx,
            ),
            switch_row(
                "show-stashes",
                "Stashes",
                "Stash entries as rows in the graph.",
                g.show_stashes,
                |on, cx| update_ui_prefs(cx, |p| p.graph.show_stashes = on),
                cx,
            ),
            group("Loading", cx),
            row(
                "Commits per page",
                "Loaded at first; scrolling to the end loads this many more. \
                 Large pages cost memory in big repositories.",
                per_page,
                cx,
            ),
        ]
    }

    fn diff(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let d = ui_prefs(cx).diff;
        let ch = ui_prefs(cx).changes;
        vec![
            group("Diff view", cx),
            row(
                "Layout",
                "Changes inline, or old and new side by side.",
                segments(
                    "diff-layout",
                    vec![
                        (DiffLayoutPref::Unified, "Unified".into()),
                        (DiffLayoutPref::Split, "Split".into()),
                    ],
                    d.layout,
                    |l, cx| update_ui_prefs(cx, |p| p.diff.layout = l),
                    cx,
                ),
                cx,
            ),
            row(
                "Context",
                "Lines around each change. Full file shows the whole file by default.",
                segments(
                    "diff-context",
                    vec![
                        (DiffContextPref::Three, "3 lines".into()),
                        (DiffContextPref::Ten, "10 lines".into()),
                        (DiffContextPref::All, "Full file".into()),
                    ],
                    d.context,
                    |c, cx| update_ui_prefs(cx, |p| p.diff.context = c),
                    cx,
                ),
                cx,
            ),
            switch_row(
                "ignore-whitespace",
                "Ignore whitespace",
                "Hide changes that only touch spaces and tabs.",
                d.ignore_whitespace,
                |on, cx| update_ui_prefs(cx, |p| p.diff.ignore_whitespace = on),
                cx,
            ),
            switch_row(
                "wrap",
                "Wrap long lines",
                "Otherwise long lines scroll sideways.",
                d.wrap,
                |on, cx| update_ui_prefs(cx, |p| p.diff.wrap = on),
                cx,
            ),
            switch_row(
                "syntax",
                "Syntax-aware diff",
                "Uses difftastic when it is installed (brew install difftastic).",
                d.syntax,
                |on, cx| update_ui_prefs(cx, |p| p.diff.syntax = on),
                cx,
            ),
            group("Changes list", cx),
            row(
                "Show files as",
                "In the working copy's file list.",
                segments(
                    "changes-tree",
                    vec![(false, "List".into()), (true, "Tree".into())],
                    ch.tree,
                    |t, cx| update_ui_prefs(cx, |p| p.changes.tree = t),
                    cx,
                ),
                cx,
            ),
            row(
                "Sort by",
                "Order of the list view.",
                segments(
                    "changes-sort",
                    vec![
                        (ChangesSortPref::Path, "Path".into()),
                        (ChangesSortPref::Name, "Name".into()),
                        (ChangesSortPref::Status, "Status".into()),
                    ],
                    ch.sort,
                    |s, cx| update_ui_prefs(cx, |p| p.changes.sort = s),
                    cx,
                ),
                cx,
            ),
        ]
    }

    fn terminal(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let t = terminal_config(cx);
        let g = ui_prefs(cx).general;
        let theme = cx.theme();
        let (muted, fg) = (theme.muted_foreground, theme.foreground);
        let mono = theme.mono_font_family.clone();
        let hairline = theme::hairline(cx);

        let rows: Vec<_> = t
            .launchers()
            .map(|(ix, p)| {
                h_flex()
                    .id(ElementId::NamedInteger("launcher".into(), ix as u64))
                    .h(px(30.))
                    .px_2()
                    .gap_3()
                    .items_center()
                    .rounded(px(6.))
                    .border_1()
                    .border_color(hairline)
                    .child(
                        div()
                            .w(px(110.))
                            .flex_none()
                            .truncate()
                            .text_sm()
                            .text_color(fg)
                            .child(p.name.clone()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_family(mono.clone())
                            .text_xs()
                            .text_color(muted)
                            .child(p.command.clone()),
                    )
                    .child(
                        Button::new(ElementId::NamedInteger("remove-launcher".into(), ix as u64))
                            .ghost()
                            .xsmall()
                            .icon(IconName::X)
                            .tooltip(format!("Remove {}", p.name))
                            .on_click(move |_, _, cx| {
                                update_terminal_config(cx, |c| c.remove_launcher(ix))
                            }),
                    )
            })
            .collect();
        let launchers = v_flex()
            .gap_1()
            .children(rows)
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(
                        div()
                            .w(px(120.))
                            .child(Input::new(&self.launcher_name).aria_label("Launcher name").small()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(Input::new(&self.launcher_command).aria_label("Launcher command").small()),
                    )
                    .child(
                        Button::new("add-launcher")
                            .small()
                            .icon(IconName::Plus)
                            .label("Add")
                            .on_click(
                                cx.listener(|this, _, window, cx| this.add_launcher(window, cx)),
                            ),
                    ),
            )
            .into_any_element();

        let font_size = menu_button(
            "terminal-font-size",
            &font_size_label(t.font_size),
            FONT_SIZES
                .iter()
                .map(|s| {
                    let s = *s;
                    let pick: Pick = Rc::new(move |cx: &mut App| {
                        update_terminal_config(cx, |c| c.font_size = s)
                    });
                    (font_size_label(s), s == t.font_size, pick)
                })
                .collect(),
        );
        let scrollback = menu_button(
            "scrollback",
            &format!("{} lines", thousands(t.scrollback)),
            SCROLLBACK_CHOICES
                .iter()
                .map(|n| {
                    let n = *n;
                    let pick: Pick = Rc::new(move |cx: &mut App| {
                        update_terminal_config(cx, |c| c.scrollback = n)
                    });
                    (format!("{} lines", thousands(n)), n == t.scrollback, pick)
                })
                .collect(),
        );
        let cursor = segments(
            "cursor-shape",
            vec![
                (CursorStylePref::Block, "▉ Block".into()),
                (CursorStylePref::Bar, "▏ Bar".into()),
                (CursorStylePref::Underline, "▁ Underline".into()),
            ],
            t.cursor,
            |c, cx| update_terminal_config(cx, |t| t.cursor = c),
            cx,
        );

        vec![
            group("Launchers", cx),
            row(
                "Agents and tools",
                "The + menu on the terminal opens these in a new tab, in your login shell.",
                launchers,
                cx,
            ),
            switch_row(
                "agent-hooks",
                "Know what agents are doing",
                "Starts Claude Code with Fuji's hooks and Codex with terminal \
                 notifications, only in tabs Fuji opens. Tabs then show working, \
                 needs you and done.",
                t.agent_hooks,
                |on, cx| update_terminal_config(cx, |c| c.agent_hooks = on),
                cx,
            ),
            group("Notifications", cx),
            switch_row(
                "notify-needs-you",
                "An agent needs you",
                "It asks a question or for permission.",
                g.notify_agent_needs_you,
                |on, cx| update_ui_prefs(cx, |p| p.general.notify_agent_needs_you = on),
                cx,
            ),
            switch_row(
                "notify-finished",
                "An agent finished",
                "Its turn ended while you were looking elsewhere.",
                g.notify_agent_finished,
                |on, cx| update_ui_prefs(cx, |p| p.general.notify_agent_finished = on),
                cx,
            ),
            switch_row(
                "notify-phone",
                "Also on your phone",
                "Paired phones get these two as well (Settings ▸ Mobile). Clicking a \
                 notification here shows that agent.",
                g.notify_agents_on_phone,
                |on, cx| update_ui_prefs(cx, |p| p.general.notify_agents_on_phone = on),
                cx,
            ),
            switch_row(
                "notify-stuck",
                "An agent may be stuck",
                "It has worked for the time below with nothing new in its session log \
                 or hooks. Long builds and tests can look the same.",
                g.notify_agent_stuck,
                |on, cx| update_ui_prefs(cx, |p| p.general.notify_agent_stuck = on),
                cx,
            ),
            row(
                "Stuck after",
                "Working this long without progress. The status bar's agents item and \
                 the Agents overview mark it too.",
                segments(
                    "stuck-after",
                    [0u32, 5, 10, 20, 30]
                        .into_iter()
                        .map(|m| {
                            (
                                m,
                                if m == 0 {
                                    "Never".into()
                                } else {
                                    format!("{m} min")
                                },
                            )
                        })
                        .collect(),
                    g.agent_stuck_minutes,
                    |m, cx| update_ui_prefs(cx, |p| p.general.agent_stuck_minutes = m),
                    cx,
                ),
                cx,
            ),
            switch_row(
                "agent-usage-bar",
                "Agents in the status bar",
                "While agents run: how many, their tokens, and which may be stuck. \
                 Click it for each agent's time, tokens and last step.",
                g.agent_usage_in_status_bar,
                |on, cx| update_ui_prefs(cx, |p| p.general.agent_usage_in_status_bar = on),
                cx,
            ),
            switch_row(
                "notify-commits",
                "Commits and pushes in the background",
                "Something other than Fuji committed or pushed in a repository \
                 that isn't in front.",
                g.notify_agent_commits,
                |on, cx| update_ui_prefs(cx, |p| p.general.notify_agent_commits = on),
                cx,
            ),
            group("Look", cx),
            row(
                "Font",
                "Empty uses the Code font from General.",
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(Input::new(&self.font_input).aria_label("Terminal font").small()),
                    )
                    .child(font_size)
                    .into_any_element(),
                cx,
            ),
            row("Cursor", "Shape of the text cursor.", cursor, cx),
            switch_row(
                "cursor-blink",
                "Blinking cursor",
                "Blinks while the terminal has focus.",
                t.cursor_blink,
                |on, cx| update_terminal_config(cx, |c| c.cursor_blink = on),
                cx,
            ),
            group("Behavior", cx),
            row(
                "Scrollback",
                "Lines kept above the screen in each tab.",
                scrollback,
                cx,
            ),
            switch_row(
                "option-as-meta",
                "Option as Meta",
                if cfg!(target_os = "macos") {
                    "⌥ sends Esc + key, for shell and editor shortcuts. Off: ⌥ types \
                     special characters."
                } else {
                    "Alt sends Esc + key, for shell and editor shortcuts. Off: Alt types the \
                     character your keyboard layout gives."
                },
                t.option_as_meta,
                |on, cx| update_terminal_config(cx, |c| c.option_as_meta = on),
                cx,
            ),
            switch_row(
                "copy-on-select",
                "Copy on select",
                "Selected text goes to the clipboard when you let go of the mouse.",
                t.copy_on_select,
                |on, cx| update_terminal_config(cx, |c| c.copy_on_select = on),
                cx,
            ),
            switch_row(
                "confirm-close",
                "Ask before closing a busy tab",
                "When a program is still running in it.",
                t.confirm_close_running,
                |on, cx| update_terminal_config(cx, |c| c.confirm_close_running = on),
                cx,
            ),
        ]
    }

    fn integrations(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let g = ui_prefs(cx).general;
        let presets = h_flex()
            .gap_1()
            .children(EDITOR_PRESETS.iter().map(|(name, cmd)| {
                let input = self.editor_input.clone();
                let cmd = *cmd;
                Button::new(SharedString::from(format!("editor-{cmd}")))
                    .xsmall()
                    .outline()
                    .label(*name)
                    .selected(g.editor_command == cmd)
                    .on_click(move |_, window, cx| {
                        input.update(cx, |s, cx| s.set_value(cmd, window, cx));
                    })
            }));
        let terminal_app = menu_button(
            "terminal-app",
            &g.terminal_app,
            TERMINAL_APPS
                .iter()
                .map(|app| {
                    let app = app.to_string();
                    let on = app == g.terminal_app;
                    let chosen = app.clone();
                    let pick: Pick = Rc::new(move |cx: &mut App| {
                        let chosen = chosen.clone();
                        update_ui_prefs(cx, |p| p.general.terminal_app = chosen)
                    });
                    (app, on, pick)
                })
                .collect(),
        );
        vec![
            group("Open in Editor", cx),
            row(
                "Editor command",
                "Runs in your login shell with the file or folder added at the end. \
                 Empty opens the default text editor.",
                v_flex()
                    .gap_2()
                    .child(Input::new(&self.editor_input).aria_label("Editor command").small())
                    .child(presets)
                    .into_any_element(),
                cx,
            ),
            group("Open in Terminal", cx),
            row(
                "Terminal app",
                "Repository ▸ Open in Terminal opens the repository folder here.",
                terminal_app,
                cx,
            ),
        ]
    }

    fn git(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let muted = cx.theme().muted_foreground;
        let dirty = self.identity_dirty(cx);
        let (status, color): (SharedString, _) = match &self.identity {
            IdentityState::Loading => ("Reading ~/.gitconfig…".into(), muted),
            IdentityState::Saving => ("Saving…".into(), muted),
            IdentityState::Failed(e) => (format!("! {e}").into(), theme::conflict(cx)),
            IdentityState::Saved(_) if !dirty => {
                ("✓ Saved to ~/.gitconfig".into(), theme::accent(cx))
            }
            _ if dirty => ("● Not saved yet".into(), theme::modified(cx)),
            _ => ("".into(), muted),
        };
        let busy = matches!(
            self.identity,
            IdentityState::Loading | IdentityState::Saving
        );
        vec![
            group("Identity", cx),
            row(
                "Name and email",
                "git config --global user.name / user.email. Repositories with \
                 their own identity keep it.",
                v_flex()
                    .gap_2()
                    .child(Input::new(&self.git_name).aria_label("Git user name").small())
                    .child(Input::new(&self.git_email).aria_label("Git user email").small())
                    .child(
                        h_flex()
                            .gap_3()
                            .items_center()
                            .child(
                                Button::new("save-identity")
                                    .small()
                                    .primary()
                                    .label("Save")
                                    .disabled(!dirty || busy)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.save_identity(window, cx)
                                    })),
                            )
                            .child(div().text_xs().text_color(color).child(status)),
                    )
                    .into_any_element(),
                cx,
            ),
            group("Signatures", cx),
            switch_row(
                "verify-signatures",
                "Verify commit signatures",
                "Badges in the graph and commit details: ✓ verified, ! unverified \
                 or expired, ✗ bad, ? can't be checked. Runs gpg, ssh-keygen or \
                 gpgsm for the commits on screen.",
                ui_prefs(cx).graph.verify_signatures,
                |on, cx| update_ui_prefs(cx, |p| p.graph.verify_signatures = on),
                cx,
            ),
            row(
                "Signing programs",
                "Found on PATH and in the Homebrew and MacGPG folders. Set \
                 gpg.program, gpg.ssh.program or gpg.x509.program to use another.",
                self.helpers_list(cx),
                cx,
            ),
            row(
                "SSH allowed signers",
                "SSH signatures are checked against gpg.ssh.allowedSignersFile.",
                self.allowed_signers(cx),
                cx,
            ),
            group("Installation", cx),
            row(
                "Git",
                "Fuji runs the git on your PATH for everything.",
                div()
                    .text_sm()
                    .child(match &self.git_version {
                        Some(v) => format!("git {v}"),
                        None => "Not found".into(),
                    })
                    .into_any_element(),
                cx,
            ),
        ]
    }
}

impl SettingsView {
    fn helpers_list(&self, cx: &App) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        let Some(h) = &self.sig_helpers else {
            return div()
                .text_sm()
                .text_color(muted)
                .child("Looking…")
                .into_any_element();
        };
        v_flex()
            .gap_1()
            .children(h.helpers.iter().map(|helper| {
                let (mark, status, color): (&str, String, _) = match &helper.path {
                    Some(path) => (
                        "✓",
                        match &helper.version {
                            Some(v) => format!("{v} · {}", path.display()),
                            None => path.display().to_string(),
                        },
                        theme::accent(cx),
                    ),
                    None => ("—", "Not found".into(), muted),
                };
                let program = if helper.configured {
                    format!("{} (from config)", helper.program)
                } else {
                    helper.program.clone()
                };
                h_flex()
                    .gap_2()
                    .items_start()
                    .text_sm()
                    .child(div().w(px(14.)).flex_none().text_color(color).child(mark))
                    .child(div().w(px(44.)).flex_none().child(helper.kind.label()))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(div().truncate().child(program))
                            .child(div().text_xs().text_color(muted).truncate().child(status)),
                    )
            }))
            .into_any_element()
    }

    fn allowed_signers(&self, cx: &App) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        let (text, color): (String, _) = match self.sig_helpers.as_ref() {
            None => ("Looking…".into(), muted),
            Some(h) => match &h.allowed_signers {
                None => ("Not set: SSH signatures show ?".into(), muted),
                Some((path, true)) => (format!("✓ {path}"), cx.theme().foreground),
                Some((path, false)) => (format!("! {path} (file not found)"), theme::modified(cx)),
            },
        };
        div()
            .text_sm()
            .text_color(color)
            .child(text)
            .into_any_element()
    }
}

impl Render for SettingsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (fg, muted) = (theme.foreground, theme.muted_foreground);
        let hairline = theme::hairline(cx);
        let raised = theme::surface_raised(cx);
        let accent = theme::accent(cx);
        let current = self.section;
        // Small windows: icons-only sections, and a body short enough that
        // the dialog's title and Done stay on screen.
        let (w, _) = self.size.get();
        let icons_only = w > 0. && w < NAV_ICONS_BELOW;
        let height = (f32::from(window.viewport_size().height) - DIALOG_CHROME_H)
            .clamp(BODY_MIN_H, BODY_H);

        let nav = v_flex()
            .w(px(if icons_only { 44. } else { 176. }))
            .h_full()
            .flex_none()
            .pr_3()
            .gap_0p5()
            .border_r_1()
            .border_color(hairline)
            .children(Section::ALL.iter().map(|s| {
                let s = *s;
                let selected = s == current;
                h_flex()
                    .id(SharedString::from(format!("settings-{}", s.label())))
                    .role(gpui_kit::Role::Tab)
                    .aria_label(s.label())
                    .aria_selected(selected)
                    .h(px(30.))
                    .px_2()
                    .gap_2()
                    .items_center()
                    .rounded(px(6.))
                    .text_sm()
                    .when(selected, |d| {
                        d.bg(raised)
                            .text_color(fg)
                            .font_weight(gpui_kit::FontWeight::MEDIUM)
                    })
                    .when(!selected, |d| {
                        d.text_color(muted).hover(move |st| st.text_color(fg))
                    })
                    .child(Icon::new(s.icon()).size(px(15.)).text_color(if selected {
                        accent
                    } else {
                        muted
                    }))
                    .when(!icons_only, |d| d.child(s.label()))
                    .when(icons_only, |d| {
                        d.tooltip(move |window, cx| {
                            gpui_kit::component::tooltip::Tooltip::new(s.label())
                                .build(window, cx)
                        })
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.section = s;
                        cx.notify();
                    }))
                    .test_support()
            }));

        let rows = match current {
            Section::General => self.general(cx),
            Section::Graph => self.graph(cx),
            Section::Diff => self.diff(cx),
            Section::Terminal => self.terminal(cx),
            Section::Integrations => self.integrations(cx),
            Section::Git => self.git(cx),
            Section::Mobile => crate::mobile::settings_rows(cx),
            Section::Run => vec![self.run.clone().into_any_element()],
        };
        let body = div()
            .id(SharedString::from(format!(
                "settings-body-{}",
                current.label()
            )))
            .flex_1()
            .min_w_0()
            .h_full()
            .map(|d| if icons_only { d.pl_3() } else { d.pl_5() })
            .pr_2()
            .overflow_y_scroll()
            .child(
                div()
                    .text_lg()
                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                    .child(current.label()),
            )
            .child(v_flex().pb_4().children(rows))
            .test_support();

        h_flex()
            .h(px(height))
            .w_full()
            .relative()
            .items_start()
            .child(crate::ui::measure(&self.size, cx.entity().downgrade()))
            .child(nav)
            .child(body)
    }
}

/// The settings body's usual height, and its least.
const BODY_H: f32 = 540.;
const BODY_MIN_H: f32 = 220.;
/// The dialog's title, footer and margins around the body.
const DIALOG_CHROME_H: f32 = 190.;
/// Dialog content width under which the sections show as icons.
const NAV_ICONS_BELOW: f32 = 680.;

// ------------------------------------------------------------ themes

/// The light or dark theme picker, with a note when the picked theme isn't
/// loaded (its file was removed or broke).
fn theme_menu(mode: ThemeMode, cx: &App) -> AnyElement {
    let current = crate::theme_files::chosen(mode, cx);
    let missing = crate::theme_files::chosen_missing(mode, cx);
    let id = if mode.is_dark() { "dark-theme" } else { "light-theme" };
    let items = crate::theme_files::names_for(mode, cx)
        .into_iter()
        .map(|name| {
            let checked = name.as_ref() == current;
            let label = name.to_string();
            let pick: Pick =
                Rc::new(move |cx: &mut App| crate::theme_files::choose(mode, &name, cx));
            (label, checked, pick)
        })
        .collect();
    let fallback = if mode.is_dark() {
        crate::theme_files::FUJI_DARK
    } else {
        crate::theme_files::FUJI_LIGHT
    };
    v_flex()
        .gap_1()
        .child(menu_button(id, &current, items))
        .when(missing, |d| {
            d.child(
                div()
                    .text_xs()
                    .text_color(theme::modified(cx))
                    .child(format!("! {current} isn't loaded, so {fallback} is used.")),
            )
        })
        .into_any_element()
}

/// "Reveal Themes Folder", the folder's path and any file that didn't load.
fn theme_files_control(cx: &App) -> AnyElement {
    let muted = cx.theme().muted_foreground;
    let dir = crate::theme_files::themes_dir()
        .map(|d| d.display().to_string())
        .unwrap_or_default();
    let bad = crate::theme_files::bad_files(cx);
    let error = theme::conflict(cx);
    v_flex()
        .gap_1p5()
        .child(
            h_flex().child(
                Button::new("reveal-themes")
                    .small()
                    .icon(IconName::FolderOpen)
                    .label("Reveal Themes Folder")
                    .on_click(|_, _, cx| crate::theme_files::reveal_dir(cx)),
            ),
        )
        .child(div().text_xs().text_color(muted).child(dir))
        .children(bad.into_iter().map(move |f| {
            v_flex()
                .gap_0p5()
                .child(
                    div()
                        .text_xs()
                        .font_weight(gpui_kit::FontWeight::MEDIUM)
                        .text_color(error)
                        .child(format!("! {} didn't load", f.file_name())),
                )
                .child(div().text_xs().text_color(muted).child(f.message))
        }))
        .into_any_element()
}

// ------------------------------------------------------------ building blocks

type Pick = Rc<dyn Fn(&mut App)>;

/// A font row's hint, plus a note when the chosen family isn't installed
/// (the default is used then).
fn font_hint(hint: &str, choice: &str, cx: &App) -> String {
    let choice = choice.trim();
    if choice.is_empty() || crate::fonts::is_installed(choice, cx) {
        hint.to_string()
    } else {
        format!("{hint} “{choice}” isn't installed, so the default is used.")
    }
}

/// A small caps heading between groups of rows.
pub(crate) fn group(title: &'static str, cx: &App) -> AnyElement {
    div()
        .pt_5()
        .pb_1()
        .text_xs()
        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
        .text_color(cx.theme().muted_foreground)
        .child(title.to_uppercase())
        .into_any_element()
}

/// One settings row: name + hint on the left, the control on the right.
pub(crate) fn row(
    title: &'static str,
    hint: impl Into<SharedString>,
    control: AnyElement,
    cx: &App,
) -> AnyElement {
    let muted = cx.theme().muted_foreground;
    // Wraps: in a narrow dialog the control goes under its name.
    h_flex()
        .py_2p5()
        .gap_x_4()
        .gap_y_2()
        .flex_wrap()
        .items_start()
        .border_b_1()
        .border_color(theme::hairline(cx))
        .child(
            v_flex()
                .w(px(220.))
                .flex_none()
                .gap_0p5()
                .child(
                    div()
                        .text_sm()
                        .font_weight(gpui_kit::FontWeight::MEDIUM)
                        .child(title),
                )
                .child(div().text_xs().text_color(muted).child(hint.into())),
        )
        .child(div().flex_1().min_w(px(200.)).child(control))
        .into_any_element()
}

/// A row whose control is an on/off switch.
pub(crate) fn switch_row(
    id: &'static str,
    title: &'static str,
    hint: &'static str,
    on: bool,
    set: impl Fn(bool, &mut App) + 'static,
    cx: &App,
) -> AnyElement {
    row(
        title,
        hint,
        h_flex()
            .justify_end()
            .child(
                Switch::new(id)
                    .accessibility_label(title)
                    .checked(on)
                    .on_click(move |checked, _, cx| set(*checked, cx)),
            )
            .into_any_element(),
        cx,
    )
}

/// A segmented control of text choices.
fn segments<T: Copy + PartialEq + 'static>(
    id: &'static str,
    items: Vec<(T, String)>,
    current: T,
    pick: impl Fn(T, &mut App) + 'static,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    let (fg, muted, raised) = (theme.foreground, theme.muted_foreground, theme.background);
    let pick = Rc::new(pick);
    h_flex()
        .child(
            crate::ui::shell_segment_track(id, cx).children(items.into_iter().enumerate().map(
                |(ix, (value, label))| {
                    let selected = value == current;
                    let pick = pick.clone();
                    h_flex()
                        .id(ElementId::NamedInteger(id.into(), ix as u64))
                        .role(gpui_kit::Role::RadioButton)
                        .aria_label(label.clone())
                        .aria_toggled(if selected {
                            gpui_kit::Toggled::True
                        } else {
                            gpui_kit::Toggled::False
                        })
                        .h_full()
                        .px_2p5()
                        .items_center()
                        .rounded(px(5.))
                        .text_sm()
                        .when(selected, |d| {
                            d.bg(raised)
                                .shadow_xs()
                                .text_color(fg)
                                .font_weight(gpui_kit::FontWeight::MEDIUM)
                        })
                        .when(!selected, |d| {
                            d.text_color(muted).hover(move |s| s.text_color(fg))
                        })
                        .child(label)
                        .on_click(move |_, _, cx| pick(value, cx))
                },
            )),
        )
        .into_any_element()
}

/// A button that opens a menu of choices (the current one checked).
fn menu_button(id: &'static str, current: &str, items: Vec<(String, bool, Pick)>) -> AnyElement {
    let items = Rc::new(items);
    h_flex()
        .child(
            Button::new(id)
                .small()
                .outline()
                .label(current.to_string())
                .dropdown_caret(true)
                .dropdown_menu(move |menu, _, _| {
                    let mut menu = menu;
                    for (label, checked, pick) in items.iter() {
                        let pick = pick.clone();
                        menu = menu.item(
                            PopupMenuItem::new(label.clone())
                                .checked(*checked)
                                .on_click(move |_, _, cx| pick(cx)),
                        );
                    }
                    menu
                }),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn minutes_field() {
        assert_eq!(parse_minutes("5"), Some(5));
        assert_eq!(parse_minutes(" 15 min"), Some(15));
        assert_eq!(parse_minutes("0"), Some(0));
        assert_eq!(parse_minutes("-1"), None);
        assert_eq!(parse_minutes("abc"), None);
        assert_eq!(parse_minutes(""), None);
        assert_eq!(parse_minutes("99999"), None);
        assert_eq!(interval_text(0), "Off");
        assert_eq!(interval_text(1), "Every minute");
        assert_eq!(interval_text(10), "Every 10 minutes");
    }

    #[test]
    fn menu_numbers() {
        assert_eq!(thousands(500), "500");
        assert_eq!(thousands(2000), "2,000");
        assert_eq!(thousands(100_000), "100,000");
        assert_eq!(font_size_label(0.0), "Theme size");
        assert_eq!(font_size_label(13.0), "13 pt");
    }

    #[test]
    fn font_menu_rows() {
        let families = vec!["Fira Code".to_string(), "Menlo".to_string()];
        let items = font_items("Menlo", &families);
        assert_eq!(items.len(), 3);
        assert_eq!(items[0].title().as_ref(), "Default (Menlo)");
        assert_eq!(items[0].value().as_ref(), "", "default stores empty");
        assert_eq!(items[1].value().as_ref(), "Fira Code");
        assert_eq!(font_row(&items, ""), 0);
        assert_eq!(font_row(&items, "Menlo"), 2);
        assert_eq!(font_row(&items, " Fira Code "), 1);
        assert_eq!(font_row(&items, "Not Installed"), 0, "missing = default");
    }
}
