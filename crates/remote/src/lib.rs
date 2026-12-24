//! Fuji on a phone: the protocol between Fuji on the computer and the Fuji
//! phone app, over [iroh](https://iroh.computer) (end-to-end encrypted QUIC
//! that finds the computer by its key, directly or through a relay that
//! only sees encrypted bytes).
//!
//! - [`proto`] and [`ticket`]: what both sides say, no networking.
//! - `host` (feature `host`, the default): what Fuji runs on the computer.
//!   It shares the worktree boards of the repositories Fuji has open, lets
//!   paired phones answer agents and review, and sends content-free push
//!   pings.
//! - `client` (feature `client`): what the phone app runs.
//!
//! Nothing here lands, merges or deletes: those stay on the computer. Paired
//! phones run commands only through `terminal`, and only while the person
//! allows it in Settings ▸ Mobile (off by default; the host enforces it).

pub mod proto;
pub mod ticket;

#[cfg(feature = "net")]
pub mod net;

#[cfg(feature = "client")]
pub mod client;

#[cfg(feature = "host")]
pub mod backend;
#[cfg(feature = "host")]
pub mod host;
#[cfg(feature = "host")]
pub mod store;
#[cfg(feature = "host")]
pub mod terminal;

pub use ticket::Ticket;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("message too large ({0} bytes)")]
    TooLarge(usize),
    #[error("bad message: {0}")]
    Json(#[from] serde_json::Error),
    #[error("{0}")]
    Io(#[from] std::io::Error),
    #[error("{0}")]
    Ticket(String),
    /// Connecting or talking over the network failed.
    #[error("{0}")]
    Net(String),
    /// The other side answered with an error.
    #[error("{0}")]
    Remote(String),
    #[error("{0}")]
    Other(String),
}

pub type Result<T, E = Error> = std::result::Result<T, E>;
