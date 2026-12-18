//! What the computer keeps on disk: its key and the paired phones.
//!
//! `<dir>/mobile.key` holds the 32-byte secret key (readable by the user
//! only). `<dir>/mobile.json` lists the paired phones.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::proto::PushTarget;
use crate::{Error, Result};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Device {
    /// The phone's endpoint id (public key), hex.
    pub id: String,
    pub name: String,
    pub paired_at: i64,
    #[serde(default)]
    pub last_seen: Option<i64>,
    #[serde(default)]
    pub push: Option<PushTarget>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Devices {
    #[serde(default)]
    pub devices: Vec<Device>,
}

impl Devices {
    pub fn get(&self, id: &str) -> Option<&Device> {
        self.devices.iter().find(|d| d.id == id)
    }

    pub fn get_mut(&mut self, id: &str) -> Option<&mut Device> {
        self.devices.iter_mut().find(|d| d.id == id)
    }

    /// Adds a phone, replacing an earlier pairing of the same phone.
    pub fn add(&mut self, d: Device) {
        self.devices.retain(|x| x.id != d.id);
        self.devices.push(d);
    }

    pub fn remove(&mut self, id: &str) -> bool {
        let n = self.devices.len();
        self.devices.retain(|d| d.id != id);
        n != self.devices.len()
    }
}

pub fn key_path(dir: &Path) -> PathBuf {
    dir.join("mobile.key")
}

pub fn devices_path(dir: &Path) -> PathBuf {
    dir.join("mobile.json")
}

/// The computer's key bytes, made on first use.
pub fn load_or_create_key(dir: &Path) -> Result<[u8; 32]> {
    let p = key_path(dir);
    match std::fs::read(&p) {
        Ok(b) => b.as_slice().try_into().map_err(|_| {
            Error::Other(format!(
                "{} is damaged; delete it to pair again",
                p.display()
            ))
        }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let mut b = [0u8; 32];
            getrandom::fill(&mut b).expect("the system has randomness");
            write_private(&p, &b)?;
            Ok(b)
        }
        Err(e) => Err(e.into()),
    }
}

pub fn load_devices(dir: &Path) -> Result<Devices> {
    match std::fs::read_to_string(devices_path(dir)) {
        Ok(s) if s.trim().is_empty() => Ok(Devices::default()),
        Ok(s) => Ok(serde_json::from_str(&s)?),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Devices::default()),
        Err(e) => Err(e.into()),
    }
}

pub fn save_devices(dir: &Path, d: &Devices) -> Result<()> {
    let json = serde_json::to_vec_pretty(d)?;
    write_private(&devices_path(dir), &json)
}

/// Writes through a temporary file, readable by the user only on unix.
fn write_private(path: &Path, bytes: &[u8]) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("tmp");
    {
        let mut o = std::fs::OpenOptions::new();
        o.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            o.mode(0o600);
        }
        let mut f = o.open(&tmp)?;
        std::io::Write::write_all(&mut f, bytes)?;
        f.sync_all()?;
    }
    std::fs::rename(&tmp, path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_is_made_once() {
        let dir = tempfile::tempdir().unwrap();
        let a = load_or_create_key(dir.path()).unwrap();
        let b = load_or_create_key(dir.path()).unwrap();
        assert_eq!(a, b);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let m = std::fs::metadata(key_path(dir.path())).unwrap();
            assert_eq!(m.permissions().mode() & 0o777, 0o600);
        }
    }

    #[test]
    fn devices_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        assert!(load_devices(dir.path()).unwrap().devices.is_empty());
        let mut d = Devices::default();
        let phone = Device {
            id: "aa".into(),
            name: "iPhone".into(),
            paired_at: 1,
            last_seen: None,
            push: None,
        };
        d.add(phone.clone());
        d.add(Device {
            name: "iPhone 2".into(),
            ..phone
        });
        assert_eq!(d.devices.len(), 1);
        save_devices(dir.path(), &d).unwrap();
        assert_eq!(load_devices(dir.path()).unwrap(), d);
        assert!(d.remove("aa"));
        assert!(!d.remove("aa"));
    }
}
