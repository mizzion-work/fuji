//! The pairing code Fuji shows as a QR code.
//!
//! It holds where to reach the computer (its iroh endpoint id, home relay
//! and a few direct addresses), a one-time secret and the computer's name.
//! Encoded as `FUJI1` and upper-case base32, so the QR code can use its
//! compact alphanumeric mode and people can also paste it as text.

use data_encoding::BASE32_NOPAD;
use serde::{Deserialize, Serialize};

use crate::Error;

const PREFIX: &str = "FUJI1";
/// Direct addresses kept in a ticket (the relay and DNS lookup find the rest).
const MAX_ADDRS: usize = 4;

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
        let mut t = self.clone();
        t.addrs.truncate(MAX_ADDRS);
        let json = serde_json::to_vec(&t).expect("a ticket serializes");
        format!("{PREFIX}{}", BASE32_NOPAD.encode(&json))
    }

    /// Reads a ticket, ignoring case, spaces and line breaks (pasted text).
    pub fn decode(s: &str) -> Result<Ticket, Error> {
        let clean: String = s
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect::<String>()
            .to_ascii_uppercase();
        let body = clean
            .strip_prefix(PREFIX)
            .ok_or_else(|| Error::Ticket("this isn't a Fuji pairing code".into()))?;
        let json = BASE32_NOPAD
            .decode(body.as_bytes())
            .map_err(|_| Error::Ticket("the pairing code is damaged".into()))?;
        let t: Ticket = serde_json::from_slice(&json)
            .map_err(|_| Error::Ticket("the pairing code is damaged".into()))?;
        if t.id.len() != 64 || !t.id.chars().all(|c| c.is_ascii_hexdigit()) {
            return Err(Error::Ticket("the pairing code has no computer id".into()));
        }
        Ok(t)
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
        assert!(s.starts_with("FUJI1"));
        assert!(
            s.chars()
                .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit()),
            "QR alphanumeric mode: {s}"
        );
        let back = Ticket::decode(&s).unwrap();
        assert_eq!(back.addrs.len(), MAX_ADDRS);
        assert_eq!(back.secret, t.secret);
        assert_eq!(back.name, t.name);
        // Pasted text: lower case, wrapped.
        let pasted = format!("{}\n {}", s[..20].to_lowercase(), &s[20..]);
        assert_eq!(Ticket::decode(&pasted).unwrap().id, t.id);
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
