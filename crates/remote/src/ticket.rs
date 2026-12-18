//! The pairing code Fuji shows as a QR code.
//!
//! It holds where to reach the computer (its iroh endpoint id, home relay
//! and a few direct addresses), a one-time secret and the computer's name.
//! Written as `FUJI2` and upper-case base32 of a packed binary form, so the
//! QR code can use its compact alphanumeric mode, stays small enough for a
//! phone camera to read from a screen, and people can also paste it as text.
//! `FUJI1` (base32 of JSON, twice as long) is what Fuji 1.3 wrote; phones
//! still read it.

use data_encoding::BASE32_NOPAD;
use std::net::{IpAddr, SocketAddr};

use serde::{Deserialize, Serialize};

use crate::Error;

const PREFIX: &str = "FUJI2";
/// Fuji 1.3's codes: base32 of the ticket as JSON.
const PREFIX_V1: &str = "FUJI1";
/// Direct addresses kept in a ticket (the relay and DNS lookup find the rest).
const MAX_ADDRS: usize = 3;
/// The longest computer name kept in a ticket, in bytes.
const MAX_NAME: usize = 48;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ticket {
    /// The computer's endpoint id (public key), hex.
    pub id: String,
    /// The computer's home relay, when it has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relay: Option<String>,
    /// Direct UDP addresses (`ip:port`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub addrs: Vec<String>,
    /// One-time pairing secret, base32.
    pub secret: String,
    /// The computer's name.
    pub name: String,
}

impl Ticket {
    pub fn encode(&self) -> String {
        match self.pack() {
            Some(bytes) => format!("{PREFIX}{}", BASE32_NOPAD.encode(&bytes)),
            // Not Fuji's own id or secret (tests): the long form takes anything.
            None => self.encode_v1(),
        }
    }

    /// Fuji 1.3's form: base32 of the ticket as JSON, about twice as long.
    /// Phones still read it; tests use it as a dense QR code.
    pub fn encode_v1(&self) -> String {
        let mut t = self.clone();
        t.addrs.truncate(4);
        let json = serde_json::to_vec(&t).expect("a ticket serializes");
        format!("{PREFIX_V1}{}", BASE32_NOPAD.encode(&json))
    }

    /// The packed form: the id (32 bytes), the secret (length, bytes), the
    /// relay (length, UTF-8), the addresses (count, then 4 or 6, the IP and
    /// the port) and the name (the rest, UTF-8). Addresses a phone can't use
    /// (loopback, IPv6 link-local) are left out. `None` when the id isn't
    /// 64 hex digits or the secret isn't base32.
    fn pack(&self) -> Option<Vec<u8>> {
        let id = hex_bytes(&self.id).filter(|b| b.len() == 32)?;
        let secret = BASE32_NOPAD.decode(self.secret.as_bytes()).ok()?;
        let relay = self.relay.as_deref().unwrap_or("");
        if secret.len() > 255 || relay.len() > 255 {
            return None;
        }
        let mut out = id;
        out.push(secret.len() as u8);
        out.extend(&secret);
        out.push(relay.len() as u8);
        out.extend(relay.as_bytes());
        let addrs: Vec<SocketAddr> = self
            .addrs
            .iter()
            .filter_map(|a| a.parse::<SocketAddr>().ok())
            .filter(|a| usable(a.ip()))
            .take(MAX_ADDRS)
            .collect();
        out.push(addrs.len() as u8);
        for a in addrs {
            match a.ip() {
                IpAddr::V4(ip) => {
                    out.push(4);
                    out.extend(ip.octets());
                }
                IpAddr::V6(ip) => {
                    out.push(6);
                    out.extend(ip.octets());
                }
            }
            out.extend(a.port().to_be_bytes());
        }
        let mut end = self.name.len().min(MAX_NAME);
        while !self.name.is_char_boundary(end) {
            end -= 1;
        }
        out.extend(&self.name.as_bytes()[..end]);
        Some(out)
    }

    fn unpack(b: &[u8]) -> Option<Ticket> {
        let mut r = Reader(b);
        let id = r.take(32)?.iter().map(|x| format!("{x:02x}")).collect();
        let n = r.byte()? as usize;
        let secret = BASE32_NOPAD.encode(r.take(n)?);
        let n = r.byte()? as usize;
        let relay = std::str::from_utf8(r.take(n)?).ok()?.to_string();
        let mut addrs = Vec::new();
        for _ in 0..r.byte()? {
            let ip = match r.byte()? {
                4 => IpAddr::from(<[u8; 4]>::try_from(r.take(4)?).ok()?),
                6 => IpAddr::from(<[u8; 16]>::try_from(r.take(16)?).ok()?),
                _ => return None,
            };
            let port = u16::from_be_bytes(r.take(2)?.try_into().ok()?);
            addrs.push(SocketAddr::new(ip, port).to_string());
        }
        let name = std::str::from_utf8(r.0).ok()?.to_string();
        Some(Ticket {
            id,
            relay: (!relay.is_empty()).then_some(relay),
            addrs,
            secret,
            name,
        })
    }

    /// Reads a ticket, ignoring case, spaces and line breaks (pasted text).
    pub fn decode(s: &str) -> Result<Ticket, Error> {
        let clean: String = s
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect::<String>()
            .to_ascii_uppercase();
        let damaged = || Error::Ticket("the pairing code is damaged".into());
        let t: Ticket = if let Some(body) = clean.strip_prefix(PREFIX) {
            let bytes = BASE32_NOPAD
                .decode(body.as_bytes())
                .map_err(|_| damaged())?;
            Ticket::unpack(&bytes).ok_or_else(damaged)?
        } else if let Some(body) = clean.strip_prefix(PREFIX_V1) {
            let json = BASE32_NOPAD
                .decode(body.as_bytes())
                .map_err(|_| damaged())?;
            serde_json::from_slice(&json).map_err(|_| damaged())?
        } else {
            return Err(Error::Ticket("this isn't a Fuji pairing code".into()));
        };
        if t.id.len() != 64 || !t.id.chars().all(|c| c.is_ascii_hexdigit()) {
            return Err(Error::Ticket("the pairing code has no computer id".into()));
        }
        Ok(t)
    }
}

/// An address a phone could reach: not loopback, not IPv6 link-local (which
/// needs the interface it was seen on).
fn usable(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => !ip.is_loopback() && !ip.is_unspecified(),
        IpAddr::V6(ip) => {
            !ip.is_loopback() && !ip.is_unspecified() && (ip.segments()[0] & 0xffc0) != 0xfe80
        }
    }
}

fn hex_bytes(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok())
        .collect()
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        if self.0.len() < n {
            return None;
        }
        let (head, rest) = self.0.split_at(n);
        self.0 = rest;
        Some(head)
    }

    fn byte(&mut self) -> Option<u8> {
        self.take(1).map(|b| b[0])
    }
}

/// A new random secret for a pairing window, base32.
pub fn new_secret() -> String {
    let mut b = [0u8; 20];
    getrandom::fill(&mut b).expect("the system has randomness");
    BASE32_NOPAD.encode(&b)
}

/// Compares secrets without leaking how much matched.
pub fn secrets_match(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ticket() -> Ticket {
        Ticket {
            id: "ab".repeat(32),
            relay: Some("https://aps1-1.relay.n0.iroh.network./".into()),
            addrs: vec![
                "192.168.1.4:51000".into(),
                "[fe80::1]:51000".into(),
                "10.0.0.2:1".into(),
                "10.0.0.3:1".into(),
                "10.0.0.4:1".into(),
            ],
            secret: new_secret(),
            name: "Mee's MacBook Pro".into(),
        }
    }

    #[test]
    fn round_trips_and_stays_qr_friendly() {
        let t = ticket();
        let s = t.encode();
        assert!(s.starts_with("FUJI2"));
        assert!(
            s.chars()
                .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit()),
            "QR alphanumeric mode: {s}"
        );
        let back = Ticket::decode(&s).unwrap();
        assert_eq!(back.id, t.id);
        assert_eq!(back.relay, t.relay);
        // The link-local address is left out; the rest keep their order.
        assert_eq!(
            back.addrs,
            ["192.168.1.4:51000", "10.0.0.2:1", "10.0.0.3:1"]
        );
        assert_eq!(back.secret, t.secret);
        assert_eq!(back.name, t.name);
        // Pasted text: lower case, wrapped.
        let pasted = format!("{}\n {}", s[..20].to_lowercase(), &s[20..]);
        assert_eq!(Ticket::decode(&pasted).unwrap().id, t.id);
    }

    #[test]
    fn short_enough_for_a_phone_camera() {
        // A real Mac's ticket: an IPv6 address too, and a longer name.
        let mut t = ticket();
        t.addrs
            .insert(1, "[2001:db8:1234:5678:9abc:def0:1234:5678]:51000".into());
        t.name = "Mee's MacBook Pro (Work, 16-inch, 2026) with a long name".into();
        let s = t.encode();
        assert!(s.len() <= 300, "{} characters: {s}", s.len());
        assert!(t.encode_v1().len() > 2 * s.len() - 100);
        let back = Ticket::decode(&s).unwrap();
        assert_eq!(
            back.addrs[1],
            "[2001:db8:1234:5678:9abc:def0:1234:5678]:51000"
        );
        assert_eq!(
            back.name,
            "Mee's MacBook Pro (Work, 16-inch, 2026) with a l"
        );
    }

    #[test]
    fn reads_fuji_1_3_codes() {
        let t = ticket();
        let s = t.encode_v1();
        assert!(s.starts_with("FUJI1"));
        let back = Ticket::decode(&s.to_lowercase()).unwrap();
        assert_eq!(back.id, t.id);
        assert_eq!(back.secret, t.secret);
        assert_eq!(back.addrs.len(), 4);
    }

    #[test]
    fn a_name_cut_inside_a_character_stays_text() {
        let mut t = ticket();
        t.name = "ก".repeat(30); // 3 bytes each
        let back = Ticket::decode(&t.encode()).unwrap();
        assert_eq!(back.name, "ก".repeat(16));
    }

    #[test]
    fn rejects_other_text() {
        assert!(Ticket::decode("hello").is_err());
        assert!(Ticket::decode("FUJI1!!!!").is_err());
        let bad = format!(
            "FUJI1{}",
            BASE32_NOPAD.encode(br#"{"id":"x","secret":"s","name":"n"}"#)
        );
        assert!(Ticket::decode(&bad).is_err());
        assert!(Ticket::decode("FUJI2AAAA").is_err());
        let short = Ticket::decode(&ticket().encode()[..60]);
        assert!(short.is_err());
    }

    #[test]
    fn secrets() {
        let a = new_secret();
        assert_eq!(a.len(), 32);
        assert_ne!(a, new_secret());
        assert!(secrets_match(&a, &a.clone()));
        assert!(!secrets_match(&a, &new_secret()));
        assert!(!secrets_match(&a, "short"));
    }
}
