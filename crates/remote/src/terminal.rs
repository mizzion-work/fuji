//! Terminals on a paired phone: which ones there are, who may use them, and
//! the output on its way to a phone.
//!
//! The PTYs are the app's ([`Shell`]). Two kinds reach a phone: Fuji's own
//! terminal tabs, which the host only holds weakly (closing the tab ends
//! them, a phone leaving doesn't), and shells a phone opened, which the host
//! owns and ends when terminal access is turned off or the phone is removed.
//!
//! Access is one value: the [`Opener`] is there while Settings ▸ Mobile ▸
//! Terminal is on. Every request checks it, and every open stream is told
//! when it, or the paired phones, change.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex, Weak};

use tokio::sync::{Notify, watch};

use crate::proto::{TerminalEvent, TerminalInfo, TerminalsView};

/// Output waiting for a slow phone; past this it gets the screen anew.
const MAX_BACKLOG: usize = 512 * 1024;
/// Shells phones can have open at once.
const MAX_SHELLS: usize = 16;

pub const OFF: &str =
    "Terminal access is off. Turn on Settings ▸ Mobile ▸ Terminal in Fuji on the computer.";
const GONE: &str = "That terminal is closed.";
pub const NOT_PAIRED: &str = "This phone isn't paired with Fuji any more.";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Size {
    pub cols: u16,
    pub rows: u16,
}

impl Size {
    /// A size a phone sent, kept to what a terminal can be.
    pub fn from_phone(cols: u16, rows: u16) -> Size {
        Size {
            cols: cols.clamp(2, 500),
            rows: rows.clamp(1, 300),
        }
    }
}

/// An id for a new terminal, unique across restarts: a phone that comes
/// back after Fuji restarted must not land in another terminal.
pub fn next_id() -> u64 {
    static NEXT: LazyLock<AtomicU64> = LazyLock::new(|| {
        let mut b = [0u8; 4];
        getrandom::fill(&mut b).expect("the system has randomness");
        // 32 random bits, then 20 to count with: below 2^53 for JavaScript.
        AtomicU64::new((u64::from(u32::from_be_bytes(b)) << 20) + 1)
    });
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// One terminal, as the host uses it. Each phone looking at it is a [`Feed`].
pub trait Shell: Send + Sync {
    fn id(&self) -> u64;
    /// Shows the terminal on `feed` at `size`: the screen now, then output.
    fn attach(&self, feed: Arc<Feed>, size: Size);
    fn resize(&self, feed: u64, size: Size);
    /// Puts the whole screen on the feed again (it fell behind).
    fn refresh(&self, feed: u64);
    fn detach(&self, feed: u64);
    fn input(&self, data: String);
    /// How the program ended, once it has.
    fn ended(&self) -> Option<String>;
}

/// Starts a login shell in a folder.
pub type Opener = Arc<dyn Fn(PathBuf, Size) -> Result<Arc<dyn Shell>, String> + Send + Sync>;

/// One of Fuji's own terminal tabs.
#[derive(Clone)]
pub struct Tab {
    pub info: TerminalInfo,
    pub shell: Weak<dyn Shell>,
}

/// The way from a terminal to one phone. Filled from the terminal's reader
/// thread, which never waits for it.
pub struct Feed {
    id: u64,
    queue: Mutex<Queue>,
    ready: Notify,
}

#[derive(Default)]
struct Queue {
    events: VecDeque<TerminalEvent>,
    bytes: usize,
    behind: bool,
}

/// What [`Feed::next`] brings.
#[derive(Debug, PartialEq, Eq)]
pub enum Next {
    Event(TerminalEvent),
    /// Output was dropped: ask for a [`Shell::refresh`].
    Behind,
}

impl Feed {
    pub fn new() -> Arc<Feed> {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Arc::new(Feed {
            id: NEXT.fetch_add(1, Ordering::Relaxed),
            queue: Mutex::default(),
            ready: Notify::new(),
        })
    }

    pub fn id(&self) -> u64 {
        self.id
    }

    /// The whole screen: what waited before it is out of date.
    pub fn screen(&self, data: String) {
        let mut q = self.queue.lock().unwrap();
        q.events.retain(|e| {
            !matches!(
                e,
                TerminalEvent::Screen { .. } | TerminalEvent::Output { .. }
            )
        });
        q.behind = false;
        q.bytes = data.len();
        q.events.push_front(TerminalEvent::Screen { data });
        drop(q);
        self.ready.notify_one();
    }

    pub fn output(&self, text: &str) {
        if text.is_empty() {
            return;
        }
        let mut q = self.queue.lock().unwrap();
        // The screen to come has it.
        if q.behind {
            return;
        }
        if q.bytes + text.len() > MAX_BACKLOG && q.bytes > 0 {
            q.events.retain(|e| {
                !matches!(
                    e,
                    TerminalEvent::Screen { .. } | TerminalEvent::Output { .. }
                )
            });
            q.bytes = 0;
            q.behind = true;
        } else {
            q.bytes += text.len();
            match q.events.back_mut() {
                Some(TerminalEvent::Output { data }) => data.push_str(text),
                _ => q
                    .events
                    .push_back(TerminalEvent::Output { data: text.into() }),
            }
        }
        drop(q);
        self.ready.notify_one();
    }

    /// The program or the terminal ended.
    pub fn end(&self, event: TerminalEvent) {
        self.queue.lock().unwrap().events.push_back(event);
        self.ready.notify_one();
    }

    fn try_next(&self) -> Option<Next> {
        let mut q = self.queue.lock().unwrap();
        if q.behind {
            q.behind = false;
            return Some(Next::Behind);
        }
        let e = q.events.pop_front()?;
        if let TerminalEvent::Screen { data } | TerminalEvent::Output { data } = &e {
            q.bytes = q.bytes.saturating_sub(data.len());
        }
        Some(Next::Event(e))
    }

    /// For the one task that writes to the phone.
    pub async fn next(&self) -> Next {
        loop {
            if let Some(n) = self.try_next() {
                return n;
            }
            self.ready.notified().await;
        }
    }
}

struct Owned {
    shell: Arc<dyn Shell>,
    /// The phone that opened it.
    device: String,
    token: String,
    place: String,
}

#[derive(Default)]
struct State {
    opener: Option<Opener>,
    tabs: Vec<Tab>,
    shells: Vec<Owned>,
}

/// The host's terminals.
pub(crate) struct Terminals {
    state: Mutex<State>,
    /// One shell opens at a time, so a repeated request finds the first.
    opening: Mutex<()>,
    /// Bumped when access or the paired phones change.
    changed: watch::Sender<u64>,
    in_use: AtomicUsize,
}

impl Default for Terminals {
    fn default() -> Self {
        Terminals {
            state: Mutex::default(),
            opening: Mutex::new(()),
            changed: watch::channel(0).0,
            in_use: AtomicUsize::new(0),
        }
    }
}

impl Terminals {
    /// Allows terminals (with a way to open shells) or, with `None`, ends
    /// every phone's use of them and the shells phones opened.
    pub fn allow(&self, opener: Option<Opener>) {
        let ended = {
            let mut s = self.state.lock().unwrap();
            s.opener = opener;
            if s.opener.is_none() {
                s.tabs.clear();
                std::mem::take(&mut s.shells)
            } else {
                Vec::new()
            }
        };
        self.changed.send_modify(|n| *n += 1);
        drop(ended);
    }

    /// The paired phones changed: shells of phones that are gone end.
    pub fn devices_changed(&self, paired: impl Fn(&str) -> bool) {
        let ended = {
            let mut s = self.state.lock().unwrap();
            let (keep, ended) = std::mem::take(&mut s.shells)
                .into_iter()
                .partition(|o: &Owned| paired(&o.device));
            s.shells = keep;
            let ended: Vec<Owned> = ended;
            ended
        };
        self.changed.send_modify(|n| *n += 1);
        drop(ended);
    }

    pub fn set_tabs(&self, tabs: Vec<Tab>) {
        let mut s = self.state.lock().unwrap();
        if s.opener.is_some() {
            s.tabs = tabs;
        }
    }

    pub fn allowed(&self) -> bool {
        self.state.lock().unwrap().opener.is_some()
    }

    pub fn watch(&self) -> watch::Receiver<u64> {
        self.changed.subscribe()
    }

    /// Phones looking at a terminal now, and shells phones opened.
    pub fn counts(&self) -> (usize, usize) {
        let s = self.state.lock().unwrap();
        let open = s
            .shells
            .iter()
            .filter(|o| o.shell.ended().is_none())
            .count();
        (self.in_use.load(Ordering::Relaxed), open)
    }

    pub fn list(&self) -> TerminalsView {
        let mut s = self.state.lock().unwrap();
        s.shells.retain(|o| o.shell.ended().is_none());
        let tabs = s
            .tabs
            .iter()
            .filter(|t| t.shell.strong_count() > 0)
            .map(|t| t.info.clone());
        let shells = s.shells.iter().map(|o| TerminalInfo {
            id: o.shell.id(),
            name: "Shell".into(),
            place: o.place.clone(),
            glyph: "◦".into(),
            label: "open".into(),
            agent: false,
            phone: true,
        });
        TerminalsView {
            allowed: s.opener.is_some(),
            terminals: tabs.chain(shells).collect(),
        }
    }

    /// Opens a shell for `device`; its id. `paired` is asked again once the
    /// shell runs, so one opened while the phone is being removed ends.
    pub fn open(
        &self,
        device: &str,
        paired: impl Fn(&str) -> bool,
        token: &str,
        cwd: PathBuf,
        place: String,
        size: Size,
    ) -> Result<u64, String> {
        let _one = self.opening.lock().unwrap();
        let opener = {
            let mut s = self.state.lock().unwrap();
            let opener = s.opener.clone().ok_or(OFF)?;
            let again = |o: &&Owned| o.device == device && o.token == token;
            if let Some(o) = s.shells.iter().find(again) {
                return Ok(o.shell.id());
            }
            s.shells.retain(|o| o.shell.ended().is_none());
            if s.shells.len() >= MAX_SHELLS {
                return Err(format!(
                    "{MAX_SHELLS} shells are open from phones already. End one first."
                ));
            }
            opener
        };
        let shell = opener(cwd, size)?;
        let id = shell.id();
        let mut s = self.state.lock().unwrap();
        if s.opener.is_none() {
            return Err(OFF.into());
        }
        if !paired(device) {
            return Err(NOT_PAIRED.into());
        }
        s.shells.push(Owned {
            shell,
            device: device.into(),
            token: token.into(),
            place,
        });
        Ok(id)
    }

    /// Ends a shell a phone opened.
    pub fn close(&self, id: u64) -> Result<(), String> {
        let ended = {
            let mut s = self.state.lock().unwrap();
            if s.opener.is_none() {
                return Err(OFF.into());
            }
            if s.tabs.iter().any(|t| t.info.id == id) {
                return Err("Close this terminal in Fuji on the computer.".into());
            }
            let at = s.shells.iter().position(|o| o.shell.id() == id);
            at.map(|i| s.shells.remove(i))
        };
        // Closed already: that is what was asked.
        drop(ended);
        Ok(())
    }

    fn find(&self, id: u64) -> Result<Weak<dyn Shell>, String> {
        let s = self.state.lock().unwrap();
        if s.opener.is_none() {
            return Err(OFF.into());
        }
        if let Some(o) = s.shells.iter().find(|o| o.shell.id() == id) {
            return Ok(Arc::downgrade(&o.shell));
        }
        s.tabs
            .iter()
            .find(|t| t.info.id == id && t.shell.strong_count() > 0)
            .map(|t| t.shell.clone())
            .ok_or_else(|| GONE.into())
    }

    /// Shows terminal `id` on a new feed until the result is dropped.
    pub fn attach(self: &Arc<Self>, id: u64, size: Size) -> Result<Attached, String> {
        let shell = self.find(id)?;
        let feed = Feed::new();
        shell.upgrade().ok_or(GONE)?.attach(feed.clone(), size);
        self.in_use.fetch_add(1, Ordering::Relaxed);
        Ok(Attached {
            terminals: self.clone(),
            shell,
            feed,
        })
    }
}

/// A phone looking at a terminal. Holds the terminal weakly, so its tab
/// closing on the computer ends it.
pub(crate) struct Attached {
    terminals: Arc<Terminals>,
    shell: Weak<dyn Shell>,
    pub feed: Arc<Feed>,
}

impl Attached {
    pub fn input(&self, data: String) {
        if let Some(s) = self.shell.upgrade() {
            s.input(data);
        }
    }

    pub fn resize(&self, size: Size) {
        if let Some(s) = self.shell.upgrade() {
            s.resize(self.feed.id(), size);
        }
    }

    pub fn refresh(&self) {
        if let Some(s) = self.shell.upgrade() {
            s.refresh(self.feed.id());
        }
    }
}

impl Drop for Attached {
    fn drop(&mut self) {
        self.terminals.in_use.fetch_sub(1, Ordering::Relaxed);
        if let Some(s) = self.shell.upgrade() {
            s.detach(self.feed.id());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn out(s: &str) -> Next {
        Next::Event(TerminalEvent::Output { data: s.into() })
    }

    #[test]
    fn output_is_joined_and_the_screen_replaces_what_waited() {
        let f = Feed::new();
        f.output("a");
        f.output("b");
        assert_eq!(f.try_next(), Some(out("ab")));
        f.output("old");
        f.screen("S".into());
        f.output("new");
        assert_eq!(
            f.try_next(),
            Some(Next::Event(TerminalEvent::Screen { data: "S".into() }))
        );
        assert_eq!(f.try_next(), Some(out("new")));
        assert_eq!(f.try_next(), None);
    }

    #[test]
    fn a_phone_that_falls_behind_gets_the_screen_not_the_backlog() {
        let f = Feed::new();
        let chunk = "x".repeat(MAX_BACKLOG / 2 + 1);
        f.output(&chunk);
        f.output(&chunk);
        f.output("lost");
        f.end(TerminalEvent::Exited {
            label: "exited 0".into(),
        });
        assert_eq!(f.try_next(), Some(Next::Behind));
        f.screen("S".into());
        assert!(matches!(
            f.try_next(),
            Some(Next::Event(TerminalEvent::Screen { .. }))
        ));
        // The end isn't lost with the output.
        assert!(matches!(
            f.try_next(),
            Some(Next::Event(TerminalEvent::Exited { .. }))
        ));
    }

    #[test]
    fn ids_are_exact_in_javascript_and_not_repeated() {
        let (a, b) = (next_id(), next_id());
        assert!(a != b && b < 1 << 53);
    }
}
