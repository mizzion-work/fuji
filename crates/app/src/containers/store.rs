//! What Fuji remembers about containers (`<config dir>/fuji/containers.json`).
//!
//! Containers are machine-wide, so this is one file for every window and
//! repository, keyed by worktree path. It keeps:
//! - every container Fuji has seen belong to a worktree (name, last id,
//!   image, Compose project and files, last state), so the Containers view
//!   still lists it after it is removed or the runtime restarts, and can
//!   bring a Compose project back with `compose up`;
//! - images and volumes seen belong to a worktree;
//! - links made by hand ("Link to this worktree") and unlinks;
//! - per worktree: start its stopped containers when its tab opens, and the
//!   scope the view was left on.
//!
//! Every change is a read-modify-write under a process-wide lock, so the
//! panes of several tabs and windows don't overwrite each other.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use super::engine::{self, Memory, Owners, Root, Snapshot};

/// A container seen belonging to a worktree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct SeenContainer {
    pub name: String,
    pub id: String,
    pub image: String,
    pub worktree: PathBuf,
    /// Last state seen ("Running", "Stopped"…).
    pub state: String,
    pub compose_project: Option<String>,
    pub compose_service: Option<String>,
    pub compose_dir: Option<String>,
    pub compose_files: Vec<String>,
    /// Unix seconds.
    pub last_seen: i64,
}

/// An image (by id) or volume (by name) seen belonging to a worktree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct SeenItem {
    pub key: String,
    pub worktree: PathBuf,
    pub label: String,
}

/// A container linked to a worktree by hand.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Link {
    pub name: String,
    pub worktree: PathBuf,
}

/// Which containers the view lists.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Scope {
    /// This tab's worktree.
    Worktree,
    /// Every worktree of this repository.
    #[default]
    Repository,
    /// Every tab of this tab's group.
    Group,
    /// Everything the runtime has.
    All,
}

impl Scope {
    pub const ALL: [Scope; 4] = [Scope::Worktree, Scope::Repository, Scope::Group, Scope::All];

    pub fn label(self) -> &'static str {
        match self {
            Scope::Worktree => "This Worktree",
            Scope::Repository => "Repository",
            Scope::Group => "Group",
            Scope::All => "All",
        }
    }
}

/// Per-worktree settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct WorktreePrefs {
    pub path: PathBuf,
    /// Start this worktree's stopped containers when its tab opens.
    pub auto_start: bool,
    pub scope: Scope,
}

/// The whole file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Store {
    /// Program name or path of the runtime CLI; empty finds `docker`, then
    /// `podman`.
    pub runtime: String,
    pub containers: Vec<SeenContainer>,
    pub images: Vec<SeenItem>,
    pub volumes: Vec<SeenItem>,
    pub manual: Vec<Link>,
    /// Container names the person unlinked from every worktree.
    pub unlinked: Vec<String>,
    pub worktrees: Vec<WorktreePrefs>,
}

fn same(a: &Path, b: &Path) -> bool {
    engine::norm(&a.to_string_lossy()) == engine::norm(&b.to_string_lossy())
}

impl Memory for Store {
    fn manual(&self, name: &str) -> Option<&Path> {
        self.manual
            .iter()
            .find(|l| l.name == name)
            .map(|l| l.worktree.as_path())
    }
    fn remembered(&self, name: &str) -> Option<&Path> {
        self.containers
            .iter()
            .find(|c| c.name == name)
            .map(|c| c.worktree.as_path())
    }
    fn unlinked(&self, name: &str) -> bool {
        self.unlinked.iter().any(|n| n == name)
    }
}

/// `<config dir>/fuji/containers.json`.
pub fn default_path() -> Option<PathBuf> {
    git_core::board_agent::config_dir().map(|d| d.join("fuji").join("containers.json"))
}

static LOCK: Mutex<()> = Mutex::new(());

impl Store {
    /// Reads the file; a missing or broken file is an empty store.
    pub fn load(path: &Path) -> Self {
        std::fs::read(path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let json = serde_json::to_vec_pretty(self).map_err(std::io::Error::other)?;
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, json)?;
        std::fs::rename(&tmp, path)
    }

    /// Loads, changes and saves the file under the lock; returns the result.
    pub fn update(path: &Path, f: impl FnOnce(&mut Store)) -> Store {
        let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut s = Self::load(path);
        let before = s.clone();
        f(&mut s);
        if s != before
            && let Err(e) = s.save(path)
        {
            eprintln!("fuji: saving containers.json failed: {e}");
        }
        s
    }

    pub fn prefs(&self, worktree: &Path) -> WorktreePrefs {
        self.worktrees
            .iter()
            .find(|w| same(&w.path, worktree))
            .cloned()
            .unwrap_or_else(|| WorktreePrefs {
                path: worktree.to_path_buf(),
                ..Default::default()
            })
    }

    pub fn set_prefs(&mut self, worktree: &Path, f: impl FnOnce(&mut WorktreePrefs)) {
        let ix = match self.worktrees.iter().position(|w| same(&w.path, worktree)) {
            Some(i) => i,
            None => {
                self.worktrees.push(WorktreePrefs {
                    path: worktree.to_path_buf(),
                    ..Default::default()
                });
                self.worktrees.len() - 1
            }
        };
        f(&mut self.worktrees[ix]);
    }

    /// Links `name` to `worktree` by hand.
    pub fn link(&mut self, name: &str, worktree: &Path) {
        self.unlinked.retain(|n| n != name);
        self.manual.retain(|l| l.name != name);
        self.manual.push(Link {
            name: name.to_string(),
            worktree: worktree.to_path_buf(),
        });
    }

    /// Detaches `name` from every worktree (and forgets it).
    pub fn unlink(&mut self, name: &str) {
        self.manual.retain(|l| l.name != name);
        self.forget(name);
        if !self.unlinked.iter().any(|n| n == name) {
            self.unlinked.push(name.to_string());
        }
    }

    /// Drops what Fuji remembers about container `name`.
    pub fn forget(&mut self, name: &str) {
        self.containers.retain(|c| c.name != name);
    }

    pub fn forget_image(&mut self, id: &str) {
        self.images.retain(|i| i.key != id);
    }

    pub fn forget_volume(&mut self, name: &str) {
        self.volumes.retain(|v| v.key != name);
    }

    /// Remembers what `owners` attributed in `snap` (only roots in `roots`),
    /// and drops entries of worktrees that no longer exist on disk.
    pub fn record(&mut self, snap: &Snapshot, owners: &Owners, roots: &[Root], now: i64) {
        for c in &snap.containers {
            let Some((i, _)) = owners.containers.get(&c.id) else {
                continue;
            };
            let worktree = roots[*i].path.clone();
            let seen = SeenContainer {
                name: c.name.clone(),
                id: c.id.clone(),
                image: c.image.clone(),
                worktree,
                state: c.state.as_str().to_string(),
                compose_project: c.compose_project().map(String::from),
                compose_service: c.compose_service().map(String::from),
                compose_dir: c.compose_dir().map(String::from),
                compose_files: c.compose_files(),
                last_seen: now,
            };
            match self.containers.iter_mut().find(|s| s.name == c.name) {
                Some(s) => *s = seen,
                None => self.containers.push(seen),
            }
        }
        let upsert = |list: &mut Vec<SeenItem>, key: &str, label: String, i: usize| {
            let worktree = roots[i].path.clone();
            match list.iter_mut().find(|s| s.key == key) {
                Some(s) => {
                    s.worktree = worktree;
                    s.label = label;
                }
                None => list.push(SeenItem {
                    key: key.to_string(),
                    worktree,
                    label,
                }),
            }
        };
        for img in &snap.images {
            if let Some(&i) = owners.images.get(&img.id).and_then(|v| v.first()) {
                upsert(&mut self.images, &img.id, img.display(), i);
            }
        }
        for vol in &snap.volumes {
            if let Some(&i) = owners.volumes.get(&vol.name).and_then(|v| v.first()) {
                upsert(&mut self.volumes, &vol.name, vol.name.clone(), i);
            }
        }
        // Images and volumes that no longer exist are forgotten (they can't
        // come back with the same id); containers stay until forgotten.
        let image_ids: HashSet<&str> = snap.images.iter().map(|i| i.id.as_str()).collect();
        self.images.retain(|i| image_ids.contains(i.key.as_str()));
        let volume_names: HashSet<&str> = snap.volumes.iter().map(|v| v.name.as_str()).collect();
        self.volumes
            .retain(|v| volume_names.contains(v.key.as_str()));
        let gone = |p: &Path| !p.as_os_str().is_empty() && !p.exists();
        self.containers.retain(|c| !gone(&c.worktree));
        self.manual.retain(|l| !gone(&l.worktree));
        self.worktrees.retain(|w| !gone(&w.path));
    }

    /// Remembered containers of `roots` that the runtime no longer has.
    pub fn missing<'a>(
        &'a self,
        snap: &Snapshot,
        roots: &'a [Root],
    ) -> impl Iterator<Item = (usize, &'a SeenContainer)> + 'a {
        let names: HashSet<String> = snap.containers.iter().map(|c| c.name.clone()).collect();
        self.containers.iter().filter_map(move |c| {
            if names.contains(&c.name) {
                return None;
            }
            let k = engine::norm(&c.worktree.to_string_lossy());
            roots.iter().position(|r| r.key == k).map(|i| (i, c))
        })
    }

    /// Image id → worktree, for [`engine::owners`].
    pub fn image_owner(&self, id: &str) -> Option<PathBuf> {
        self.images
            .iter()
            .find(|i| i.key == id)
            .map(|i| i.worktree.clone())
    }

    /// Volume name → worktree, for [`engine::owners`].
    pub fn volume_owner(&self, name: &str) -> Option<PathBuf> {
        self.volumes
            .iter()
            .find(|i| i.key == name)
            .map(|i| i.worktree.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::containers::engine::parse_containers;

    fn snap(dir: &Path) -> Snapshot {
        let json = format!(
            r#"[{{"Id":"id1","Name":"/web","Image":"sha256:i","State":{{"Status":"exited"}},
                "Config":{{"Image":"node","Labels":{{
                  "com.docker.compose.project":"p",
                  "com.docker.compose.project.working_dir":{dir:?}}}}},"Mounts":[]}}]"#,
            dir = dir.to_string_lossy()
        );
        Snapshot {
            containers: parse_containers(&json).unwrap(),
            ..Default::default()
        }
    }

    #[test]
    fn remembers_and_reports_missing() {
        let tmp = tempfile::tempdir().unwrap();
        let wt = tmp.path().join("repo");
        std::fs::create_dir_all(&wt).unwrap();
        let roots = vec![Root::new(wt.clone())];
        let s = snap(&wt);
        let mut store = Store::default();
        let o = engine::owners(&s, &roots, &store, &|_| None, &|_| None);
        store.record(&s, &o, &roots, 1);
        assert_eq!(store.containers.len(), 1);
        assert_eq!(store.containers[0].compose_project.as_deref(), Some("p"));
        assert_eq!(store.containers[0].state, "Stopped");
        assert_eq!(store.missing(&s, &roots).count(), 0);
        let empty = Snapshot::default();
        let missing: Vec<_> = store.missing(&empty, &roots).collect();
        assert_eq!(missing.len(), 1);
        assert_eq!(missing[0].1.name, "web");
        // Remembered even without the label now.
        assert_eq!(store.remembered("web"), Some(wt.as_path()));
    }

    #[test]
    fn round_trips_and_drops_removed_worktrees() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("fuji").join("containers.json");
        let wt = tmp.path().join("wt");
        std::fs::create_dir_all(&wt).unwrap();
        let s = Store::update(&file, |s| {
            s.link("db", &wt);
            s.link("old", &tmp.path().join("gone"));
            s.set_prefs(&wt, |p| {
                p.auto_start = true;
                p.scope = Scope::Group;
            });
        });
        assert_eq!(Store::load(&file), s);
        assert!(Store::load(&file).prefs(&wt).auto_start);
        assert_eq!(Store::load(&file).prefs(&wt).scope, Scope::Group);
        let s = Store::update(&file, |s| {
            s.record(&Snapshot::default(), &Owners::default(), &[], 0)
        });
        assert_eq!(s.manual.len(), 1, "the link of a removed worktree goes");
        let s = Store::update(&file, |s| s.unlink("db"));
        assert!(s.manual.is_empty());
        assert!(s.unlinked("db"));
        let s = Store::update(&file, |s| s.link("db", &wt));
        assert!(!s.unlinked("db"));
        assert_eq!(s.manual("db"), Some(wt.as_path()));
    }

    #[test]
    fn broken_file_is_empty() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("containers.json");
        std::fs::write(&file, "{not json").unwrap();
        assert_eq!(Store::load(&file), Store::default());
    }
}
