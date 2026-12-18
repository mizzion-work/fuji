//! The fuji phone app's Rust, an nshm of the app's own (`nsh.json`
//! `"dependencies"`): what `src/link.ts` imports from `fuji-link`.
//!
//! It pairs the phone with Fuji on a computer and carries the app's requests
//! to it over iroh, using the `remote` crate's client. Everything crosses
//! the boundary as JSON strings in the shape of `remote::proto`, so the
//! TypeScript side reads the protocol as Fuji writes it.
//!
//! NSH polls `async` module functions on its own executor, while iroh needs
//! tokio: [`bridge`] keeps one tokio runtime for the app and hands each call
//! over to it.

mod bridge;
pub mod link;
pub mod qr;
pub mod store;

use std::path::PathBuf;
use std::sync::LazyLock;

use nsh_core::prelude::*;

use crate::link::Links;

/// The app's one connection state (the paired computer, its connection and
/// event stream).
static LINKS: LazyLock<Links> = LazyLock::new(Links::internet);

/// What the nshm exports to TSX, imported from `fuji-link`.
#[native_module("fuji-link")]
fn native(registry: &mut Registry) {
    registry.module::<FujiLink>();
}

/// Pairs with Fuji on a computer and talks to it.
#[module]
pub struct FujiLink;

#[module]
impl FujiLink {
    /// The paired computer's name, or `null` when the phone isn't paired.
    pub fn status() -> Option<String> {
        let dir = app_dir().ok()?;
        store::load_computer(&dir).ok().flatten().map(|c| c.name)
    }

    /// Pairs with the computer whose code (`FUJI1…`, from its QR code or
    /// pasted) is `code`, naming this phone `device`; the computer's name.
    pub async fn pair(code: String, device: String) -> Result<String, String> {
        // The app's folder is only known on the engine thread: read it here,
        // before the work moves to the network runtime.
        let dir = app_dir()?;
        bridge::run(async move { LINKS.pair(&dir, &code, &device).await }).await
    }

    /// Sends one request (a `remote::proto::Request` as JSON) and resolves
    /// with Fuji's answer (a `Response` as JSON). Fuji's errors reject.
    pub async fn request(json: String) -> Result<String, String> {
        let dir = app_dir()?;
        bridge::run(async move { LINKS.request(&dir, &json).await }).await
    }

    /// Waits up to 25 seconds for the next event from Fuji (an `Event` as
    /// JSON); `"null"` when none came. Rejects while Fuji can't be reached.
    pub async fn next_event() -> Result<String, String> {
        let dir = app_dir()?;
        bridge::run(async move { LINKS.next_event(&dir, link::EVENT_WAIT).await }).await
    }

    /// Forgets the computer: tells Fuji to remove this phone (when it can be
    /// reached) and deletes what the phone kept. Resolves with whether Fuji
    /// was told.
    pub async fn forget() -> Result<bool, String> {
        let dir = app_dir()?;
        bridge::run(async move { LINKS.forget(&dir).await }).await
    }

    /// Reads the pairing code from the QR code in the image at `path` (a
    /// photo of the computer's screen).
    pub async fn decode_qr(path: String) -> Result<String, String> {
        bridge::run_blocking(move || qr::decode_file(&PathBuf::from(path))).await
    }
}

fn app_dir() -> Result<PathBuf, String> {
    nsh_core::data_dir().ok_or_else(|| "This device has no folder for the app's data.".to_string())
}
