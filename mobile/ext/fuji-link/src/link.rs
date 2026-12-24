//! The phone's side of the connection: pairing, requests, the event stream
//! and forgetting, with what they keep in the app's data folder.
//!
//! [`Links`] holds at most one [`Session`] (the paired computer's iroh
//! endpoint and client). It is made on first use from what [`store`] kept,
//! so the app reconnects by itself after a restart.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use iroh::Endpoint;
use remote::client::{self, Client};
use remote::net::Network;
use remote::proto::{Event, Request, Response};
use remote::{Error, Ticket};
use tokio::sync::{Mutex, mpsc};
use tokio::task::JoinHandle;

use crate::store;
use crate::terminal::Sessions;

/// How long `nextEvent` waits before it answers `"null"`.
pub const EVENT_WAIT: Duration = Duration::from_secs(25);
/// How long forgetting waits for Fuji to hear the Unpair.
const UNPAIR_WAIT: Duration = Duration::from_secs(5);
/// Events kept while the app isn't asking for them; more are dropped (the
/// app reads the overview again anyway).
const EVENT_BUFFER: usize = 32;

const NOT_PAIRED: &str = "This phone isn't paired with a computer yet.";

/// The app's connection state. One per app; tests make their own.
pub struct Links {
    network: Network,
    session: Mutex<Option<Arc<Session>>>,
    /// The terminals shown now.
    pub terminals: Sessions,
}

/// A paired computer, connected (or connecting) from this phone.
struct Session {
    dir: PathBuf,
    endpoint: Endpoint,
    client: Arc<Client>,
    events: Mutex<Option<Events>>,
}

/// The subscription, pumped by a task into a channel, so waiting for an
/// event can time out without cutting a frame in half.
struct Events {
    rx: mpsc::Receiver<Result<Event, String>>,
    pump: JoinHandle<()>,
}

impl Drop for Events {
    fn drop(&mut self) {
        self.pump.abort();
    }
}

impl Links {
    /// Over the internet: n0's relays and address lookup find the computer
    /// wherever it is.
    pub fn internet() -> Links {
        Links::new(Network::Internet)
    }

    pub fn new(network: Network) -> Links {
        Links {
            network,
            session: Mutex::new(None),
            terminals: Sessions::default(),
        }
    }

    /// The session for `dir`, opened from what was kept when needed.
    async fn session(&self, dir: &Path) -> Result<Arc<Session>, String> {
        let mut slot = self.session.lock().await;
        if let Some(s) = slot.as_ref()
            && s.dir == dir
        {
            return Ok(s.clone());
        }
        let computer = store::load_computer(dir)?.ok_or_else(|| NOT_PAIRED.to_string())?;
        let key = store::load_key(dir)?
            .ok_or_else(|| "The phone's key is missing. Pair again.".to_string())?;
        let endpoint = client::endpoint(key, self.network)
            .await
            .map_err(|e| e.to_string())?;
        let s = Arc::new(Session {
            dir: dir.to_path_buf(),
            client: Arc::new(Client::new(endpoint.clone(), computer)),
            endpoint,
            events: Mutex::new(None),
        });
        if let Some(old) = slot.replace(s.clone()) {
            old.close().await;
        }
        Ok(s)
    }

    /// Pairs with the computer showing `code`; its name. A new pairing
    /// replaces the old one.
    pub async fn pair(&self, dir: &Path, code: &str, device: &str) -> Result<String, String> {
        // A code that isn't one fails here, before any networking.
        Ticket::decode(code).map_err(|e| e.to_string())?;
        let device = device.trim();
        let device = if device.is_empty() { "Phone" } else { device };
        self.terminals.detach_all();
        let mut slot = self.session.lock().await;
        if let Some(old) = slot.take() {
            old.close().await;
        }
        let key = store::load_or_create_key(dir)?;
        let endpoint = client::endpoint(key, self.network)
            .await
            .map_err(|e| e.to_string())?;
        let computer = match client::pair(&endpoint, code, device).await {
            Ok(c) => c,
            Err(e) => {
                endpoint.close().await;
                return Err(e.to_string());
            }
        };
        store::save_computer(dir, &computer)?;
        let name = computer.name.clone();
        *slot = Some(Arc::new(Session {
            dir: dir.to_path_buf(),
            client: Arc::new(Client::new(endpoint.clone(), computer)),
            endpoint,
            events: Mutex::new(None),
        }));
        Ok(name)
    }

    /// Sends one request (JSON) and answers Fuji's response (JSON).
    pub async fn request(&self, dir: &Path, json: &str) -> Result<String, String> {
        let req: Request =
            serde_json::from_str(json).map_err(|e| format!("The app sent a bad request: {e}"))?;
        match req {
            Request::Subscribe | Request::Events { .. } => {
                return Err("Use nextEvent() for events.".into());
            }
            Request::TerminalAttach { .. } => return Err("Use terminalAttach().".into()),
            Request::Unpair => return Err("Use forget() to unpair.".into()),
            _ => {}
        }
        let s = self.session(dir).await?;
        let resp = s.client.request(&req).await.map_err(message)?;
        serde_json::to_string(&resp).map_err(|e| e.to_string())
    }

    /// The next event (JSON), or `"null"` when none came within `wait`.
    pub async fn next_event(&self, dir: &Path, wait: Duration) -> Result<String, String> {
        let s = self.session(dir).await?;
        let mut events = s.events.lock().await;
        let ev = events.get_or_insert_with(|| s.start_events());
        match tokio::time::timeout(wait, ev.rx.recv()).await {
            Err(_) => Ok("null".into()),
            Ok(Some(Ok(e))) => serde_json::to_string(&e).map_err(|e| e.to_string()),
            Ok(Some(Err(e))) => Err(e),
            Ok(None) => {
                *events = None;
                Err("The event stream stopped.".into())
            }
        }
    }

    /// Shows terminal `id` of the computer; the handle for
    /// [`Links::terminals`].
    pub async fn attach_terminal(
        &self,
        dir: &Path,
        id: u64,
        cols: u16,
        rows: u16,
    ) -> Result<u32, String> {
        let s = self.session(dir).await?;
        Ok(self.terminals.attach(s.client.clone(), id, cols, rows))
    }

    /// Breaks the connection, as a phone's sleep does (tests).
    #[doc(hidden)]
    pub async fn drop_connection(&self) {
        if let Some(s) = self.session.lock().await.as_ref() {
            s.client.reset().await;
        }
    }

    /// Tells Fuji to remove this phone (when it answers in time) and
    /// deletes the pairing; whether Fuji heard it.
    pub async fn forget(&self, dir: &Path) -> Result<bool, String> {
        self.terminals.detach_all();
        let s = self.session(dir).await.ok();
        let mut told = false;
        if let Some(s) = &s {
            told = matches!(
                tokio::time::timeout(UNPAIR_WAIT, s.client.request(&Request::Unpair)).await,
                Ok(Ok(Response::Ok))
            );
        }
        let mut slot = self.session.lock().await;
        if let Some(old) = slot.take() {
            old.close().await;
        }
        store::clear(dir)?;
        Ok(told)
    }
}

impl Session {
    fn start_events(&self) -> Events {
        let (tx, rx) = mpsc::channel(EVENT_BUFFER);
        let pump = tokio::spawn(pump(self.client.clone(), tx));
        Events { rx, pump }
    }

    async fn close(&self) {
        *self.events.lock().await = None;
        self.endpoint.close().await;
    }
}

/// Keeps a subscription open and passes its events on; when it drops,
/// says so once and subscribes again, waiting longer each time.
async fn pump(client: Arc<Client>, tx: mpsc::Sender<Result<Event, String>>) {
    let mut wait = Duration::from_secs(2);
    loop {
        match client.subscribe().await {
            Ok(mut sub) => {
                wait = Duration::from_secs(2);
                while let Some(e) = sub.next().await {
                    if tx.is_closed() {
                        return;
                    }
                    // Full: the app isn't listening; it reads the overview
                    // again when it comes back.
                    let _ = tx.try_send(Ok(e));
                }
                client.reset().await;
                if tx
                    .try_send(Err(format!(
                        "Lost the connection to {}.",
                        client.computer().name
                    )))
                    .is_err()
                    && tx.is_closed()
                {
                    return;
                }
            }
            Err(e) => {
                if tx.try_send(Err(message(e))).is_err() && tx.is_closed() {
                    return;
                }
            }
        }
        tokio::time::sleep(wait).await;
        wait = (wait * 2).min(Duration::from_secs(30));
    }
}

/// What the person reads for an error.
fn message(e: Error) -> String {
    match e {
        Error::Remote(m) => m,
        e => e.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block<T>(f: impl Future<Output = T> + Send + 'static) -> T
    where
        T: Send + 'static,
    {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(f)
    }

    #[test]
    fn requests_need_a_pairing_and_good_json() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().to_path_buf();
        block(async move {
            let l = Links::new(Network::Local);
            let e = l.request(&dir, r#"{"type":"overview"}"#).await.unwrap_err();
            assert_eq!(e, NOT_PAIRED);
            assert!(
                l.request(&dir, "nope")
                    .await
                    .unwrap_err()
                    .contains("bad request")
            );
            assert!(l.request(&dir, r#"{"type":"subscribe"}"#).await.is_err());
            assert!(l.request(&dir, r#"{"type":"unpair"}"#).await.is_err());
            assert_eq!(
                l.next_event(&dir, EVENT_WAIT).await.unwrap_err(),
                NOT_PAIRED
            );
            // Nothing paired: forgetting still works, and tells nobody.
            assert!(!l.forget(&dir).await.unwrap());
        });
    }

    #[test]
    fn a_wrong_code_fails_before_networking() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().to_path_buf();
        block(async move {
            let l = Links::new(Network::Local);
            let e = l.pair(&dir, "hello", "Phone").await.unwrap_err();
            assert!(e.contains("isn't a Fuji pairing code"), "{e}");
            assert!(store::load_key(&dir).unwrap().is_none());
        });
    }
}
