//! Fuji ▸ Check for Updates…, the automatic checks and Restart to Update.
//!
//! Releases come from GitHub Releases of mizzion-work/fuji (see the
//! `updater` crate). The repository is private, so the check uses the
//! GitHub token Fuji already has for pull requests: the one saved in the
//! Pull Requests sign-in panel, else `GITHUB_TOKEN`/`GH_TOKEN`, else git's
//! credential helper for github.com.
//!
//! Flow: check (on launch after a short wait, then every 6 hours, or from
//! the menu) → download and check the SHA-256 in the background → "Fuji X
//! is ready" with Restart to Update → unzip next to the running app,
//! verify its signature (same Apple team, Fuji's identifier, notarized),
//! swap the bundles, quit and reopen. A copy that can't replace itself
//! (run with `cargo run`, unsigned, or in a folder it can't write) gets a
//! link to the release page instead.
//!
//! The state lives in the [`Updater`] global; Settings ▸ General observes
//! it.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use forge::ProviderKind;
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::notification::Notification;
use gpui_kit::{AnyWindowHandle, App, BorrowAppContext as _, Global, Task};
use updater::release::{self, Client, Source, Update};
use updater::{Channel, Error, Version};

use crate::state::ui_prefs;

/// Wait after launch before the first automatic check.
const FIRST_CHECK: Duration = Duration::from_secs(20);
/// Time between automatic checks.
pub const CHECK_INTERVAL_HOURS: u64 = 6;

/// Where the updater stands.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Phase {
    #[default]
    Idle,
    Checking,
    /// Nothing newer; `at` is the local time of the check (`14:05`).
    UpToDate {
        at: String,
    },
    /// No GitHub token to read the private repository with.
    NoToken,
    Downloading {
        version: Version,
        done: u64,
        total: u64,
    },
    /// Downloaded and checksummed; Restart to Update installs it.
    Ready {
        update: Update,
        zip: PathBuf,
    },
    /// A newer release this copy can't install itself.
    Manual {
        update: Update,
        reason: String,
    },
    Installing {
        version: Version,
    },
    /// The new app is in place; quitting opens it.
    Installed {
        version: Version,
        staging: PathBuf,
    },
    Failed(String),
}

impl Phase {
    fn busy(&self) -> bool {
        matches!(
            self,
            Phase::Checking | Phase::Downloading { .. } | Phase::Installing { .. }
        )
    }
}

/// Runtime state of updates.
#[derive(Default)]
pub struct Updater {
    phase: Phase,
    /// Bumped by each check; results of older ones are dropped.
    generation: u64,
    /// Version already announced by an automatic check.
    announced: Option<Version>,
    _check: Option<Task<()>>,
    _timer: Option<Task<()>>,
}

impl Global for Updater {}

/// The running version.
pub fn current_version() -> Version {
    Version::parse(env!("CARGO_PKG_VERSION")).unwrap_or_else(|_| Version::new(0, 0, 0))
}

/// Where the updater stands.
pub fn phase(cx: &App) -> Phase {
    cx.try_global::<Updater>()
        .map(|u| u.phase.clone())
        .unwrap_or_default()
}

fn set_phase(phase: Phase, cx: &mut App) {
    cx.default_global::<Updater>();
    cx.update_global::<Updater, _>(|u, _| u.phase = phase);
}

fn generation(cx: &App) -> u64 {
    cx.try_global::<Updater>().map_or(0, |u| u.generation)
}

/// Starts the updater: cleans up after an earlier update and schedules
/// the automatic checks.
pub fn init(cx: &mut App) {
    cx.set_global(Updater::default());
    cx.background_executor()
        .spawn(async {
            if let Some(layout) = updater::install::running_layout() {
                updater::install::cleanup_leftovers(layout.target());
            }
        })
        .detach();
    let timer = cx.spawn(async move |cx| {
        cx.background_executor().timer(FIRST_CHECK).await;
        loop {
            cx.update(|cx| {
                if ui_prefs(cx).general.check_for_updates {
                    check(None, cx);
                }
            });
            cx.background_executor()
                .timer(Duration::from_secs(CHECK_INTERVAL_HOURS * 3600))
                .await;
        }
    });
    cx.update_global::<Updater, _>(|u, _| u._timer = Some(timer));
}

/// The GitHub token for github.com, as the Pull Requests panel finds it.
/// Blocking.
fn github_token() -> Option<String> {
    let saved = crate::pr::token_store::load(ProviderKind::GitHub, "github.com");
    match forge::auth::find(ProviderKind::GitHub, "github.com", saved.as_deref(), None) {
        Ok(Some((forge::auth::Credentials::Bearer(t), _))) => Some(t),
        Ok(Some((forge::auth::Credentials::Basic { secret, .. }, _))) => Some(secret),
        _ => None,
    }
}

/// Folder for downloaded updates.
fn download_dir() -> PathBuf {
    dirs::cache_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join(updater::install::BUNDLE_ID)
        .join("updates")
}

/// Removes downloads other than `keep`.
fn prune_downloads(dir: &std::path::Path, keep: &std::path::Path) {
    if let Ok(entries) = std::fs::read_dir(dir) {
        for e in entries.flatten() {
            if e.path() != keep && e.file_type().is_ok_and(|t| t.is_file()) {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }
}

/// What a check found (background part).
enum Found {
    Nothing,
    Download(Update, String),
    Manual(Update, String),
}

fn look(channel: Channel) -> Result<Found, Error> {
    let token = github_token().ok_or(Error::NoToken)?;
    let client = Client::new(Source::default(), &token);
    let releases = client.releases()?;
    let suffix = updater::install::asset_suffix_here();
    let Some(update) = release::pick(&releases, channel, &current_version(), &suffix) else {
        return Ok(Found::Nothing);
    };
    Ok(match updater::install::installable() {
        Ok(_) => Found::Download(update, token),
        Err(e) => Found::Manual(update, manual_reason(&e)),
    })
}

/// Why this copy can't install updates itself, for the user.
fn manual_reason(e: &Error) -> String {
    match e {
        Error::NotBundled if cfg!(target_os = "macos") => "This copy runs outside Fuji.app, so download the new version yourself.".into(),
        Error::NotBundled => "This copy wasn't installed from a Fuji release, so download the new version yourself.".into(),
        Error::Packaged => "Fuji was installed with a package. Download the new package and install it the same way.".into(),
        Error::Unsigned => "This copy isn't signed, so it can't check the update's signature. Download the new version yourself.".into(),
        Error::NotWritable(dir) if cfg!(target_os = "macos") => format!("Fuji can't write to {dir}. Move Fuji.app to a folder you can write to, or download the new version yourself."),
        Error::NotWritable(dir) => format!("Fuji can't write to {dir}, so download the new version yourself."),
        other => other.to_string(),
    }
}

/// Text for an error, for the user.
pub fn error_text(e: &Error) -> String {
    match e {
        Error::NoToken => no_token_text().into(),
        Error::NotFound(slug) => format!(
            "GitHub has no {slug} that your token can see. The token needs read access to it."
        ),
        other => {
            let mut s = other.to_string();
            if let Some(first) = s.get(..1) {
                s = first.to_uppercase() + &s[1..];
            }
            s
        }
    }
}

/// The notice when there is no GitHub token.
pub fn no_token_text() -> &'static str {
    "Fuji's releases are in a private GitHub repository, so updates need a GitHub token: \
     sign in to GitHub in a repository's Pull Requests tab, set GITHUB_TOKEN, or keep one in \
     git's credential helper."
}

/// Checks for an update. `origin` is the window of a manual check (Fuji ▸
/// Check for Updates…), which always gets an answer; automatic checks only
/// speak up when an update is ready.
pub fn check(origin: Option<AnyWindowHandle>, cx: &mut App) {
    let now = phase(cx);
    if now.busy() {
        if let Some(w) = origin {
            notify(
                Some(w),
                Notification::info(status_text(&now)).title("Updates"),
                cx,
            );
        }
        return;
    }
    if let Phase::Installed { version, .. } = &now {
        if origin.is_some() {
            let v = version.clone();
            notify(origin, installed_note(&v), cx);
        }
        return;
    }
    let channel = ui_prefs(cx).general.update_channel;
    cx.default_global::<Updater>();
    let my_gen = cx.update_global::<Updater, _>(|u, _| {
        u.generation += 1;
        u.generation
    });
    let previous = now;
    set_phase(Phase::Checking, cx);

    let task = cx.spawn(async move |cx| {
        let bg = cx.background_executor().clone();
        let found = bg.spawn(async move { look(channel) }).await;
        let stale = |cx: &mut gpui_kit::AsyncApp| cx.update(|cx| generation(cx) != my_gen);
        if stale(cx) {
            return;
        }
        let (update, token) = match found {
            Err(Error::NoToken) => {
                cx.update(|cx| {
                    set_phase(Phase::NoToken, cx);
                    if origin.is_some() {
                        notify(
                            origin,
                            Notification::warning(no_token_text()).title("Can't check for updates"),
                            cx,
                        );
                    }
                });
                return;
            }
            Err(e) => {
                cx.update(|cx| {
                    set_phase(Phase::Failed(error_text(&e)), cx);
                    if origin.is_some() {
                        notify(
                            origin,
                            Notification::error(error_text(&e)).title("Can't check for updates"),
                            cx,
                        );
                    }
                });
                return;
            }
            Ok(Found::Nothing) => {
                cx.update(|cx| {
                    let at = chrono::Local::now().format("%H:%M").to_string();
                    set_phase(Phase::UpToDate { at }, cx);
                    if origin.is_some() {
                        notify(
                            origin,
                            Notification::success(format!(
                                "Fuji {} is the newest version on the {} channel.",
                                current_version(),
                                channel.label()
                            ))
                            .title("You're up to date"),
                            cx,
                        );
                    }
                });
                return;
            }
            Ok(Found::Manual(update, reason)) => {
                cx.update(|cx| {
                    let announce = should_announce(origin, &update.version, cx);
                    set_phase(
                        Phase::Manual {
                            update: update.clone(),
                            reason: reason.clone(),
                        },
                        cx,
                    );
                    if announce {
                        notify(origin, manual_note(&update, &reason), cx);
                    }
                });
                return;
            }
            Ok(Found::Download(update, token)) => (update, token),
        };

        // Already downloaded by an earlier check.
        if let Phase::Ready { update: ready, zip } = &previous
            && ready.version == update.version
            && zip.is_file()
        {
            cx.update(|cx| {
                set_phase(previous.clone(), cx);
                if origin.is_some() {
                    notify(origin, ready_note(&update.version), cx);
                }
            });
            return;
        }

        let done = Arc::new(AtomicU64::new(0));
        let total = Arc::new(AtomicU64::new(update.archive.size));
        cx.update(|cx| {
            set_phase(
                Phase::Downloading {
                    version: update.version.clone(),
                    done: 0,
                    total: update.archive.size,
                },
                cx,
            )
        });
        let download = {
            let (update, done, total) = (update.clone(), done.clone(), total.clone());
            bg.spawn(async move {
                let client = Client::new(Source::default(), &token);
                let dir = download_dir();
                let zip = release::fetch_verified(&client, &update, &dir, &mut |d, t| {
                    done.store(d, Ordering::Relaxed);
                    if t > 0 {
                        total.store(t, Ordering::Relaxed);
                    }
                })?;
                prune_downloads(&dir, &zip);
                Ok::<_, Error>(zip)
            })
        };
        // Show progress while the download runs.
        let progress = {
            let (version, done, total) = (update.version.clone(), done.clone(), total.clone());
            cx.spawn(async move |cx| {
                loop {
                    cx.background_executor()
                        .timer(Duration::from_millis(300))
                        .await;
                    let go_on = cx.update(|cx| {
                        if generation(cx) != my_gen
                            || !matches!(phase(cx), Phase::Downloading { .. })
                        {
                            return false;
                        }
                        set_phase(
                            Phase::Downloading {
                                version: version.clone(),
                                done: done.load(Ordering::Relaxed),
                                total: total.load(Ordering::Relaxed),
                            },
                            cx,
                        );
                        true
                    });
                    if !go_on {
                        break;
                    }
                }
            })
        };
        let result = download.await;
        drop(progress);
        if stale(cx) {
            return;
        }
        cx.update(|cx| match result {
            Ok(zip) => {
                let announce = should_announce(origin, &update.version, cx);
                let version = update.version.clone();
                set_phase(Phase::Ready { update, zip }, cx);
                if announce {
                    notify(origin, ready_note(&version), cx);
                }
            }
            Err(e) => {
                set_phase(Phase::Failed(error_text(&e)), cx);
                if origin.is_some() {
                    notify(
                        origin,
                        Notification::error(error_text(&e)).title("Couldn't download the update"),
                        cx,
                    );
                }
            }
        });
    });
    cx.update_global::<Updater, _>(|u, _| u._check = Some(task));
}

/// A manual check always answers; an automatic one announces each version
/// once.
fn should_announce(origin: Option<AnyWindowHandle>, version: &Version, cx: &mut App) -> bool {
    if origin.is_some() {
        return true;
    }
    cx.update_global::<Updater, _>(|u, _| {
        if u.announced.as_ref() == Some(version) {
            false
        } else {
            u.announced = Some(version.clone());
            true
        }
    })
}

/// Settings ▸ General ▸ Updates: the channel changed. Drops what the old
/// channel found and checks again.
pub fn channel_changed(cx: &mut App) {
    if matches!(
        phase(cx),
        Phase::Installing { .. } | Phase::Installed { .. }
    ) {
        return;
    }
    cx.default_global::<Updater>();
    cx.update_global::<Updater, _>(|u, _| {
        u.generation += 1;
        u.announced = None;
        u._check = None;
    });
    set_phase(Phase::Idle, cx);
    check(None, cx);
}

/// Restart to Update: installs the downloaded update and reopens Fuji.
pub fn restart_to_update(origin: Option<AnyWindowHandle>, cx: &mut App) {
    match phase(cx) {
        Phase::Ready { update, zip } => install(update, zip, origin, cx),
        Phase::Installed { staging, .. } => relaunch(staging, origin, cx),
        Phase::Manual { update, .. } => cx.open_url(&update.page),
        Phase::Installing { .. } => {}
        _ => check(origin.or_else(|| crate::workspace::primary_window(cx)), cx),
    }
}

fn install(update: Update, zip: PathBuf, origin: Option<AnyWindowHandle>, cx: &mut App) {
    let version = update.version.clone();
    set_phase(
        Phase::Installing {
            version: version.clone(),
        },
        cx,
    );
    let task = cx.spawn(async move |cx| {
        let result = cx
            .background_executor()
            .spawn({
                let version = version.clone();
                async move {
                    let to = updater::install::installable()?;
                    updater::install::install(&zip, &to, &version)
                }
            })
            .await;
        cx.update(|cx| match result {
            Ok(staging) => {
                set_phase(
                    Phase::Installed {
                        version: version.clone(),
                        staging: staging.clone(),
                    },
                    cx,
                );
                relaunch(staging, origin, cx);
            }
            Err(e) => {
                set_phase(Phase::Failed(error_text(&e)), cx);
                notify(
                    origin,
                    Notification::error(error_text(&e)).title("Couldn't install the update"),
                    cx,
                );
            }
        });
    });
    cx.update_global::<Updater, _>(|u, _| u._check = Some(task));
}

/// Starts the helper that reopens Fuji, then quits (asking about unsaved
/// files first; a cancelled quit keeps the new version for next launch).
fn relaunch(staging: PathBuf, origin: Option<AnyWindowHandle>, cx: &mut App) {
    let Some(layout) = updater::install::running_layout() else {
        return;
    };
    match updater::install::relaunch_after_exit(std::process::id(), &layout, &staging) {
        Ok(()) => crate::workspace::request_quit(cx),
        Err(e) => notify(
            origin,
            Notification::warning(format!(
                "{}. Quit and reopen Fuji to finish.",
                error_text(&e)
            ))
            .title("Update installed"),
            cx,
        ),
    }
}

/// One line about `phase` for Settings.
pub fn status_text(phase: &Phase) -> String {
    match phase {
        Phase::Idle => "Not checked yet.".into(),
        Phase::Checking => "Checking for updates…".into(),
        Phase::UpToDate { at } => format!("Up to date. Last checked at {at}."),
        Phase::NoToken => no_token_text().into(),
        Phase::Downloading {
            version,
            done,
            total,
        } => {
            if *total > 0 {
                let pct = (*done as f64 / *total as f64 * 100.0).clamp(0.0, 100.0);
                format!("Downloading Fuji {version}… {pct:.0}%")
            } else {
                format!("Downloading Fuji {version}…")
            }
        }
        Phase::Ready { update, .. } => {
            format!("Fuji {} is ready. Restart to install it.", update.version)
        }
        Phase::Manual { update, reason } => {
            format!("Fuji {} is available. {reason}", update.version)
        }
        Phase::Installing { version } => format!("Installing Fuji {version}…"),
        Phase::Installed { version, .. } => {
            format!("Fuji {version} is installed. Quit and reopen Fuji to use it.")
        }
        Phase::Failed(e) => e.clone(),
    }
}

fn ready_note(version: &Version) -> Notification {
    Notification::info(format!(
        "Fuji {version} has been downloaded. Restart to install it."
    ))
    .title("Update ready")
    .id::<UpdateNote>()
    .action(|_, _, _| {
        Button::new("restart-to-update")
            .primary()
            .label("Restart to Update")
            .on_click(|_, window, cx| {
                restart_to_update(Some(window.window_handle()), cx);
            })
    })
}

fn manual_note(update: &Update, reason: &str) -> Notification {
    let page = update.page.clone();
    Notification::info(format!("Fuji {} is available. {reason}", update.version))
        .title("Update available")
        .id::<UpdateNote>()
        .action(move |_, _, _| {
            let page = page.clone();
            Button::new("open-release")
                .primary()
                .label("Open Release Page")
                .on_click(move |_, _, cx| cx.open_url(&page))
        })
}

fn installed_note(version: &Version) -> Notification {
    Notification::info(format!(
        "Fuji {version} is installed. Quit and reopen Fuji to use it."
    ))
    .title("Update installed")
    .id::<UpdateNote>()
}

/// Notification id: update notes replace each other.
struct UpdateNote;

/// Shows `note` in `window`, or the primary window.
fn notify(window: Option<AnyWindowHandle>, note: Notification, cx: &mut App) {
    let Some(w) = window.or_else(|| crate::workspace::primary_window(cx)) else {
        return;
    };
    let _ = w.update(cx, |_, window, cx| window.push_notification(note, cx));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn update(v: &str) -> Update {
        Update {
            version: Version::parse(v).unwrap(),
            tag: format!("v{v}"),
            prerelease: false,
            notes: String::new(),
            page: "https://github.com/mizzion-work/fuji/releases/tag/v1".into(),
            archive: release::Asset {
                id: 1,
                name: "Fuji.zip".into(),
                size: 1,
                url: "u".into(),
            },
            checksum: None,
        }
    }

    #[test]
    fn status_lines() {
        assert_eq!(
            status_text(&Phase::Downloading {
                version: Version::new(1, 2, 0),
                done: 50,
                total: 200
            }),
            "Downloading Fuji 1.2.0… 25%"
        );
        assert_eq!(
            status_text(&Phase::Ready {
                update: update("1.2.0"),
                zip: PathBuf::from("/tmp/x.zip")
            }),
            "Fuji 1.2.0 is ready. Restart to install it."
        );
        assert!(status_text(&Phase::NoToken).contains("private GitHub repository"));
        assert!(Phase::Checking.busy());
        assert!(!Phase::NoToken.busy());
    }

    #[test]
    fn error_lines() {
        assert!(error_text(&Error::NoToken).contains("GITHUB_TOKEN"));
        assert!(error_text(&Error::NotFound("mizzion-work/fuji".into())).contains("read access"));
        assert_eq!(
            error_text(&Error::RateLimited),
            "GitHub rate limit reached, try again later"
        );
        assert!(
            manual_reason(&Error::NotWritable("/Applications".into())).contains("/Applications")
        );
    }

    #[test]
    fn version_is_the_crate_version() {
        assert_eq!(current_version().to_string(), env!("CARGO_PKG_VERSION"));
    }
}
