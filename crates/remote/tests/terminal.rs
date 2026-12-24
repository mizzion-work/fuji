//! A paired phone uses terminals over iroh (direct addresses, one process),
//! with stand-ins for the PTYs: the switch, opening, attaching, typing,
//! coming back, and everything that ends a session.

use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use remote::Error;
use remote::client::{self, Client, Terminal};
use remote::host::{Host, HostConfig};
use remote::net::{self, Network};
use remote::proto::{
    FEATURE_TERMINAL, Request, Response, TerminalEvent, TerminalInfo, TerminalInput, TerminalsView,
};
use remote::terminal::{Feed, Opener, Shell, Size, Tab, next_id};

/// A "shell" that echoes what it gets, in brackets.
struct Fake {
    id: u64,
    cwd: PathBuf,
    screen: Mutex<String>,
    feeds: Mutex<Vec<(Arc<Feed>, Size)>>,
    live: Arc<AtomicUsize>,
}

impl Fake {
    fn new(cwd: PathBuf, live: &Arc<AtomicUsize>) -> Arc<Fake> {
        live.fetch_add(1, Ordering::SeqCst);
        Arc::new(Fake {
            id: next_id(),
            cwd,
            screen: Mutex::new("$ ".into()),
            feeds: Mutex::default(),
            live: live.clone(),
        })
    }
    fn screen(&self) -> String {
        self.screen.lock().unwrap().clone()
    }
    fn size(&self) -> Option<Size> {
        self.feeds.lock().unwrap().last().map(|f| f.1)
    }
}

impl Drop for Fake {
    fn drop(&mut self) {
        self.live.fetch_sub(1, Ordering::SeqCst);
        for (f, _) in self.feeds.lock().unwrap().iter() {
            f.end(TerminalEvent::Ended {
                message: "closed".into(),
            });
        }
    }
}

impl Shell for Fake {
    fn id(&self) -> u64 {
        self.id
    }
    fn attach(&self, feed: Arc<Feed>, size: Size) {
        feed.screen(self.screen());
        self.feeds.lock().unwrap().push((feed, size));
    }
    fn resize(&self, feed: u64, size: Size) {
        for f in self.feeds.lock().unwrap().iter_mut() {
            if f.0.id() == feed {
                f.1 = size;
            }
        }
    }
    fn refresh(&self, feed: u64) {
        for f in self.feeds.lock().unwrap().iter() {
            if f.0.id() == feed {
                f.0.screen(self.screen());
            }
        }
    }
    fn detach(&self, feed: u64) {
        self.feeds.lock().unwrap().retain(|f| f.0.id() != feed);
    }
    fn input(&self, data: String) {
        let echo = format!("[{data}]");
        self.screen.lock().unwrap().push_str(&echo);
        for f in self.feeds.lock().unwrap().iter() {
            f.0.output(&echo);
        }
    }
    fn ended(&self) -> Option<String> {
        None
    }
}

struct World {
    _tmp: tempfile::TempDir,
    host: Host,
    rt: tokio::runtime::Runtime,
    phone: Client,
    live: Arc<AtomicUsize>,
    opened: Arc<Mutex<Vec<Weak<Fake>>>>,
}

fn world() -> World {
    let tmp = tempfile::tempdir().unwrap();
    let host = Host::start(HostConfig {
        dir: tmp.path().join("config"),
        computer: "Test Mac".into(),
        fuji_version: "9.9.9".into(),
        network: Network::Local,
    })
    .unwrap();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let phone = pair(&host, &rt, "Phone");
    World {
        _tmp: tmp,
        host,
        rt,
        phone,
        live: Arc::default(),
        opened: Arc::default(),
    }
}

fn pair(host: &Host, rt: &tokio::runtime::Runtime, name: &str) -> Client {
    let code = host.start_pairing().unwrap();
    rt.block_on(async {
        let ep = client::endpoint(net::new_secret_key(), Network::Local)
            .await
            .unwrap();
        let computer = client::pair(&ep, &code, name).await.unwrap();
        Client::new(ep, computer)
    })
}

impl World {
    fn opener(&self) -> Opener {
        let (live, opened) = (self.live.clone(), self.opened.clone());
        Arc::new(move |cwd, _| {
            let f = Fake::new(cwd, &live);
            opened.lock().unwrap().push(Arc::downgrade(&f));
            Ok(f)
        })
    }
    fn allow(&self) {
        self.host.allow_terminals(Some(self.opener()));
    }
    fn list(&self) -> TerminalsView {
        match self.rt.block_on(self.phone.request(&Request::Terminals)) {
            Ok(Response::Terminals(t)) => t,
            r => panic!("{r:?}"),
        }
    }
    fn open(&self, c: &Client, token: &str) -> Result<u64, Error> {
        let r = self.rt.block_on(c.request(&open_request(token)))?;
        match r {
            Response::Created { id } => Ok(id),
            r => panic!("{r:?}"),
        }
    }
    fn attach(&self, id: u64) -> Result<Terminal, Error> {
        self.rt.block_on(self.phone.attach_terminal(id, 40, 20))
    }
    fn next(&self, t: &mut Terminal) -> Option<TerminalEvent> {
        self.rt.block_on(async {
            tokio::time::timeout(Duration::from_secs(10), t.output.next())
                .await
                .expect("an event in time")
        })
    }
    fn send(&self, t: &mut Terminal, input: TerminalInput) {
        self.rt.block_on(t.input.send(&input)).unwrap();
    }
    fn tab(&self, shell: &Arc<Fake>) -> Tab {
        let weak = Arc::downgrade(shell);
        Tab {
            info: TerminalInfo {
                id: shell.id,
                name: "Claude Code".into(),
                place: "proj · main".into(),
                glyph: "▶".into(),
                label: "running".into(),
                agent: true,
                phone: false,
            },
            shell: weak,
        }
    }
}

fn open_request(token: &str) -> Request {
    Request::TerminalOpen {
        repo: None,
        key: None,
        token: token.into(),
        cols: 40,
        rows: 20,
    }
}

fn data(s: &str) -> TerminalInput {
    TerminalInput::Data { data: s.into() }
}
fn screen(s: &str) -> Option<TerminalEvent> {
    Some(TerminalEvent::Screen { data: s.into() })
}
fn output(s: &str) -> Option<TerminalEvent> {
    Some(TerminalEvent::Output { data: s.into() })
}

fn eventually(what: &str, ok: impl Fn() -> bool) {
    for _ in 0..500 {
        if ok() {
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    panic!("never: {what}");
}

fn refused<T>(r: Result<T, Error>, says: &str) {
    match r {
        Err(Error::Remote(m)) => assert!(m.contains(says), "{m}"),
        Err(e) => panic!("{e:?}"),
        Ok(_) => panic!("not refused"),
    }
}

#[test]
fn off_by_default_and_the_host_refuses_everything() {
    let w = world();
    // Fuji says it knows terminals, and that they are off.
    let hello = w.rt.block_on(w.phone.hello("Phone", "0.1.0")).unwrap();
    assert!(hello.features.iter().any(|f| f == FEATURE_TERMINAL));
    // Tabs given while it's off aren't kept either.
    let tab = Fake::new("/".into(), &w.live);
    w.host.set_terminal_tabs(vec![w.tab(&tab)]);
    let t = w.list();
    assert!(!t.allowed && t.terminals.is_empty());
    refused(w.open(&w.phone, "a"), "Terminal access is off");
    refused(w.attach(tab.id), "Terminal access is off");
    refused(
        w.rt.block_on(w.phone.request(&Request::TerminalClose { id: tab.id })),
        "Terminal access is off",
    );
    assert!(w.opened.lock().unwrap().is_empty());
}

#[test]
fn a_shell_outlives_the_connection_and_shows_what_it_missed() {
    let w = world();
    w.allow();
    let id = w.open(&w.phone, "a").unwrap();
    // The answer got lost and the phone asked again: the same shell.
    assert_eq!(w.open(&w.phone, "a").unwrap(), id);
    assert_eq!(w.opened.lock().unwrap().len(), 1);
    let shell = w.opened.lock().unwrap()[0].clone();
    assert_eq!(
        Some(shell.upgrade().unwrap().cwd.clone()),
        std::env::home_dir()
    );
    let l = w.list();
    assert!(l.allowed);
    assert_eq!((l.terminals[0].id, l.terminals[0].phone), (id, true));

    let mut t = w.attach(id).unwrap();
    assert_eq!(w.next(&mut t), screen("$ "));
    w.send(&mut t, data("ที่นี่"));
    assert_eq!(w.next(&mut t), output("[ที่นี่]"));
    w.send(&mut t, TerminalInput::Resize { cols: 90, rows: 12 });
    eventually("the new size", || {
        shell.upgrade().unwrap().size() == Some(Size { cols: 90, rows: 12 })
    });
    assert_eq!(w.host.terminal_counts(), (1, 1));

    // The connection goes, as after a long sleep. The shell stays.
    w.rt.block_on(w.phone.reset());
    assert_eq!(w.next(&mut t), None);
    eventually("the phone left", || w.host.terminal_counts() == (0, 1));
    shell.upgrade().unwrap().input("meanwhile".into());

    let mut t = w.attach(id).unwrap();
    assert_eq!(w.next(&mut t), screen("$ [ที่นี่][meanwhile]"));
    assert!(w.rt.block_on(w.phone.check(Duration::from_secs(5))));

    // Ending it from the phone closes the stream; twice is fine.
    for _ in 0..2 {
        w.rt.block_on(w.phone.request(&Request::TerminalClose { id }))
            .unwrap();
    }
    assert!(matches!(w.next(&mut t), Some(TerminalEvent::Ended { .. })));
    assert_eq!(w.live.load(Ordering::SeqCst), 0);
    refused(w.attach(id), "closed");
}

#[test]
fn turning_it_off_ends_streams_and_phone_shells_but_not_fujis_tabs() {
    let w = world();
    w.allow();
    let tab = Fake::new("/".into(), &w.live);
    w.host.set_terminal_tabs(vec![w.tab(&tab)]);
    let id = w.open(&w.phone, "a").unwrap();
    let mut on_tab = w.attach(tab.id).unwrap();
    let mut on_shell = w.attach(id).unwrap();
    assert_eq!(w.next(&mut on_tab), screen("$ "));
    assert_eq!(w.next(&mut on_shell), screen("$ "));

    w.host.allow_terminals(None);
    // The phone's shell is gone at once; the tab goes on, without the phone.
    assert_eq!(w.live.load(Ordering::SeqCst), 1);
    for t in [&mut on_tab, &mut on_shell] {
        assert!(matches!(w.next(t), Some(TerminalEvent::Ended { .. })));
        assert_eq!(w.next(t), None);
    }
    eventually("both streams ended", || w.host.terminal_counts() == (0, 0));
    let _ = w.rt.block_on(on_tab.input.send(&data("rm")));
    refused(w.attach(tab.id), "Terminal access is off");
    assert_eq!(tab.screen(), "$ ");

    // On again: nothing comes back by itself.
    w.allow();
    refused(w.attach(id), "closed");
}

#[test]
fn removing_a_phone_ends_its_session_only() {
    let w = world();
    w.allow();
    let other = pair(&w.host, &w.rt, "Other");
    let mine = w.open(&w.phone, "same").unwrap();
    // Tokens are per phone.
    let theirs = w.open(&other, "same").unwrap();
    assert_ne!(mine, theirs);
    let mut t = w.attach(mine).unwrap();
    assert_eq!(w.next(&mut t), screen("$ "));
    let mut o =
        w.rt.block_on(other.attach_terminal(theirs, 40, 20))
            .unwrap();
    assert_eq!(w.next(&mut o), screen("$ "));

    let id = w
        .host
        .devices()
        .iter()
        .find(|d| d.name == "Phone")
        .unwrap()
        .id
        .clone();
    w.host.remove_device(&id).unwrap();
    assert!(matches!(w.next(&mut t), Some(TerminalEvent::Ended { .. })));
    assert_eq!(w.live.load(Ordering::SeqCst), 1);
    assert!(w.open(&w.phone, "b").is_err());

    w.send(&mut o, data("x"));
    assert_eq!(w.next(&mut o), output("[x]"));
}

#[test]
fn closing_the_tab_on_the_computer_ends_it_for_the_phone() {
    let w = world();
    w.allow();
    let tab = Fake::new("/".into(), &w.live);
    let id = tab.id;
    w.host.set_terminal_tabs(vec![w.tab(&tab)]);
    let mut t = w.attach(id).unwrap();
    assert_eq!(w.next(&mut t), screen("$ "));
    refused(
        w.rt.block_on(w.phone.request(&Request::TerminalClose { id })),
        "on the computer",
    );
    // The host holds it weakly: this is the last one.
    drop(tab);
    assert_eq!(w.live.load(Ordering::SeqCst), 0);
    assert!(matches!(w.next(&mut t), Some(TerminalEvent::Ended { .. })));
    assert!(w.list().terminals.is_empty());
    refused(w.attach(id), "closed");
}
