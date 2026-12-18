//! What the phone keeps between launches, in the app's data folder:
//!
//! - `fuji-link/key`: the phone's iroh secret key (32 bytes). Fuji knows
//!   the phone by its public half, so it must stay the same after pairing.
//! - `fuji-link/computer.json`: the paired computer (`remote::client::Computer`).

use std::io::Write;
use std::path::{Path, PathBuf};

use remote::client::Computer;
use remote::net;

const FOLDER: &str = "fuji-link";
const KEY: &str = "key";
const COMPUTER: &str = "computer.json";

fn folder(dir: &Path) -> PathBuf {
    dir.join(FOLDER)
}

fn err(what: &str, e: impl std::fmt::Display) -> String {
    format!("Couldn't {what}: {e}")
}

/// Writes `bytes` to `path` through a temporary file, so a crash never
/// leaves half a file; only this app can read it.
fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let parent = path.parent().expect("a file in a folder");
    std::fs::create_dir_all(parent).map_err(|e| err("create the app's folder", e))?;
    let tmp = path.with_extension("tmp");
    {
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut f = opts.open(&tmp).map_err(|e| err("save", e))?;
        f.write_all(bytes).map_err(|e| err("save", e))?;
        f.sync_all().map_err(|e| err("save", e))?;
    }
    std::fs::rename(&tmp, path).map_err(|e| err("save", e))
}

/// The phone's key, if it has one.
pub fn load_key(dir: &Path) -> Result<Option<iroh::SecretKey>, String> {
    match std::fs::read(folder(dir).join(KEY)) {
        Ok(bytes) => net::secret_key_from(&bytes)
            .map(Some)
            .map_err(|e| e.to_string()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(err("read the phone's key", e)),
    }
}

/// The phone's key, made and saved the first time.
pub fn load_or_create_key(dir: &Path) -> Result<iroh::SecretKey, String> {
    if let Some(k) = load_key(dir)? {
        return Ok(k);
    }
    let k = net::new_secret_key();
    write_atomic(&folder(dir).join(KEY), &k.to_bytes())?;
    Ok(k)
}

/// The paired computer, if there is one.
pub fn load_computer(dir: &Path) -> Result<Option<Computer>, String> {
    match std::fs::read(folder(dir).join(COMPUTER)) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(|_| "The saved pairing is damaged. Pair again.".to_string()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(err("read the pairing", e)),
    }
}

pub fn save_computer(dir: &Path, computer: &Computer) -> Result<(), String> {
    let json = serde_json::to_vec_pretty(computer).map_err(|e| err("save the pairing", e))?;
    write_atomic(&folder(dir).join(COMPUTER), &json)
}

/// Deletes the pairing and the key: the next pairing starts as a new phone.
pub fn clear(dir: &Path) -> Result<(), String> {
    for name in [COMPUTER, KEY] {
        match std::fs::remove_file(folder(dir).join(name)) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(err("forget the computer", e)),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_is_made_once_and_kept() {
        let tmp = tempfile::tempdir().unwrap();
        assert!(load_key(tmp.path()).unwrap().is_none());
        let a = load_or_create_key(tmp.path()).unwrap();
        let b = load_or_create_key(tmp.path()).unwrap();
        assert_eq!(a.to_bytes(), b.to_bytes());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(tmp.path().join("fuji-link/key"))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }

    #[test]
    fn computer_round_trips_and_clears() {
        let tmp = tempfile::tempdir().unwrap();
        assert!(load_computer(tmp.path()).unwrap().is_none());
        let key = net::new_secret_key();
        let t = remote::Ticket {
            id: key.public().to_string(),
            relay: Some("https://aps1-1.relay.n0.iroh.network./".into()),
            addrs: vec!["192.168.1.4:51000".into()],
            secret: "S".into(),
            name: "Mee's Mac".into(),
        };
        let c = Computer {
            name: t.name.clone(),
            addr: net::ticket_addr(&t).unwrap(),
        };
        save_computer(tmp.path(), &c).unwrap();
        load_or_create_key(tmp.path()).unwrap();
        assert_eq!(load_computer(tmp.path()).unwrap(), Some(c));
        clear(tmp.path()).unwrap();
        assert!(load_computer(tmp.path()).unwrap().is_none());
        assert!(load_key(tmp.path()).unwrap().is_none());
        // Twice is fine.
        clear(tmp.path()).unwrap();
    }

    #[test]
    fn damaged_files_are_errors_not_panics() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join("fuji-link")).unwrap();
        std::fs::write(tmp.path().join("fuji-link/computer.json"), b"{").unwrap();
        std::fs::write(tmp.path().join("fuji-link/key"), b"short").unwrap();
        assert!(load_computer(tmp.path()).is_err());
        assert!(load_key(tmp.path()).is_err());
    }
}
