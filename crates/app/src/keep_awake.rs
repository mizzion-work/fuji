//! Keeps the computer from sleeping while agents work (Settings ▸ Mobile),
//! so a paired phone can still reach it. Idle sleep only: closing a laptop's
//! lid still sleeps it, and the display may still turn off.
//!
//! - macOS: `caffeinate -i -w <fuji's pid>` (ends with Fuji even if it crashes).
//! - Linux: `systemd-inhibit --what=idle:sleep … tail --pid=<fuji's pid>`,
//!   when systemd-inhibit exists (also ends with Fuji).
//! - Windows: `SetThreadExecutionState` on a thread of its own.

/// Holds the computer awake until dropped.
pub struct Awake {
    #[cfg(unix)]
    child: Option<std::process::Child>,
    #[cfg(windows)]
    stop: Option<std::sync::mpsc::Sender<()>>,
}

impl Awake {
    /// Starts holding. Never fails: a missing tool just means no hold.
    pub fn start() -> Awake {
        #[cfg(target_os = "macos")]
        {
            let child = std::process::Command::new("/usr/bin/caffeinate")
                .args(["-i", "-w", &std::process::id().to_string()])
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .map_err(|e| log::warn!("keep awake: caffeinate: {e}"))
                .ok();
            Awake { child }
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            let child = std::process::Command::new("systemd-inhibit")
                .args([
                    "--what=idle:sleep",
                    "--who=Fuji",
                    "--why=Agents are working",
                    "--mode=block",
                    "tail",
                    &format!("--pid={}", std::process::id()),
                    "-f",
                    "/dev/null",
                ])
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .map_err(|e| log::info!("keep awake: systemd-inhibit: {e}"))
                .ok();
            Awake { child }
        }
        #[cfg(windows)]
        {
            use windows_sys::Win32::System::Power::{
                ES_CONTINUOUS, ES_SYSTEM_REQUIRED, SetThreadExecutionState,
            };
            let (tx, rx) = std::sync::mpsc::channel::<()>();
            let spawned = std::thread::Builder::new()
                .name("fuji-keep-awake".into())
                .spawn(move || {
                    // The state belongs to this thread, so it waits here.
                    unsafe { SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED) };
                    let _ = rx.recv();
                    unsafe { SetThreadExecutionState(ES_CONTINUOUS) };
                });
            Awake {
                stop: spawned.is_ok().then_some(tx),
            }
        }
    }
}

impl Drop for Awake {
    fn drop(&mut self) {
        #[cfg(unix)]
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        #[cfg(windows)]
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
    }
}
