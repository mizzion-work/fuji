//! iroh plumbing shared by the computer and the phone.

use std::net::SocketAddr;
use std::str::FromStr;

use iroh::endpoint::{RecvStream, SendStream, presets};
use iroh::{Endpoint, EndpointAddr, PublicKey, RelayMode, RelayUrl, SecretKey, TransportAddr};
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::proto::{self, MAX_FRAME};
use crate::{Error, Result, Ticket};

/// Which network an endpoint uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Network {
    /// n0's public relays and address lookup: works across networks.
    #[default]
    Internet,
    /// Direct addresses only, no relay or lookup (tests, same machine).
    Local,
}

/// Binds an endpoint with this key.
pub async fn endpoint(key: SecretKey, network: Network, alpns: Vec<Vec<u8>>) -> Result<Endpoint> {
    let builder = match network {
        Network::Internet => Endpoint::builder(presets::N0),
        Network::Local => Endpoint::builder(presets::Minimal).relay_mode(RelayMode::Disabled),
    };
    builder
        .secret_key(key)
        .alpns(alpns)
        .bind()
        .await
        .map_err(|e| Error::Net(format!("couldn't start networking: {e}")))
}

pub fn secret_key_from(bytes: &[u8]) -> Result<SecretKey> {
    let b: [u8; 32] = bytes
        .try_into()
        .map_err(|_| Error::Other("the key file is damaged".into()))?;
    Ok(SecretKey::from_bytes(&b))
}

pub fn new_secret_key() -> SecretKey {
    let mut b = [0u8; 32];
    getrandom::fill(&mut b).expect("the system has randomness");
    SecretKey::from_bytes(&b)
}

pub fn public_key(hex: &str) -> Result<PublicKey> {
    PublicKey::from_str(hex).map_err(|_| Error::Ticket("bad computer id".into()))
}

/// Where a ticket says the computer is.
pub fn ticket_addr(t: &Ticket) -> Result<EndpointAddr> {
    let mut addr = EndpointAddr::new(public_key(&t.id)?);
    if let Some(r) = &t.relay
        && let Ok(url) = RelayUrl::from_str(r)
    {
        addr = addr.with_relay_url(url);
    }
    for a in &t.addrs {
        if let Ok(sa) = SocketAddr::from_str(a) {
            addr = addr.with_ip_addr(sa);
        }
    }
    Ok(addr)
}

/// A ticket for this endpoint's current address.
pub fn ticket_for(addr: &EndpointAddr, secret: &str, name: &str) -> Ticket {
    let mut relay = None;
    let mut addrs: Vec<SocketAddr> = Vec::new();
    for a in &addr.addrs {
        match a {
            TransportAddr::Relay(u) if relay.is_none() => relay = Some(u.to_string()),
            TransportAddr::Ip(sa) => addrs.push(*sa),
            _ => {}
        }
    }
    // IPv4 first: phones on the same Wi-Fi reach those most often.
    addrs.sort_by_key(|a| (!a.is_ipv4(), a.ip().is_loopback()));
    Ticket {
        id: addr.id.to_string(),
        relay,
        addrs: addrs.iter().map(ToString::to_string).collect(),
        secret: secret.to_string(),
        name: name.to_string(),
    }
}

pub async fn write_frame<T: Serialize>(send: &mut SendStream, value: &T) -> Result<()> {
    let bytes = proto::encode(value)?;
    send.write_all(&bytes)
        .await
        .map_err(|e| Error::Net(e.to_string()))
}

/// Reads one frame; `Ok(None)` when the stream ended cleanly before it.
pub async fn read_frame<T: DeserializeOwned>(recv: &mut RecvStream) -> Result<Option<T>> {
    let mut head = [0u8; 4];
    match recv.read_exact(&mut head).await {
        Ok(()) => {}
        Err(iroh::endpoint::ReadExactError::FinishedEarly(0)) => return Ok(None),
        Err(e) => return Err(Error::Net(e.to_string())),
    }
    let n = proto::decode_len(head)?;
    debug_assert!(n <= MAX_FRAME);
    let mut body = vec![0u8; n];
    recv.read_exact(&mut body)
        .await
        .map_err(|e| Error::Net(e.to_string()))?;
    proto::decode(&body).map(Some)
}
