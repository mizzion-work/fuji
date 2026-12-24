//! What Fuji runs on the computer while phone access is on.
//!
//! One iroh endpoint with the computer's own key, answering two ALPNs:
//! [`PAIR_ALPN`](crate::proto::PAIR_ALPN), only while a pairing code is on
//! screen and only for its one-time secret, and
//! [`ALPN`](crate::proto::ALPN), only for phones paired before (checked by
//! the key the connection proves it holds).
//!
//! A background task watches the shared repositories, tells subscribed
//! phones what changed, and sends content-free push pings when a worktree
//! starts needing the person.
//!
//! [`terminal`](crate::terminal) adds terminals, while the person allows them.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use iroh::endpoint::{Connection, RecvStream, SendStream};
use iroh::protocol::{AcceptError, ProtocolHandler, Router};
use iroh::{Endpoint, Watcher};
use tokio::sync::broadcast;

use crate::backend::{self, SharedRepo};
use crate::net::{self, Network};
use crate::proto::{
    ALPN, Event, FEATURE_AGENT_EVENTS, FEATURE_TERMINAL, Hello, Overview, PAIR_ALPN, PROTOCOL,
    PairRequest, PairResponse, PushTarget, Request, Response, State, TerminalEvent, TerminalInput,
};
use crate::store::{self, Device, Devices};
use crate::terminal::{Attached, Next, Opener, Size, Tab, Terminals};
use crate::ticket;
use crate::{Error, Result};

/// How long a pairing code works.
pub const PAIRING_WINDOW: Duration = Duration::from_secs(10 * 60);
/// Wrong secrets before the pairing code stops working.
const MAX_PAIR_FAILURES: u32 = 5;
/// How often the repositories are checked for changes.
const POLL: Duration = Duration::from_secs(2);
/// Boards are rebuilt at least this often (uncommitted edits don't touch
/// any file the fingerprint looks at).
const REFRESH: Duration = Duration::from_secs(30);
/// At most one push ping per phone in this time.
const PING_GAP: Duration = Duration::from_secs(20);

/// What [`Host::agent_event`] tells phones (see [`Event::Agent`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentEvent {
    /// The board key (branch) of the agent's worktree, if any.
    pub key: Option<String>,
    pub agent: String,
    pub place: String,
    pub needs_you: bool,
    pub text: Option<String>,
}

#[derive(Debug, Clone)]
pub struct HostConfig {
    /// Where the key and the paired phones are kept (Fuji's config dir).
    pub dir: PathBuf,
    /// The computer's name, as phones list it.
    pub computer: String,
    pub fuji_version: String,
    pub network: Network,
}

/// What the pairing sheet shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Pairing {
    Off,
    /// Waiting for a phone to scan `ticket`.
    Waiting {
        ticket: String,
        left: Duration,
    },
    /// A phone paired from the code shown.
    Paired {
        device: String,
    },
}

pub struct Host {
    inner: Arc<Inner>,
    router: Router,
    rt: tokio::runtime::Runtime,
}

struct Inner {
    cfg: HostConfig,
    endpoint: Endpoint,
    repos: RwLock<Vec<SharedRepo>>,
    devices: Mutex<Devices>,
    pairing: Mutex<PairState>,
    events: broadcast::Sender<Event>,
    working: AtomicBool,
    /// Bumped when the paired phones change, so the settings page can refresh.
    generation: AtomicU64,
    cache: Mutex<Option<Cached>>,
    pinged: Mutex<HashMap<String, Instant>>,
    terminals: Arc<Terminals>,
}

struct Cached {
    fingerprint: u64,
    built: Instant,
    overview: Overview,
}

enum PairState {
    Off,
    Open {
        secret: String,
        ticket: String,
        until: Instant,
        failures: u32,
    },
    Paired(String),
}

impl Host {
    /// Starts networking on its own threads. Blocks while the endpoint binds.
    pub fn start(cfg: HostConfig) -> Result<Host> {
        let key = store::load_or_create_key(&cfg.dir)?;
        let devices = store::load_devices(&cfg.dir)?;
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("fuji-mobile")
            .enable_all()
            .build()?;
        let endpoint = rt.block_on(net::endpoint(
            net::secret_key_from(&key)?,
            cfg.network,
            vec![ALPN.to_vec(), PAIR_ALPN.to_vec()],
        ))?;
        let (events, _) = broadcast::channel(256);
        let inner = Arc::new(Inner {
            cfg,
            endpoint: endpoint.clone(),
            repos: RwLock::new(Vec::new()),
            devices: Mutex::new(devices),
            pairing: Mutex::new(PairState::Off),
            events,
            working: AtomicBool::new(false),
            generation: AtomicU64::new(0),
            cache: Mutex::new(None),
            pinged: Mutex::new(HashMap::new()),
            terminals: Arc::default(),
        });
        let router = {
            let _g = rt.enter();
            Router::builder(endpoint)
                .accept(ALPN, Paired(inner.clone()))
                .accept(PAIR_ALPN, Pair(inner.clone()))
                .spawn()
        };
        rt.spawn(poll(inner.clone()));
        Ok(Host { inner, router, rt })
    }

    /// Tells subscribed phones that an agent in one of Fuji's terminals or
    /// its chat asks for something (`needs_you`) or finished, and pings the
    /// phones that asked for pushes. `repo` is the repository's folder; the
    /// phone gets its id when Fuji shares it.
    pub fn agent_event(&self, repo: &Path, alert: AgentEvent) {
        let inner = self.inner.clone();
        let repo = repo.to_path_buf();
        self.rt.spawn(async move {
            let shared = inner.repos();
            let id = tokio::task::spawn_blocking(move || {
                backend::resolve(&[repo])
                    .into_iter()
                    .next()
                    .map(|r| r.id)
                    .filter(|id| shared.iter().any(|s| s.id == *id))
            })
            .await
            .ok()
            .flatten()
            .unwrap_or_default();
            let needs_you = alert.needs_you;
            let _ = inner.events.send(Event::Agent {
                repo: id,
                key: alert.key,
                agent: alert.agent,
                place: alert.place,
                needs_you,
                text: alert.text,
            });
            ping_all(&inner, if needs_you { "needs_input" } else { "agent_done" }).await;
        });
    }

    /// The computer's endpoint id (hex).
    pub fn id(&self) -> String {
        self.inner.endpoint.id().to_string()
    }

    /// The repositories phones can see (Fuji's open and recent ones).
    /// Blocking: opens each repository once.
    pub fn set_repos(&self, paths: &[PathBuf]) {
        let repos = backend::resolve(paths);
        let mut cur = self.inner.repos.write().unwrap();
        if *cur != repos {
            *cur = repos;
            *self.inner.cache.lock().unwrap() = None;
        }
    }

    pub fn repos(&self) -> Vec<SharedRepo> {
        self.inner.repos.read().unwrap().clone()
    }

    /// Opens a pairing window and returns the code to show as a QR code.
    /// Blocks up to a few seconds while the endpoint learns its addresses.
    pub fn start_pairing(&self) -> Result<String> {
        let ep = self.inner.endpoint.clone();
        let network = self.inner.cfg.network;
        let addr = self.rt.block_on(async move {
            if network == Network::Internet {
                let _ = tokio::time::timeout(Duration::from_secs(6), ep.online()).await;
            }
            ep.addr()
        });
        let secret = ticket::new_secret();
        let t = net::ticket_for(&addr, &secret, &self.inner.cfg.computer);
        if t.relay.is_none() && t.addrs.is_empty() {
            return Err(Error::Net(
                "Fuji couldn't find a network address. Check the connection and try again.".into(),
            ));
        }
        let code = t.encode();
        *self.inner.pairing.lock().unwrap() = PairState::Open {
            secret,
            ticket: code.clone(),
            until: Instant::now() + PAIRING_WINDOW,
            failures: 0,
        };
        Ok(code)
    }

    pub fn stop_pairing(&self) {
        *self.inner.pairing.lock().unwrap() = PairState::Off;
    }

    pub fn pairing(&self) -> Pairing {
        let mut p = self.inner.pairing.lock().unwrap();
        match &*p {
            PairState::Off => Pairing::Off,
            PairState::Paired(d) => Pairing::Paired { device: d.clone() },
            PairState::Open { ticket, until, .. } => {
                let now = Instant::now();
                if now >= *until {
                    *p = PairState::Off;
                    Pairing::Off
                } else {
                    Pairing::Waiting {
                        ticket: ticket.clone(),
                        left: *until - now,
                    }
                }
            }
        }
    }

    pub fn devices(&self) -> Vec<Device> {
        self.inner.devices.lock().unwrap().devices.clone()
    }

    /// Changes when a phone pairs, unpairs or is removed.
    pub fn generation(&self) -> u64 {
        self.inner.generation.load(Ordering::Relaxed)
    }

    pub fn remove_device(&self, id: &str) -> Result<()> {
        self.inner.change_devices(|d| {
            d.remove(id);
        })
    }

    /// Lets paired phones use terminals (`Some`: how to start a shell), or
    /// ends it: open streams close, and shells opened from phones end. Off
    /// until called.
    pub fn allow_terminals(&self, opener: Option<Opener>) {
        self.inner.terminals.allow(opener);
    }

    /// Fuji's own terminal tabs, for phones to attach to. Ignored while
    /// terminals aren't allowed.
    pub fn set_terminal_tabs(&self, tabs: Vec<Tab>) {
        self.inner.terminals.set_tabs(tabs);
    }

    /// Phones looking at a terminal now, and shells opened from phones.
    pub fn terminal_counts(&self) -> (usize, usize) {
        self.inner.terminals.counts()
    }

    /// An agent is working, or waiting for an answer, in a shared repository.
    pub fn agents_working(&self) -> bool {
        self.inner.working.load(Ordering::Relaxed)
    }

    /// Closes connections and stops the threads.
    pub fn shutdown(self) {
        self.allow_terminals(None);
        let Host { router, rt, .. } = self;
        rt.block_on(async move {
            let _ = tokio::time::timeout(Duration::from_secs(3), router.shutdown()).await;
        });
        rt.shutdown_timeout(Duration::from_secs(1));
    }

    /// The endpoint address, for tests that connect without a relay.
    pub fn addr(&self) -> iroh::EndpointAddr {
        self.inner.endpoint.addr()
    }

    #[doc(hidden)]
    pub fn watch_addr(&self) -> impl Watcher<Value = iroh::EndpointAddr> + use<> {
        self.inner.endpoint.watch_addr()
    }
}

impl Inner {
    fn change_devices(&self, f: impl FnOnce(&mut Devices)) -> Result<()> {
        let mut d = self.devices.lock().unwrap();
        let before = d.devices.len();
        f(&mut d);
        let left = d.devices.len() < before;
        let saved = store::save_devices(&self.cfg.dir, &d);
        drop(d);
        // Also when saving failed: this Fuji refuses the phone from now on.
        if left {
            self.terminals.devices_changed(|id| self.device(id).is_some());
        }
        saved?;
        self.generation.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    fn device(&self, id: &str) -> Option<Device> {
        self.devices.lock().unwrap().get(id).cloned()
    }

    fn repos(&self) -> Vec<SharedRepo> {
        self.repos.read().unwrap().clone()
    }

    fn overview_blocking(&self) -> Overview {
        let repos = self.repos();
        let fp = backend::fingerprint(&repos);
        if let Some(c) = &*self.cache.lock().unwrap()
            && c.fingerprint == fp
            && c.built.elapsed() < REFRESH
        {
            return c.overview.clone();
        }
        let o = backend::overview(&repos, &self.cfg.computer);
        *self.cache.lock().unwrap() = Some(Cached {
            fingerprint: fp,
            built: Instant::now(),
            overview: o.clone(),
        });
        o
    }

    /// Answers one request from a paired phone.
    fn handle(&self, device: &Device, req: Request) -> Response {
        let repos = self.repos();
        let r = |id: &str| backend::find(&repos, id).cloned();
        let done = |res: backend::Result<()>| match res {
            Ok(()) => Response::Ok,
            Err(message) => Response::Error { message },
        };
        let out = match req {
            Request::Hello { .. } => Response::Hello(Hello {
                protocol: PROTOCOL,
                computer: self.cfg.computer.clone(),
                fuji_version: self.cfg.fuji_version.clone(),
                features: vec![
                    FEATURE_AGENT_EVENTS.to_string(),
                    FEATURE_TERMINAL.to_string(),
                ],
            }),
            Request::Overview => Response::Overview(self.overview_blocking()),
            Request::Item { repo, key } => match r(&repo).and_then(|r| backend::item(&r, &key)) {
                Ok(d) => Response::Item(Box::new(d)),
                Err(message) => Response::Error { message },
            },
            Request::Diff { repo, key, path } => {
                match r(&repo).and_then(|r| backend::diff(&r, &key, path.as_deref())) {
                    Ok(d) => Response::Diff(d),
                    Err(message) => Response::Error { message },
                }
            }
            Request::Answer { repo, key, body } => {
                done(r(&repo).and_then(|r| backend::answer(&r, &key, &body, &device.name)))
            }
            Request::Comment {
                repo,
                key,
                path,
                side,
                line,
                body,
                head,
            } => match r(&repo).and_then(|r| {
                backend::comment(&r, &key, &path, side, line, &body, &head, &device.name)
            }) {
                Ok(id) => Response::Created { id },
                Err(message) => Response::Error { message },
            },
            Request::Reply {
                repo,
                key,
                id,
                body,
            } => done(r(&repo).and_then(|r| backend::reply(&r, &key, id, &body))),
            Request::Resolve {
                repo,
                key,
                id,
                resolved,
            } => done(r(&repo).and_then(|r| backend::resolve_comment(&r, &key, id, resolved))),
            Request::Review {
                repo,
                key,
                verdict,
                head,
            } => {
                done(r(&repo).and_then(|r| backend::review(&r, &key, verdict, &head, &device.name)))
            }
            Request::MarkRead { repo, key } => {
                done(r(&repo).and_then(|r| backend::mark_read(&r, &key)))
            }
            Request::SetPush { target } => {
                if let Some(t) = &target
                    && !t.relay.starts_with("https://")
                {
                    return Response::Error {
                        message: "The push relay must use https.".into(),
                    };
                }
                done(
                    self.change_devices(|d| {
                        if let Some(x) = d.get_mut(&device.id) {
                            x.push = target;
                        }
                    })
                    .map_err(|e| e.to_string()),
                )
            }
            Request::Unpair => done(
                self.change_devices(|d| {
                    d.remove(&device.id);
                })
                .map_err(|e| e.to_string()),
            ),
            Request::Terminals => Response::Terminals(self.terminals.list()),
            Request::TerminalOpen {
                repo,
                key,
                token,
                cols,
                rows,
            } => {
                let size = Size::from_phone(cols, rows);
                match self.open_terminal(device, &repos, repo, key, &token, size) {
                    Ok(id) => Response::Created { id },
                    Err(message) => Response::Error { message },
                }
            }
            Request::TerminalClose { id } => done(self.terminals.close(id)),
            Request::Subscribe | Request::Events { .. } | Request::TerminalAttach { .. } => {
                Response::Error {
                    message: "This request is handled by the connection.".into(),
                }
            }
        };
        // A change from the phone shows on other phones right away.
        if matches!(out, Response::Ok | Response::Created { .. }) {
            *self.cache.lock().unwrap() = None;
        }
        out
    }

    fn open_terminal(
        &self,
        device: &Device,
        repos: &[SharedRepo],
        repo: Option<String>,
        key: Option<String>,
        token: &str,
        size: Size,
    ) -> Result<u64, String> {
        // Before anything is looked up: off means off.
        if !self.terminals.allowed() {
            return Err(crate::terminal::OFF.into());
        }
        let (cwd, place) = match (repo, key) {
            (None, _) => (
                std::env::home_dir().ok_or("Fuji found no home folder.")?,
                "Home folder".to_string(),
            ),
            (Some(id), None) => {
                let r = backend::find(repos, &id)?;
                (r.workdir.clone(), r.name.clone())
            }
            (Some(id), Some(key)) => {
                let r = backend::find(repos, &id)?;
                (
                    backend::worktree_dir(r, &key)?,
                    format!("{} · {key}", r.name),
                )
            }
        };
        let paired = |id: &str| self.device(id).is_some();
        self.terminals
            .open(&device.id, paired, token, cwd, place, size)
    }

    /// Why this phone may not use terminals now, if it may not.
    fn terminal_refusal(&self, device: &str) -> Option<&'static str> {
        if self.device(device).is_none() {
            Some(crate::terminal::NOT_PAIRED)
        } else if !self.terminals.allowed() {
            Some(crate::terminal::OFF)
        } else {
            None
        }
    }
}

// ------------------------------------------------------------ handlers

#[derive(Clone)]
struct Paired(Arc<Inner>);

impl std::fmt::Debug for Paired {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Paired")
    }
}

impl ProtocolHandler for Paired {
    async fn accept(&self, conn: Connection) -> Result<(), AcceptError> {
        let id = conn.remote_id().to_string();
        let Some(_) = self.0.device(&id) else {
            conn.close(1u32.into(), b"not paired");
            return Ok(());
        };
        let _ = self.0.change_devices(|d| {
            if let Some(x) = d.get_mut(&id) {
                x.last_seen = Some(git_core::board_store::now());
            }
        });
        loop {
            let (send, recv) = match conn.accept_bi().await {
                Ok(s) => s,
                Err(_) => return Ok(()),
            };
            let inner = self.0.clone();
            let id = id.clone();
            let conn = conn.clone();
            tokio::spawn(async move {
                if let Err(e) = stream(inner, &id, send, recv, &conn).await {
                    log::debug!("phone stream ended: {e}");
                }
            });
        }
    }
}

async fn stream(
    inner: Arc<Inner>,
    id: &str,
    mut send: SendStream,
    mut recv: RecvStream,
    conn: &Connection,
) -> Result<()> {
    let Some(req) = net::read_frame::<Request>(&mut recv).await? else {
        return Ok(());
    };
    // Checked per request: a phone removed in Settings stops at once.
    let Some(device) = inner.device(id) else {
        net::write_frame(
            &mut send,
            &Response::Error {
                message: "This phone isn't paired with Fuji any more.".into(),
            },
        )
        .await?;
        let _ = send.finish();
        conn.close(1u32.into(), b"not paired");
        return Ok(());
    };
    if let Request::TerminalAttach { id: t, cols, rows } = req {
        return terminal(inner, id, t, Size::from_phone(cols, rows), send, recv).await;
    }
    let agents = match req {
        Request::Subscribe => Some(false),
        Request::Events { agents } => Some(agents),
        _ => None,
    };
    if let Some(agents) = agents {
        let mut rx = inner.events.subscribe();
        net::write_frame(&mut send, &Response::Ok).await?;
        loop {
            let ev = match rx.recv().await {
                Ok(ev) => ev,
                // Missed some: the phone refetches on Changed anyway.
                Err(broadcast::error::RecvError::Lagged(_)) => Event::Changed {
                    repo: String::new(),
                },
                Err(broadcast::error::RecvError::Closed) => return Ok(()),
            };
            if inner.device(id).is_none() {
                return Ok(());
            }
            if !agents && matches!(ev, Event::Agent { .. }) {
                continue;
            }
            net::write_frame(&mut send, &Response::Event(ev)).await?;
        }
    }
    let unpair = req == Request::Unpair;
    let i2 = inner.clone();
    let resp = tokio::task::spawn_blocking(move || i2.handle(&device, req))
        .await
        .map_err(|e| Error::Other(e.to_string()))?;
    net::write_frame(&mut send, &resp).await?;
    let _ = send.finish();
    if unpair {
        let _ = tokio::time::timeout(Duration::from_secs(2), send.stopped()).await;
        conn.close(0u32.into(), b"unpaired");
    }
    Ok(())
}

/// An attached terminal: its output to the phone and the phone's keys to it,
/// until the phone closes the stream, the terminal ends, or the phone may
/// not use terminals any more.
async fn terminal(
    inner: Arc<Inner>,
    device: &str,
    id: u64,
    size: Size,
    mut send: SendStream,
    mut recv: RecvStream,
) -> Result<()> {
    // Watching starts before the check: a change in between isn't missed.
    let mut changes = inner.terminals.watch();
    let attached = match inner.terminal_refusal(device) {
        Some(message) => Err(message.to_string()),
        None => {
            let terminals = inner.terminals.clone();
            tokio::task::spawn_blocking(move || terminals.attach(id, size))
                .await
                .map_err(|e| Error::Other(e.to_string()))?
        }
    };
    let attached = match attached {
        Ok(a) => a,
        Err(message) => {
            net::write_frame(&mut send, &Response::Error { message }).await?;
            let _ = send.finish();
            return Ok(());
        }
    };
    net::write_frame(&mut send, &Response::Ok).await?;
    let revoked = async {
        loop {
            if let Some(why) = inner.terminal_refusal(device) {
                return why;
            }
            if changes.changed().await.is_err() {
                return crate::terminal::OFF;
            }
        }
    };
    tokio::select! {
        biased;
        why = revoked => {
            // The phone reads why, unless it stopped reading.
            let ended = TerminalEvent::Ended { message: why.into() };
            let _ = tokio::time::timeout(
                Duration::from_secs(1),
                net::write_frame(&mut send, &ended),
            )
            .await;
            let _ = send.finish();
            Ok(())
        }
        r = terminal_input(&inner, device, &attached, &mut recv) => r,
        r = terminal_output(&attached, &mut send) => {
            let _ = send.finish();
            r
        }
    }
}

async fn terminal_output(attached: &Attached, send: &mut SendStream) -> Result<()> {
    loop {
        match attached.feed.next().await {
            Next::Behind => attached.refresh(),
            Next::Event(e) => {
                net::write_frame(send, &e).await?;
                if matches!(e, TerminalEvent::Ended { .. }) {
                    return Ok(());
                }
            }
        }
    }
}

async fn terminal_input(
    inner: &Inner,
    device: &str,
    attached: &Attached,
    recv: &mut RecvStream,
) -> Result<()> {
    while let Some(input) = net::read_frame::<TerminalInput>(recv).await? {
        // Nothing typed after the switch went off reaches a program.
        if inner.terminal_refusal(device).is_some() {
            return Ok(());
        }
        match input {
            TerminalInput::Data { data } => attached.input(data),
            TerminalInput::Resize { cols, rows } => attached.resize(Size::from_phone(cols, rows)),
            TerminalInput::Unknown => {}
        }
    }
    Ok(())
}

#[derive(Clone)]
struct Pair(Arc<Inner>);

impl std::fmt::Debug for Pair {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Pair")
    }
}

impl ProtocolHandler for Pair {
    async fn accept(&self, conn: Connection) -> Result<(), AcceptError> {
        let Ok((mut send, mut recv)) = conn.accept_bi().await else {
            return Ok(());
        };
        let req = tokio::time::timeout(
            Duration::from_secs(10),
            net::read_frame::<PairRequest>(&mut recv),
        )
        .await;
        let Ok(Ok(Some(req))) = req else {
            conn.close(2u32.into(), b"bad pairing request");
            return Ok(());
        };
        let resp = self.0.try_pair(&conn.remote_id().to_string(), &req);
        let _ = net::write_frame(&mut send, &resp).await;
        let _ = send.finish();
        // Let the phone read the answer before the connection goes.
        let _ = tokio::time::timeout(Duration::from_secs(5), conn.closed()).await;
        Ok(())
    }
}

impl Inner {
    fn try_pair(&self, id: &str, req: &PairRequest) -> PairResponse {
        let refused = |m: &str| PairResponse::Refused {
            message: m.to_string(),
        };
        if req.protocol != PROTOCOL {
            return refused("Update Fuji and the phone app so they match, then pair again.");
        }
        let mut p = self.pairing.lock().unwrap();
        let PairState::Open {
            secret,
            until,
            failures,
            ..
        } = &mut *p
        else {
            return refused(
                "Fuji isn't showing a pairing code. Open Settings ▸ Mobile on the computer and pair again.",
            );
        };
        if Instant::now() >= *until {
            *p = PairState::Off;
            return refused("The pairing code expired. Show a new one in Fuji.");
        }
        if !ticket::secrets_match(secret, &req.secret) {
            *failures += 1;
            if *failures >= MAX_PAIR_FAILURES {
                *p = PairState::Off;
            }
            return refused("The pairing code doesn't match. Scan the code Fuji shows now.");
        }
        let name = {
            let n: String = req.device.trim().chars().take(60).collect();
            if n.is_empty() { "Phone".to_string() } else { n }
        };
        *p = PairState::Paired(name.clone());
        drop(p);
        let added = self.change_devices(|d| {
            d.add(Device {
                id: id.to_string(),
                name: name.clone(),
                paired_at: git_core::board_store::now(),
                last_seen: Some(git_core::board_store::now()),
                push: None,
            })
        });
        match added {
            Ok(()) => PairResponse::Paired {
                computer: self.cfg.computer.clone(),
            },
            Err(e) => refused(&format!("Fuji couldn't save the pairing: {e}")),
        }
    }
}

// ---------------------------------------------------------------- poll

async fn poll(inner: Arc<Inner>) {
    let mut last_fp: Option<u64> = None;
    let mut last_build = Instant::now() - REFRESH;
    let mut prev: Option<HashMap<(String, String), (State, String)>> = None;
    let mut prev_repos: Vec<String> = Vec::new();
    let mut first = true;
    loop {
        if !first {
            tokio::time::sleep(POLL).await;
        }
        first = false;
        let repos = inner.repos();
        let ids: Vec<String> = repos.iter().map(|r| r.id.clone()).collect();
        let r2 = repos.clone();
        let Ok(fp) = tokio::task::spawn_blocking(move || backend::fingerprint(&r2)).await else {
            continue;
        };
        if last_fp == Some(fp) && last_build.elapsed() < REFRESH && ids == prev_repos {
            continue;
        }
        last_fp = Some(fp);
        last_build = Instant::now();
        let i2 = inner.clone();
        let Ok(overview) =
            tokio::task::spawn_blocking(move || backend::overview(&i2.repos(), &i2.cfg.computer))
                .await
        else {
            continue;
        };
        *inner.cache.lock().unwrap() = Some(Cached {
            fingerprint: fp,
            built: Instant::now(),
            overview: overview.clone(),
        });
        let states = backend::states(&overview);
        inner.working.store(
            states
                .values()
                .any(|(s, _)| matches!(s, State::InProgress | State::NeedsInput)),
            Ordering::Relaxed,
        );
        let mut changed_repos: Vec<String> = Vec::new();
        let mut attention: Vec<(String, String, State, String)> = Vec::new();
        if let Some(prev) = &prev {
            for (k, (s, title)) in &states {
                let before = prev.get(k).map(|(s, _)| *s);
                if before != Some(*s) {
                    changed_repos.push(k.0.clone());
                    // A repository just shared isn't news: only changes after.
                    if s.needs_you() && prev_repos.contains(&k.0) {
                        attention.push((k.0.clone(), k.1.clone(), *s, title.clone()));
                    }
                }
            }
            for k in prev.keys() {
                if !states.contains_key(k) {
                    changed_repos.push(k.0.clone());
                }
            }
        }
        // Any other change (new commits, comments) still refreshes phones.
        if prev.is_some() && changed_repos.is_empty() && ids == prev_repos {
            changed_repos = ids.clone();
        }
        changed_repos.sort();
        changed_repos.dedup();
        for repo in changed_repos {
            let _ = inner.events.send(Event::Changed { repo });
        }
        for (repo, key, state, title) in &attention {
            let _ = inner.events.send(Event::Attention {
                repo: repo.clone(),
                key: key.clone(),
                state: *state,
                title: title.clone(),
            });
        }
        if !attention.is_empty() {
            let kind = if attention.iter().any(|a| a.2 == State::NeedsInput) {
                "needs_input"
            } else {
                "in_review"
            };
            ping_all(&inner, kind).await;
        }
        prev = Some(states);
        prev_repos = ids;
    }
}

/// A "something needs you" ping to every phone that asked for them. The
/// relay gets an opaque handle and a kind, nothing about the work.
async fn ping_all(inner: &Arc<Inner>, kind: &'static str) {
    let targets: Vec<(String, PushTarget)> = {
        let d = inner.devices.lock().unwrap();
        let mut pinged = inner.pinged.lock().unwrap();
        d.devices
            .iter()
            .filter_map(|x| x.push.clone().map(|p| (x.id.clone(), p)))
            .filter(|(id, _)| {
                let ok = pinged.get(id).is_none_or(|t| t.elapsed() >= PING_GAP);
                if ok {
                    pinged.insert(id.clone(), Instant::now());
                }
                ok
            })
            .collect()
    };
    for (_, t) in targets {
        let _ = tokio::task::spawn_blocking(move || {
            if let Err(e) = send_ping(&t, kind) {
                log::warn!("push ping failed: {e}");
            }
        })
        .await;
    }
}

fn send_ping(t: &PushTarget, kind: &str) -> Result<()> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(10)))
        .user_agent("fuji")
        .build()
        .into();
    let url = format!("{}/v1/ping", t.relay.trim_end_matches('/'));
    agent
        .post(&url)
        .send_json(serde_json::json!({ "handle": t.handle, "kind": kind }))
        .map_err(|e| Error::Net(e.to_string()))?;
    Ok(())
}
