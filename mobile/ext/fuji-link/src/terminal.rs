//! Terminals on the computer, kept attached: each [`Session`] is a task that
//! attaches, passes output on, and attaches again when the connection drops
//! (the phone slept, or changed network). The shell runs on the computer and
//! doesn't notice.
//!
//! What is typed goes into a channel right away, on the caller's thread, so
//! keys stay in order. What is typed while there is no connection is
//! refused, never kept for later: a command must not run when nobody is
//! looking any more.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use remote::Error;
use remote::client::{Client, Terminal};
use remote::proto::{TerminalEvent, TerminalInput};
use serde::Serialize;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

/// Events waiting for the app; when full, Fuji waits (and sends the screen
/// anew when that takes long).
const EVENT_BUFFER: usize = 64;
/// How much output goes to the app at once.
const MAX_BATCH: usize = 256 * 1024;
/// How long Fuji has to answer after the app comes back.
const CHECK_WAIT: Duration = Duration::from_secs(4);
/// How often to ask whether Fuji is still there: a frozen screen looks like
/// a quiet program, and QUIC alone takes much longer to tell.
const CHECK_EVERY: Duration = Duration::from_secs(10);
const FIRST_RETRY: Duration = Duration::from_secs(1);
const MAX_RETRY: Duration = Duration::from_secs(15);

/// What the app gets (`src/terminal.ts` has the same shape).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Update {
    /// Clear and show this: the terminal as it is now.
    Screen {
        data: String,
    },
    Output {
        data: String,
    },
    /// The program ended.
    Exited {
        label: String,
    },
    /// No connection; it is tried again until it works.
    Reconnecting {
        message: String,
    },
    /// Over for good: closed, or not allowed any more. Last.
    Ended {
        message: String,
    },
}

enum Command {
    Input(String),
    Resize(u16, u16),
    /// The app is in front again, or the network changed: is the connection
    /// still there?
    Wake,
}

struct Session {
    commands: mpsc::UnboundedSender<Command>,
    updates: Arc<tokio::sync::Mutex<mpsc::Receiver<Update>>>,
    connected: Arc<AtomicBool>,
    task: JoinHandle<()>,
}

impl Drop for Session {
    fn drop(&mut self) {
        // Ends the stream; Fuji gives the terminal its own size back.
        self.task.abort();
    }
}

/// The app's attached terminals, by handle.
#[derive(Default)]
pub struct Sessions {
    next: AtomicU32,
    open: Mutex<HashMap<u32, Session>>,
}

impl Sessions {
    /// Attaches to terminal `id` in the background (inside a tokio runtime);
    /// the handle for the other calls.
    pub fn attach(&self, client: Arc<Client>, id: u64, cols: u16, rows: u16) -> u32 {
        let handle = self.next.fetch_add(1, Ordering::Relaxed) + 1;
        let (commands, commands_rx) = mpsc::unbounded_channel();
        let (updates_tx, updates) = mpsc::channel(EVENT_BUFFER);
        let connected = Arc::new(AtomicBool::new(false));
        let task = tokio::spawn(keep_attached(
            client,
            id,
            (cols, rows),
            commands_rx,
            updates_tx,
            connected.clone(),
        ));
        self.open.lock().unwrap().insert(
            handle,
            Session {
                commands,
                updates: Arc::new(tokio::sync::Mutex::new(updates)),
                connected,
                task,
            },
        );
        handle
    }

    /// The next updates, oldest first, with adjoining output joined; empty
    /// once the session is over or was detached.
    pub async fn next(&self, handle: u32) -> Vec<Update> {
        let updates = {
            let open = self.open.lock().unwrap();
            let Some(s) = open.get(&handle) else {
                return Vec::new();
            };
            s.updates.clone()
        };
        let mut rx = updates.lock().await;
        let Some(first) = rx.recv().await else {
            return Vec::new();
        };
        let mut size = 0;
        let mut out = vec![first];
        while size < MAX_BATCH
            && let Ok(u) = rx.try_recv()
        {
            match (out.last_mut(), u) {
                (
                    Some(Update::Output { data } | Update::Screen { data }),
                    Update::Output { data: more },
                ) => {
                    size += more.len();
                    data.push_str(&more);
                }
                (_, u) => out.push(u),
            }
        }
        out
    }

    /// Types `data`; false when there is no connection to type into.
    pub fn input(&self, handle: u32, data: String) -> bool {
        self.command(handle, |s| {
            s.connected.load(Ordering::Acquire) && s.commands.send(Command::Input(data)).is_ok()
        })
    }

    pub fn resize(&self, handle: u32, cols: u16, rows: u16) {
        self.command(handle, |s| {
            s.commands.send(Command::Resize(cols, rows)).is_ok()
        });
    }

    pub fn wake(&self, handle: u32) {
        self.command(handle, |s| s.commands.send(Command::Wake).is_ok());
    }

    /// Stops showing the terminal; it goes on on the computer.
    pub fn detach(&self, handle: u32) {
        let gone = self.open.lock().unwrap().remove(&handle);
        drop(gone);
    }

    pub fn detach_all(&self) {
        let gone = std::mem::take(&mut *self.open.lock().unwrap());
        drop(gone);
    }

    fn command(&self, handle: u32, f: impl FnOnce(&Session) -> bool) -> bool {
        self.open.lock().unwrap().get(&handle).is_some_and(f)
    }
}

/// Why [`run`] stopped.
enum Stop {
    /// The connection went: attach again.
    Lost,
    Over,
}

async fn keep_attached(
    client: Arc<Client>,
    id: u64,
    mut size: (u16, u16),
    mut commands: mpsc::UnboundedReceiver<Command>,
    updates: mpsc::Sender<Update>,
    connected: Arc<AtomicBool>,
) {
    let mut retry = FIRST_RETRY;
    loop {
        let message = match client.attach_terminal(id, size.0, size.1).await {
            Ok(terminal) => {
                retry = FIRST_RETRY;
                connected.store(true, Ordering::Release);
                let stop = run(&client, terminal, &mut size, &mut commands, &updates).await;
                connected.store(false, Ordering::Release);
                // Typed as the connection went, not sent: refused too.
                while let Ok(c) = commands.try_recv() {
                    if let Command::Resize(cols, rows) = c {
                        size = (cols, rows);
                    }
                }
                match stop {
                    Stop::Over => return,
                    Stop::Lost => format!("Lost the connection to {}.", client.computer().name),
                }
            }
            Err(Error::Net(m)) => {
                client.reset().await;
                m
            }
            // Fuji's own answer: closed, or not allowed.
            Err(e) => {
                let message = match e {
                    Error::Remote(m) => m,
                    e => e.to_string(),
                };
                let _ = updates.send(Update::Ended { message }).await;
                return;
            }
        };
        if updates
            .send(Update::Reconnecting { message })
            .await
            .is_err()
        {
            return;
        }
        // Wait, but not when the app just came back.
        let wait = tokio::time::sleep(retry);
        tokio::pin!(wait);
        loop {
            tokio::select! {
                _ = &mut wait => break,
                c = commands.recv() => match c {
                    None => return,
                    Some(Command::Resize(cols, rows)) => size = (cols, rows),
                    Some(Command::Wake) => {
                        retry = FIRST_RETRY;
                        break;
                    }
                    Some(Command::Input(_)) => {}
                },
            }
        }
        retry = (retry * 2).min(MAX_RETRY);
    }
}

/// Passes output and keys on until the terminal or the connection ends.
async fn run(
    client: &Client,
    terminal: Terminal,
    size: &mut (u16, u16),
    commands: &mut mpsc::UnboundedReceiver<Command>,
    updates: &mpsc::Sender<Update>,
) -> Stop {
    let Terminal {
        mut output,
        mut input,
    } = terminal;
    let read = async {
        while let Some(e) = output.next().await {
            let update = match e {
                TerminalEvent::Screen { data } => Update::Screen { data },
                TerminalEvent::Output { data } => Update::Output { data },
                TerminalEvent::Exited { label } => Update::Exited { label },
                TerminalEvent::Ended { message } => {
                    let _ = updates.send(Update::Ended { message }).await;
                    return Stop::Over;
                }
                TerminalEvent::Unknown => continue,
            };
            if updates.send(update).await.is_err() {
                return Stop::Over;
            }
        }
        Stop::Lost
    };
    let write = async {
        let mut checks = tokio::time::interval(CHECK_EVERY);
        checks.reset();
        loop {
            let c = tokio::select! {
                c = commands.recv() => match c {
                    Some(c) => c,
                    None => return Stop::Over,
                },
                _ = checks.tick() => Command::Wake,
            };
            let message = match c {
                Command::Input(data) => TerminalInput::Data { data },
                Command::Resize(cols, rows) => {
                    *size = (cols, rows);
                    TerminalInput::Resize { cols, rows }
                }
                Command::Wake => {
                    if client.check(CHECK_WAIT).await {
                        continue;
                    }
                    return Stop::Lost;
                }
            };
            if input.send(&message).await.is_err() {
                return Stop::Lost;
            }
        }
    };
    // The read side first: it has the reason when Fuji ends the terminal.
    tokio::select! {
        biased;
        s = read => s,
        s = write => s,
    }
}
