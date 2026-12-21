//! What the phone app runs: pair with a computer from its code, then talk
//! to it over one connection that is opened again when it drops.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use iroh::endpoint::{Connection, RecvStream};
use iroh::{Endpoint, EndpointAddr, SecretKey};
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;

use crate::net::{self, Network};
use crate::proto::{
    ALPN, Event, Hello, PAIR_ALPN, PROTOCOL, PairRequest, PairResponse, Request, Response,
};
use crate::{Error, Result, Ticket};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);

/// A computer this phone paired with, as the app keeps it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Computer {
    pub name: String,
    /// Where it was last known to be (its id is in here too).
    pub addr: EndpointAddr,
}

impl Computer {
    pub fn id(&self) -> String {
        self.addr.id.to_string()
    }
}

/// Pairs with the computer showing `code`, as `device`.
pub async fn pair(endpoint: &Endpoint, code: &str, device: &str) -> Result<Computer> {
    let t = Ticket::decode(code)?;
    let addr = net::ticket_addr(&t)?;
    let conn = tokio::time::timeout(CONNECT_TIMEOUT, endpoint.connect(addr.clone(), PAIR_ALPN))
        .await
        .map_err(|_| Error::Net(unreachable_text(&t.name)))?
        .map_err(|e| Error::Net(format!("{}: {e}", unreachable_text(&t.name))))?;
    let (mut send, mut recv) = conn
        .open_bi()
        .await
        .map_err(|e| Error::Net(e.to_string()))?;
    net::write_frame(
        &mut send,
        &PairRequest {
            protocol: PROTOCOL,
            secret: t.secret.clone(),
            device: device.to_string(),
        },
    )
    .await?;
    let _ = send.finish();
    let resp = tokio::time::timeout(REQUEST_TIMEOUT, net::read_frame::<PairResponse>(&mut recv))
        .await
        .map_err(|_| Error::Net("Fuji didn't answer.".into()))??
        .ok_or_else(|| Error::Net("Fuji closed the connection.".into()))?;
    conn.close(0u32.into(), b"done");
    match resp {
        PairResponse::Paired { computer } => Ok(Computer {
            name: computer,
            addr,
        }),
        PairResponse::Refused { message } => Err(Error::Remote(message)),
    }
}

fn unreachable_text(name: &str) -> String {
    format!("Couldn't reach {name}. Check that Fuji is open there and both have internet.")
}

/// A binding endpoint for the phone, with its own key.
pub async fn endpoint(key: SecretKey, network: Network) -> Result<Endpoint> {
    net::endpoint(key, network, Vec::new()).await
}

/// A paired computer.
pub struct Client {
    endpoint: Endpoint,
    computer: Computer,
    conn: Mutex<Option<Connection>>,
    /// The computer's Fuji predates [`Request::Events`].
    legacy_events: AtomicBool,
}

/// Events from [`Client::subscribe`].
pub struct Subscription {
    recv: RecvStream,
    _conn: Connection,
}

impl Subscription {
    /// The next event; `None` when the connection ended (subscribe again).
    pub async fn next(&mut self) -> Option<Event> {
        loop {
            match net::read_frame::<Response>(&mut self.recv).await {
                Ok(Some(Response::Event(e))) => return Some(e),
                Ok(Some(_)) => continue,
                _ => return None,
            }
        }
    }
}

impl Client {
    pub fn new(endpoint: Endpoint, computer: Computer) -> Client {
        Client {
            endpoint,
            computer,
            conn: Mutex::new(None),
            legacy_events: AtomicBool::new(false),
        }
    }

    pub fn computer(&self) -> &Computer {
        &self.computer
    }

    async fn connection(&self) -> Result<Connection> {
        let mut c = self.conn.lock().await;
        if let Some(conn) = c.as_ref()
            && conn.close_reason().is_none()
        {
            return Ok(conn.clone());
        }
        let conn = tokio::time::timeout(
            CONNECT_TIMEOUT,
            self.endpoint.connect(self.computer.addr.clone(), ALPN),
        )
        .await
        .map_err(|_| Error::Net(unreachable_text(&self.computer.name)))?
        .map_err(|e| Error::Net(format!("{}: {e}", unreachable_text(&self.computer.name))))?;
        *c = Some(conn.clone());
        Ok(conn)
    }

    /// Drops the connection so the next request opens a new one.
    pub async fn reset(&self) {
        if let Some(c) = self.conn.lock().await.take() {
            c.close(0u32.into(), b"reset");
        }
    }

    /// Sends one request. A [`Response::Error`] comes back as [`Error::Remote`].
    pub async fn request(&self, req: &Request) -> Result<Response> {
        match self.request_once(req).await {
            // The connection may have gone stale while the app slept: one retry.
            Err(Error::Net(_)) => {
                self.reset().await;
                self.request_once(req).await
            }
            r => r,
        }
    }

    async fn request_once(&self, req: &Request) -> Result<Response> {
        let conn = self.connection().await?;
        let (mut send, mut recv) = conn
            .open_bi()
            .await
            .map_err(|e| Error::Net(e.to_string()))?;
        net::write_frame(&mut send, req).await?;
        let _ = send.finish();
        let resp = tokio::time::timeout(REQUEST_TIMEOUT, net::read_frame::<Response>(&mut recv))
            .await
            .map_err(|_| Error::Net("Fuji didn't answer in time.".into()))??
            .ok_or_else(|| Error::Net("Fuji closed the connection.".into()))?;
        match resp {
            Response::Error { message } => Err(Error::Remote(message)),
            r => Ok(r),
        }
    }

    pub async fn hello(&self, device: &str, app_version: &str) -> Result<Hello> {
        match self
            .request(&Request::Hello {
                protocol: PROTOCOL,
                device: device.to_string(),
                app_version: app_version.to_string(),
            })
            .await?
        {
            Response::Hello(h) => Ok(h),
            other => Err(unexpected(&other)),
        }
    }

    /// Keeps a stream open for [`Event`]s, agent events included where
    /// Fuji sends them (an older Fuji drops the stream on
    /// [`Request::Events`]: then plain [`Request::Subscribe`], from then on).
    pub async fn subscribe(&self) -> Result<Subscription> {
        if !self.legacy_events.load(Ordering::Relaxed) {
            match self.subscribe_with(&Request::Events { agents: true }).await {
                Err(Error::Net(_)) if self.connection_alive().await => {
                    self.legacy_events.store(true, Ordering::Relaxed);
                }
                r => return r,
            }
        }
        self.subscribe_with(&Request::Subscribe).await
    }

    async fn connection_alive(&self) -> bool {
        self.conn
            .lock()
            .await
            .as_ref()
            .is_some_and(|c| c.close_reason().is_none())
    }

    async fn subscribe_with(&self, req: &Request) -> Result<Subscription> {
        let conn = self.connection().await?;
        let (mut send, mut recv) = conn
            .open_bi()
            .await
            .map_err(|e| Error::Net(e.to_string()))?;
        net::write_frame(&mut send, req).await?;
        // Not `Error::Net`: a slow answer isn't an older Fuji.
        match tokio::time::timeout(REQUEST_TIMEOUT, net::read_frame::<Response>(&mut recv))
            .await
            .map_err(|_| Error::Other("Fuji didn't answer in time.".into()))?
        {
            Ok(Some(Response::Ok)) => Ok(Subscription { recv, _conn: conn }),
            Ok(Some(Response::Error { message })) => Err(Error::Remote(message)),
            Ok(_) | Err(_) => Err(Error::Net("Fuji closed the connection.".into())),
        }
    }
}

pub fn unexpected(r: &Response) -> Error {
    Error::Other(format!("unexpected answer from Fuji: {r:?}"))
}
