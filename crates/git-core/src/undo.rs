//! Undo / redo for git actions (checkout, commit, branch and tag changes,
//! reset, stash save/drop/pop, completed merges and rebases).
//!
//! Before an action the app calls [`Journal::begin`], which snapshots HEAD,
//! every ref under `refs/heads`, `refs/tags`, `refs/remotes` and the stash
//! stack; after it, [`Pending::finish`] snapshots again and records the pair.
//! Undo restores the "before" snapshot, redo the "after" one, touching only
//! what the action changed and refusing if any of it has moved since (so an
//! agent's work in another worktree or terminal is never clobbered).
//!
//! The journal lives at `<common dir>/fuji/journal-<worktree id>.json` and
//! keeps the last [`MAX_ENTRIES`] actions.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};
use crate::repo::Repo;

/// How many actions the journal remembers.
pub const MAX_ENTRIES: usize = 100;

/// Where HEAD points.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum HeadState {
    /// Attached to a branch (full ref name); the branch may be unborn.
    Branch(String),
    /// Detached at a commit.
    Detached(String),
}

/// One stash entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StashEntry {
    /// Stash commit id.
    pub oid: String,
    /// Reflog message (`On main: wip`).
    pub message: String,
}

/// The ref state of a worktree at one moment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RefSnapshot {
    /// HEAD of this worktree.
    pub head: HeadState,
    /// Full ref name -> object id for `refs/heads`, `refs/tags`,
    /// `refs/remotes` (symbolic refs excluded).
    pub refs: BTreeMap<String, String>,
    /// Stash stack, bottom (oldest) to top (`stash@{0}`).
    pub stash: Vec<StashEntry>,
    /// Tree of the index; `None` when it has conflicts.
    #[serde(default)]
    pub index_tree: Option<String>,
    /// Tree of the tracked files in the worktree; `None` if unknown (unborn).
    /// Together with `index_tree` it decides how a branch move treats the
    /// worktree: kept as is (commit, mixed reset) or updated (hard reset,
    /// merge, rebase).
    #[serde(default)]
    pub worktree_tree: Option<String>,
    /// Hash of `git status`; tells whether an action changed the worktree.
    #[serde(default)]
    pub status_hash: u64,
}

impl RefSnapshot {
    /// Reads the current state of `repo`.
    pub fn capture(repo: &Repo) -> Result<Self> {
        Ok(Self {
            head: read_head(repo)?,
            refs: read_refs(repo)?,
            stash: read_stash(repo)?,
            index_tree: index_tree(repo),
            worktree_tree: worktree_tree(repo),
            status_hash: status_hash(repo)?,
        })
    }

    /// True if HEAD, refs and stash are the same (index/status ignored).
    pub fn same_refs(&self, other: &RefSnapshot) -> bool {
        self.head == other.head && self.refs == other.refs && self.stash == other.stash
    }
}

/// One recorded action.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JournalEntry {
    /// What the user did, for "Undo <label>".
    pub label: String,
    /// Unix seconds when recorded.
    pub time: u64,
    pub before: RefSnapshot,
    pub after: RefSnapshot,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct JournalFile {
    version: u32,
    entries: Vec<JournalEntry>,
    /// `entries[..cursor]` can be undone, `entries[cursor..]` redone.
    cursor: usize,
}

/// The undo/redo history of one worktree.
#[derive(Debug, Clone)]
pub struct Journal {
    path: PathBuf,
    file: JournalFile,
}

/// An action in progress; call [`Pending::finish`] once it completed.
#[derive(Debug, Clone)]
pub struct Pending {
    journal_path: PathBuf,
    label: String,
    before: RefSnapshot,
}

fn journal_path(repo: &Repo) -> PathBuf {
    let id = if repo.is_linked_worktree() {
        repo.git_dir
            .file_name()
            .map(|n| format!("wt-{}", n.to_string_lossy()))
            .unwrap_or_else(|| "wt".into())
    } else {
        "main".into()
    };
    repo.common_dir
        .join("fuji")
        .join(format!("journal-{id}.json"))
}

fn load(path: &Path) -> JournalFile {
    // A missing or unreadable journal just means no history.
    let Ok(bytes) = std::fs::read(path) else {
        return JournalFile::default();
    };
    let mut f: JournalFile = serde_json::from_slice(&bytes).unwrap_or_default();
    f.cursor = f.cursor.min(f.entries.len());
    f
}

fn save(path: &Path, file: &JournalFile) -> Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let data =
        serde_json::to_vec_pretty(file).map_err(|e| Error::Other(format!("journal: {e}")))?;
    let tmp = path.with_extension(format!("json.tmp{}", std::process::id()));
    std::fs::write(&tmp, data)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

impl Journal {
    /// Opens (or starts) the journal of this worktree.
    pub fn open(repo: &Repo) -> Result<Self> {
        let path = journal_path(repo);
        let file = load(&path);
        Ok(Self { path, file })
    }

    /// Where the journal is stored.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Re-reads the journal from disk (after a [`Pending::finish`]).
    pub fn reload(&mut self) {
        self.file = load(&self.path);
    }

    /// All recorded actions, oldest first.
    pub fn entries(&self) -> &[JournalEntry] {
        &self.file.entries
    }

    /// Snapshots the repo before an action called `label`.
    pub fn begin(&self, repo: &Repo, label: &str) -> Result<Pending> {
        Ok(Pending {
            journal_path: self.path.clone(),
            label: label.to_string(),
            before: RefSnapshot::capture(repo)?,
        })
    }

    /// Whether there is an action to undo.
    pub fn can_undo(&self) -> bool {
        self.file.cursor > 0
    }

    /// Whether there is an undone action to redo.
    pub fn can_redo(&self) -> bool {
        self.file.cursor < self.file.entries.len()
    }

    /// Label of the action [`Journal::undo`] would revert.
    pub fn undo_label(&self) -> Option<&str> {
        self.file
            .cursor
            .checked_sub(1)
            .map(|i| self.file.entries[i].label.as_str())
    }

    /// Label of the action [`Journal::redo`] would re-apply.
    pub fn redo_label(&self) -> Option<&str> {
        self.file
            .entries
            .get(self.file.cursor)
            .map(|e| e.label.as_str())
    }

    /// Reverts the latest action; returns its label.
    pub fn undo(&mut self, repo: &Repo) -> Result<String> {
        self.reload();
        let Some(i) = self.file.cursor.checked_sub(1) else {
            return Err(Error::Other("nothing to undo".into()));
        };
        let entry = self.file.entries[i].clone();
        restore(
            repo,
            &entry.after,
            &entry.before,
            &format!("undo {}", entry.label),
        )?;
        self.file.cursor = i;
        save(&self.path, &self.file)?;
        Ok(entry.label)
    }

    /// Re-applies the latest undone action; returns its label.
    pub fn redo(&mut self, repo: &Repo) -> Result<String> {
        self.reload();
        let i = self.file.cursor;
        let Some(entry) = self.file.entries.get(i).cloned() else {
            return Err(Error::Other("nothing to redo".into()));
        };
        restore(
            repo,
            &entry.before,
            &entry.after,
            &format!("redo {}", entry.label),
        )?;
        self.file.cursor = i + 1;
        save(&self.path, &self.file)?;
        Ok(entry.label)
    }
}

impl Pending {
    /// Label given to [`Journal::begin`].
    pub fn label(&self) -> &str {
        &self.label
    }

    /// Snapshots again and records the action. Returns `false` (nothing
    /// recorded) when no ref, HEAD or stash changed, or when the action left
    /// a merge/rebase/cherry-pick in progress. Discards any redo history.
    pub fn finish(self, repo: &Repo) -> Result<bool> {
        if operation_in_progress(repo).is_some() {
            return Ok(false);
        }
        let after = RefSnapshot::capture(repo)?;
        if after.same_refs(&self.before) {
            return Ok(false);
        }
        let mut file = load(&self.journal_path);
        file.entries.truncate(file.cursor);
        file.entries.push(JournalEntry {
            label: self.label,
            time: now(),
            before: self.before,
            after,
        });
        if file.entries.len() > MAX_ENTRIES {
            let extra = file.entries.len() - MAX_ENTRIES;
            file.entries.drain(..extra);
        }
        file.cursor = file.entries.len();
        file.version = 1;
        save(&self.journal_path, &file)?;
        Ok(true)
    }
}

// ---------------------------------------------------------------- reading

fn read_head(repo: &Repo) -> Result<HeadState> {
    let out = repo
        .read()
        .args(["symbolic-ref", "--quiet", "HEAD"])
        .output()?;
    if out.success() {
        return Ok(HeadState::Branch(out.stdout_str().trim().to_string()));
    }
    let out = repo
        .read()
        .args(["rev-parse", "--verify", "--quiet", "HEAD"])
        .output()?;
    if out.success() {
        return Ok(HeadState::Detached(out.stdout_str().trim().to_string()));
    }
    Err(Error::Other("cannot read HEAD".into()))
}

fn read_refs(repo: &Repo) -> Result<BTreeMap<String, String>> {
    let out = repo
        .read()
        .args([
            "for-each-ref",
            "--format=%(objectname)%00%(refname)%00%(symref)",
            "refs/heads",
            "refs/tags",
            "refs/remotes",
        ])
        .run()?;
    let mut refs = BTreeMap::new();
    for line in out.lines() {
        let mut f = line.split('\0');
        let (Some(oid), Some(name), symref) = (f.next(), f.next(), f.next()) else {
            return Err(Error::Parse(format!("for-each-ref: {line:?}")));
        };
        if symref.is_some_and(|s| !s.is_empty()) {
            continue;
        }
        refs.insert(name.to_string(), oid.to_string());
    }
    Ok(refs)
}

fn read_stash(repo: &Repo) -> Result<Vec<StashEntry>> {
    let out = repo
        .read()
        .args(["stash", "list", "--format=%H%x00%gs"])
        .run()?;
    let mut list: Vec<StashEntry> = out
        .lines()
        .filter(|l| !l.is_empty())
        .map(|l| {
            let (oid, msg) = l.split_once('\0').unwrap_or((l, ""));
            StashEntry {
                oid: oid.to_string(),
                message: msg.to_string(),
            }
        })
        .collect();
    list.reverse();
    Ok(list)
}

fn index_tree(repo: &Repo) -> Option<String> {
    let out = repo.read().arg("write-tree").output().ok()?;
    out.success().then(|| out.stdout_str().trim().to_string())
}

fn status_hash(repo: &Repo) -> Result<u64> {
    let out = repo
        .read()
        .args(["status", "--porcelain=v2", "-z", "--untracked-files=normal"])
        .run_bytes()?;
    // FNV-1a: stable across builds, unlike std's hasher.
    let mut h: u64 = 0xcbf29ce484222325;
    for b in out {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    Ok(h)
}

fn tree_of(repo: &Repo, rev: &str) -> Option<String> {
    let out = repo
        .read()
        .args(["rev-parse", "--verify", "--quiet"])
        .arg(format!("{rev}^{{tree}}"))
        .output()
        .ok()?;
    out.success().then(|| out.stdout_str().trim().to_string())
}

/// Tree of the tracked files as they are in the worktree.
fn worktree_tree(repo: &Repo) -> Option<String> {
    let out = repo.read().args(["stash", "create"]).output().ok()?;
    if !out.success() {
        return None;
    }
    let oid = out.stdout_str().trim().to_string();
    if oid.is_empty() {
        tree_of(repo, "HEAD")
    } else {
        tree_of(repo, &oid)
    }
}

fn operation_in_progress(repo: &Repo) -> Option<&'static str> {
    [
        ("MERGE_HEAD", "a merge"),
        ("rebase-merge", "a rebase"),
        ("rebase-apply", "a rebase"),
        ("CHERRY_PICK_HEAD", "a cherry-pick"),
        ("REVERT_HEAD", "a revert"),
    ]
    .into_iter()
    .find(|(f, _)| repo.git_dir.join(f).exists())
    .map(|(_, what)| what)
}

/// Branches (full ref names) checked out in worktrees other than `repo`.
fn branches_elsewhere(repo: &Repo) -> Result<BTreeSet<String>> {
    let here = repo
        .workdir
        .canonicalize()
        .unwrap_or_else(|_| repo.workdir.clone());
    let mut set = BTreeSet::new();
    for wt in crate::worktree::list_worktrees_quick(&repo.workdir)? {
        let p = wt.path.canonicalize().unwrap_or_else(|_| wt.path.clone());
        if p != here
            && let Some(b) = wt.branch
        {
            set.insert(format!("refs/heads/{b}"));
        }
    }
    Ok(set)
}

fn short_branch(full: &str) -> &str {
    full.strip_prefix("refs/heads/").unwrap_or(full)
}

// ---------------------------------------------------------------- restoring

#[derive(Debug, Clone)]
struct RefChange {
    name: String,
    old: Option<String>,
    new: Option<String>,
}

fn update_refs(repo: &Repo, changes: &[&RefChange], msg: &str) -> Result<()> {
    if changes.is_empty() {
        return Ok(());
    }
    let mut script = String::new();
    for c in changes {
        match (&c.old, &c.new) {
            (None, Some(new)) => script.push_str(&format!("create {} {}\n", c.name, new)),
            (Some(old), Some(new)) => {
                script.push_str(&format!("update {} {} {}\n", c.name, new, old))
            }
            (Some(old), None) => script.push_str(&format!("delete {} {}\n", c.name, old)),
            (None, None) => {}
        }
    }
    repo.git()
        .args(["update-ref", "-m", msg, "--stdin"])
        .stdin(script)
        .run()?;
    Ok(())
}

fn inverse(c: &RefChange) -> RefChange {
    RefChange {
        name: c.name.clone(),
        old: c.new.clone(),
        new: c.old.clone(),
    }
}

/// What to do with the stash stack.
enum StashPlan {
    None,
    /// Pop the top entry back into the worktree (undo of a stash save).
    Pop,
    /// Put the entry back and clean the worktree (undo of a stash pop).
    Restash(StashEntry),
    /// Drop `drop` entries from the top, then store `store` bottom->top.
    Rebuild {
        drop: usize,
        store: Vec<StashEntry>,
    },
}

fn plan_stash(
    repo: &Repo,
    current: &[StashEntry],
    target: &[StashEntry],
    worktree_changed: bool,
) -> Result<StashPlan> {
    if current == target {
        return Ok(StashPlan::None);
    }
    let p = current
        .iter()
        .zip(target)
        .take_while(|(a, b)| a == b)
        .count();
    let drop = current.len() - p;
    let store: Vec<StashEntry> = target[p..].to_vec();
    if worktree_changed && drop == 1 && store.is_empty() {
        return Ok(StashPlan::Pop);
    }
    if worktree_changed && drop == 0 && store.len() == 1 {
        let e = store[0].clone();
        check_restash(repo, &e)?;
        return Ok(StashPlan::Restash(e));
    }
    Ok(StashPlan::Rebuild { drop, store })
}

/// Re-stashing resets the worktree, so it is only allowed when everything
/// that would be discarded is saved in the stash entry itself.
fn check_restash(repo: &Repo, e: &StashEntry) -> Result<()> {
    let has_untracked = repo
        .read()
        .args(["rev-parse", "--verify", "--quiet"])
        .arg(format!("{}^3", e.oid))
        .output()?
        .success();
    if has_untracked {
        return Err(Error::Other(
            "cannot put the stash back automatically: it contains untracked files; stash your changes manually".into(),
        ));
    }
    let wt = worktree_tree(repo);
    let stash_tree = tree_of(repo, &e.oid);
    if wt.is_none() || wt != stash_tree {
        return Err(Error::Other(
            "cannot put the stash back: the working tree has changed since it was applied".into(),
        ));
    }
    let idx = index_tree(repo);
    let ok = idx.is_some()
        && (idx == tree_of(repo, &format!("{}^2", e.oid))
            || idx == tree_of(repo, "HEAD")
            || idx == wt);
    if !ok {
        return Err(Error::Other(
            "cannot put the stash back: the index has changes that are not in the stash".into(),
        ));
    }
    Ok(())
}

fn apply_stash(repo: &Repo, plan: StashPlan) -> Result<()> {
    match plan {
        StashPlan::None => {}
        StashPlan::Pop => {
            repo.git()
                .args(["stash", "pop", "--index", "--quiet", "stash@{0}"])
                .run()?;
        }
        StashPlan::Restash(e) => {
            repo.git()
                .args(["stash", "store", "-m", &e.message, &e.oid])
                .run()?;
            repo.git()
                .args(["reset", "--hard", "--quiet", "HEAD"])
                .run()?;
        }
        StashPlan::Rebuild { drop, store } => {
            for _ in 0..drop {
                repo.git()
                    .args(["stash", "drop", "--quiet", "stash@{0}"])
                    .run()?;
            }
            for e in store {
                repo.git()
                    .args(["stash", "store", "-m", &e.message, &e.oid])
                    .run()?;
            }
        }
    }
    Ok(())
}

/// Moves the HEAD of this worktree from commit `cur` to `target`.
///
/// If the action did not change the worktree (commit, `commit -a`, amend,
/// soft/mixed reset), the worktree is left alone (`reset --soft`) and the
/// index is put back to its recorded tree, but only when everything staged
/// now is also in the current commit or the worktree. Otherwise (hard reset,
/// merge, rebase) files are updated with `reset --keep`, which refuses to
/// overwrite local changes.
fn move_head(
    repo: &Repo,
    cur: &str,
    target: &str,
    from: &RefSnapshot,
    to: &RefSnapshot,
    live: &RefSnapshot,
) -> Result<()> {
    let worktree_untouched = to.worktree_tree.is_some() && to.worktree_tree == from.worktree_tree;
    if worktree_untouched {
        let restore_index = match (&to.index_tree, &live.index_tree) {
            (Some(want), Some(have)) if want != have => {
                let saved = Some(have.clone());
                let exists = repo
                    .read()
                    .args(["cat-file", "-e"])
                    .arg(format!("{want}^{{tree}}"))
                    .output()?
                    .success();
                exists && (saved == tree_of(repo, cur) || saved == worktree_tree(repo))
            }
            _ => false,
        };
        repo.git()
            .args(["reset", "--soft", "--quiet", target])
            .run()?;
        if restore_index {
            let want = to.index_tree.as_deref().unwrap_or_default();
            repo.git().args(["read-tree", want]).run()?;
            // Re-stat files so unchanged ones don't show as modified.
            let _ = repo
                .git()
                .args(["update-index", "-q", "--refresh"])
                .output();
        }
        return Ok(());
    }
    let keep = repo
        .git()
        .args(["reset", "--keep", "--quiet", target])
        .output()?;
    if keep.success() {
        return Ok(());
    }
    Err(Error::Other(format!(
        "cannot move HEAD: local changes would be overwritten; commit or stash them first ({})",
        keep.stderr.trim()
    )))
}

/// Brings the repo from state `from` (what the action left) to `to`.
fn restore(repo: &Repo, from: &RefSnapshot, to: &RefSnapshot, msg: &str) -> Result<()> {
    if let Some(what) = operation_in_progress(repo) {
        return Err(Error::Other(format!("cannot {msg}: {what} is in progress")));
    }
    let live = RefSnapshot::capture(repo)?;

    // 1. Everything the action touched must still be as it left it.
    let names: BTreeSet<&String> = from.refs.keys().chain(to.refs.keys()).collect();
    let changes: Vec<RefChange> = names
        .into_iter()
        .filter(|n| from.refs.get(*n) != to.refs.get(*n))
        .map(|n| RefChange {
            name: n.clone(),
            old: from.refs.get(n).cloned(),
            new: to.refs.get(n).cloned(),
        })
        .collect();
    for c in &changes {
        if live.refs.get(&c.name) != c.old.as_ref() {
            return Err(Error::Other(format!(
                "cannot {msg}: {} has moved since (changed by another tool or agent)",
                c.name
            )));
        }
    }
    if from.head != to.head && live.head != from.head {
        return Err(Error::Other(format!("cannot {msg}: HEAD has moved since")));
    }
    if from.stash != to.stash && live.stash != from.stash {
        return Err(Error::Other(format!(
            "cannot {msg}: the stash list has changed since"
        )));
    }
    let elsewhere = branches_elsewhere(repo)?;
    let live_branch = match &live.head {
        HeadState::Branch(b) => Some(b.clone()),
        HeadState::Detached(_) => None,
    };
    for c in &changes {
        if elsewhere.contains(&c.name) {
            return Err(Error::Other(format!(
                "cannot {msg}: {} is checked out in another worktree",
                short_branch(&c.name)
            )));
        }
    }
    if let HeadState::Branch(b) = &to.head
        && from.head != to.head
        && elsewhere.contains(b)
    {
        return Err(Error::Other(format!(
            "cannot {msg}: {} is checked out in another worktree",
            short_branch(b)
        )));
    }
    let worktree_changed = from.status_hash != to.status_hash;
    let stash_plan = plan_stash(
        repo,
        &live.stash,
        &to.stash,
        worktree_changed && from.stash != to.stash,
    )?;

    // 2. Refs and HEAD.
    if from.head == to.head
        || matches!(
            (&from.head, &to.head),
            (HeadState::Detached(_), HeadState::Detached(_))
        )
    {
        // HEAD stays attached the same way; its commit may move.
        let mut head_move: Option<(String, String)> = None;
        if let (HeadState::Detached(c), HeadState::Detached(t)) = (&from.head, &to.head)
            && c != t
        {
            head_move = Some((c.clone(), t.clone()));
        }
        let mut batch: Vec<&RefChange> = Vec::new();
        for c in &changes {
            let checked_out_here = live_branch.as_deref() == Some(c.name.as_str());
            match (&c.old, &c.new) {
                (Some(old), Some(new)) if checked_out_here => {
                    head_move = Some((old.clone(), new.clone()))
                }
                _ => batch.push(c),
            }
        }
        if let Some((cur, target)) = &head_move {
            move_head(repo, cur, target, from, to, &live)?;
        }
        update_refs(repo, &batch, &format!("fuji: {msg}"))?;
    } else {
        // HEAD switches branch / attachment: create refs, switch, then
        // update or delete the branch we left.
        let left = match &from.head {
            HeadState::Branch(b) => Some(b.as_str()),
            HeadState::Detached(_) => None,
        };
        let (later, first): (Vec<&RefChange>, Vec<&RefChange>) = changes
            .iter()
            .partition(|c| Some(c.name.as_str()) == left || c.new.is_none());
        update_refs(repo, &first, &format!("fuji: {msg}"))?;
        let switched = match &to.head {
            HeadState::Branch(b) if to.refs.contains_key(b) => repo
                .git()
                .args(["switch", "--quiet", "--no-guess", short_branch(b)])
                .output()?,
            HeadState::Branch(b) => repo.git().args(["symbolic-ref", "HEAD", b]).output()?,
            HeadState::Detached(oid) => repo
                .git()
                .args(["switch", "--quiet", "--detach", oid])
                .output()?,
        };
        if !switched.success() {
            let undo_first: Vec<RefChange> = first.iter().map(|c| inverse(c)).collect();
            let _ = update_refs(
                repo,
                &undo_first.iter().collect::<Vec<_>>(),
                "fuji: rollback",
            );
            return Err(Error::Other(format!(
                "cannot {msg}: could not switch HEAD; commit or stash your changes first ({})",
                switched.stderr.trim()
            )));
        }
        update_refs(repo, &later, &format!("fuji: {msg}"))?;
    }

    // 3. Stash.
    apply_stash(repo, stash_plan)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TestRepo;

    fn rev(t: &TestRepo, r: &str) -> String {
        t.git(&["rev-parse", r]).trim().to_string()
    }

    fn record(t: &TestRepo, j: &mut Journal, label: &str, f: impl FnOnce(&TestRepo)) -> bool {
        let p = j.begin(&t.repo, label).unwrap();
        f(t);
        let r = p.finish(&t.repo).unwrap();
        j.reload();
        r
    }

    fn staged(t: &TestRepo) -> String {
        t.git(&["diff", "--cached", "--name-only"])
    }

    #[test]
    fn commit_undo_redo_keeps_changes_staged() {
        let t = TestRepo::new();
        let c1 = t.commit("one", &[("a.txt", "1\n")]);
        t.write("a.txt", "2\n");
        t.write("b c.txt", "new\n");
        t.git(&["add", "-A"]);
        let mut j = Journal::open(&t.repo).unwrap();
        assert!(!j.can_undo());
        assert!(record(&t, &mut j, "Commit \"two\"", |t| {
            t.git(&["commit", "-qm", "two"]);
        }));
        let c2 = rev(&t, "HEAD");
        assert_eq!(j.undo_label(), Some("Commit \"two\""));

        assert_eq!(j.undo(&t.repo).unwrap(), "Commit \"two\"");
        assert_eq!(rev(&t, "HEAD"), c1);
        assert_eq!(staged(&t), "a.txt\nb c.txt\n", "changes stay in the index");
        assert_eq!(t.read("a.txt"), "2\n");
        assert!(j.can_redo() && !j.can_undo());
        assert_eq!(j.redo_label(), Some("Commit \"two\""));

        // A fresh Journal sees the persisted state.
        let mut j2 = Journal::open(&t.repo).unwrap();
        assert_eq!(j2.redo(&t.repo).unwrap(), "Commit \"two\"");
        assert_eq!(rev(&t, "HEAD"), c2);
        assert_eq!(staged(&t), "");
        assert!(j2.path().starts_with(&t.repo.common_dir));
    }

    #[test]
    fn commit_all_undo_restores_unstaged_changes() {
        let t = TestRepo::new();
        let c1 = t.commit("one", &[("a.txt", "1\n"), ("b.txt", "b\n")]);
        t.write("a.txt", "2\n");
        t.write("b.txt", "B\n");
        t.git(&["add", "b.txt"]);
        let mut j = Journal::open(&t.repo).unwrap();
        record(&t, &mut j, "Commit all", |t| {
            t.git(&["commit", "-qam", "two"]);
        });
        j.undo(&t.repo).unwrap();
        assert_eq!(rev(&t, "HEAD"), c1);
        assert_eq!(staged(&t), "b.txt\n", "index as it was before");
        assert_eq!(t.git(&["diff", "--name-only"]), "a.txt\n");
        assert_eq!(t.read("a.txt"), "2\n");
    }

    #[test]
    fn amend_undo_restores_original_commit() {
        let t = TestRepo::new();
        t.commit("one", &[("a.txt", "1")]);
        let c2 = t.commit("two", &[("a.txt", "2")]);
        t.write("a.txt", "2 fixed");
        t.git(&["add", "-A"]);
        let mut j = Journal::open(&t.repo).unwrap();
        record(&t, &mut j, "Amend", |t| {
            t.git(&["commit", "-q", "--amend", "-m", "two (amended)"]);
        });
        j.undo(&t.repo).unwrap();
        assert_eq!(rev(&t, "HEAD"), c2);
        assert_eq!(staged(&t), "a.txt\n");
        assert_eq!(t.read("a.txt"), "2 fixed");
    }

    #[test]
    fn first_commit_can_be_undone() {
        let t = TestRepo::new();
        let mut j = Journal::open(&t.repo).unwrap();
        record(&t, &mut j, "Commit", |t| {
            t.commit("root", &[("a.txt", "1")]);
        });
        j.undo(&t.repo).unwrap();
        assert!(t.repo.rev_parse("HEAD").unwrap().is_none(), "unborn again");
        assert_eq!(staged(&t), "a.txt\n");
        j.redo(&t.repo).unwrap();
        assert_eq!(t.git(&["log", "--format=%s"]).trim(), "root");
    }

    #[test]
    fn noop_action_is_not_recorded_and_new_action_clears_redo() {
        let t = TestRepo::new();
        t.commit("one", &[]);
        let mut j = Journal::open(&t.repo).unwrap();
        assert!(!record(&t, &mut j, "Nothing", |_| {}));
        assert!(j.entries().is_empty());
        record(&t, &mut j, "Branch a", |t| {
            t.git(&["branch", "a"]);
        });
        record(&t, &mut j, "Branch b", |t| {
            t.git(&["branch", "b"]);
        });
        j.undo(&t.repo).unwrap();
        assert!(j.can_redo());
        record(&t, &mut j, "Branch c", |t| {
            t.git(&["branch", "c"]);
        });
        assert!(!j.can_redo());
        let labels: Vec<_> = j.entries().iter().map(|e| e.label.as_str()).collect();
        assert_eq!(labels, vec!["Branch a", "Branch c"]);
    }

    #[test]
    fn journal_keeps_last_100() {
        let t = TestRepo::new();
        t.commit("one", &[]);
        let mut j = Journal::open(&t.repo).unwrap();
        for i in 0..(MAX_ENTRIES + 3) {
            record(&t, &mut j, &format!("tag {i}"), |t| {
                t.git(&["tag", &format!("t{i}")]);
            });
        }
        assert_eq!(j.entries().len(), MAX_ENTRIES);
        assert_eq!(j.entries()[0].label, "tag 3");
        assert_eq!(j.undo_label(), Some("tag 102"));
    }

    #[test]
    fn branch_delete_and_rename_undo() {
        let t = TestRepo::new();
        t.commit("one", &[]);
        t.git(&["branch", "feature"]);
        let c = t.commit("two", &[("x", "1")]);
        t.git(&["branch", "-f", "feature", &c]);
        let mut j = Journal::open(&t.repo).unwrap();
        record(&t, &mut j, "Delete feature", |t| {
            t.git(&["branch", "-D", "feature"]);
        });
        assert!(t.repo.rev_parse("refs/heads/feature").unwrap().is_none());
        j.undo(&t.repo).unwrap();
        assert_eq!(rev(&t, "refs/heads/feature"), c);
        j.redo(&t.repo).unwrap();
        assert!(t.repo.rev_parse("refs/heads/feature").unwrap().is_none());

        // Renaming the checked-out branch changes HEAD too.
        record(&t, &mut j, "Rename main", |t| {
            t.git(&["branch", "-m", "main", "trunk"]);
        });
        assert_eq!(t.git(&["symbolic-ref", "HEAD"]).trim(), "refs/heads/trunk");
        j.undo(&t.repo).unwrap();
        assert_eq!(t.git(&["symbolic-ref", "HEAD"]).trim(), "refs/heads/main");
        assert!(t.repo.rev_parse("refs/heads/trunk").unwrap().is_none());
        assert_eq!(rev(&t, "main"), c);
    }

    #[test]
    fn tag_create_delete_undo() {
        let t = TestRepo::new();
        t.commit("one", &[]);
        let mut j = Journal::open(&t.repo).unwrap();
        record(&t, &mut j, "Tag v1", |t| {
            t.git(&["tag", "-a", "v1", "-m", "release"]);
        });
        let tag_obj = rev(&t, "refs/tags/v1");
        j.undo(&t.repo).unwrap();
        assert!(t.git(&["tag"]).is_empty());
        j.redo(&t.repo).unwrap();
        assert_eq!(
            rev(&t, "refs/tags/v1"),
            tag_obj,
            "annotated tag object restored"
        );
        record(&t, &mut j, "Delete v1", |t| {
            t.git(&["tag", "-d", "v1"]);
        });
        j.undo(&t.repo).unwrap();
        assert_eq!(rev(&t, "refs/tags/v1"), tag_obj);
    }

    #[test]
    fn reset_hard_undo_restores_files() {
        let t = TestRepo::new();
        t.commit("one", &[("a.txt", "1")]);
        let c2 = t.commit("two", &[("a.txt", "2"), ("new.txt", "n")]);
        let mut j = Journal::open(&t.repo).unwrap();
        record(&t, &mut j, "Reset", |t| {
            t.git(&["reset", "--hard", "-q", "HEAD~1"]);
        });
        assert!(!t.path().join("new.txt").exists());
        j.undo(&t.repo).unwrap();
        assert_eq!(rev(&t, "HEAD"), c2);
        assert_eq!(t.read("a.txt"), "2");
        assert_eq!(t.read("new.txt"), "n");
        assert_eq!(t.git(&["status", "--porcelain"]), "");
        j.redo(&t.repo).unwrap();
        assert_eq!(t.read("a.txt"), "1");
        assert_eq!(t.git(&["status", "--porcelain"]), "");
    }

    #[test]
    fn reset_mixed_undo() {
        let t = TestRepo::new();
        t.commit("one", &[("a.txt", "1")]);
        let c2 = t.commit("two", &[("a.txt", "2")]);
        let mut j = Journal::open(&t.repo).unwrap();
        record(&t, &mut j, "Reset mixed", |t| {
            t.git(&["reset", "-q", "HEAD~1"]);
        });
        j.undo(&t.repo).unwrap();
        assert_eq!(rev(&t, "HEAD"), c2);
        assert_eq!(t.git(&["status", "--porcelain"]), "");
    }

    #[test]
    fn checkout_undo_redo() {
        let t = TestRepo::new();
        t.commit("one", &[("a.txt", "1")]);
        t.git(&["branch", "feature"]);
        t.git(&["switch", "-q", "feature"]);
        let f = t.commit("feat", &[("a.txt", "feature")]);
        t.git(&["switch", "-q", "main"]);
        let mut j = Journal::open(&t.repo).unwrap();
        record(&t, &mut j, "Checkout feature", |t| {
            t.git(&["switch", "-q", "feature"]);
        });
        j.undo(&t.repo).unwrap();
        assert_eq!(t.git(&["symbolic-ref", "--short", "HEAD"]).trim(), "main");
        assert_eq!(t.read("a.txt"), "1");
        j.redo(&t.repo).unwrap();
        assert_eq!(
            t.git(&["symbolic-ref", "--short", "HEAD"]).trim(),
            "feature"
        );
        assert_eq!(t.read("a.txt"), "feature");

        // Detach, undo.
        record(&t, &mut j, "Detach", |t| {
            t.git(&["switch", "-q", "--detach", "main"]);
        });
        j.undo(&t.repo).unwrap();
        assert_eq!(
            t.git(&["symbolic-ref", "--short", "HEAD"]).trim(),
            "feature"
        );
        assert_eq!(rev(&t, "HEAD"), f);

        // checkout -b: undo deletes the new branch and goes back.
        record(&t, &mut j, "New branch", |t| {
            t.git(&["switch", "-q", "-c", "topic"]);
        });
        j.undo(&t.repo).unwrap();
        assert_eq!(
            t.git(&["symbolic-ref", "--short", "HEAD"]).trim(),
            "feature"
        );
        assert!(t.repo.rev_parse("refs/heads/topic").unwrap().is_none());
    }

    #[test]
    fn checkout_undo_refuses_to_lose_changes() {
        let t = TestRepo::new();
        t.commit("one", &[("a.txt", "1")]);
        t.git(&["branch", "feature"]);
        t.git(&["switch", "-q", "feature"]);
        t.commit("feat", &[("a.txt", "feature")]);
        let mut j = Journal::open(&t.repo).unwrap();
        record(&t, &mut j, "Checkout main", |t| {
            t.git(&["switch", "-q", "main"]);
        });
        t.write("a.txt", "precious edit");
        let e = j.undo(&t.repo).unwrap_err();
        assert!(e.to_string().contains("commit or stash"), "{e}");
        assert_eq!(t.read("a.txt"), "precious edit");
        assert_eq!(t.git(&["symbolic-ref", "--short", "HEAD"]).trim(), "main");
        assert!(j.can_undo(), "entry kept for a later retry");
    }

    #[test]
    fn detached_commit_undo() {
        let t = TestRepo::new();
        let c1 = t.commit("one", &[("a.txt", "1")]);
        t.git(&["switch", "-q", "--detach"]);
        t.write("a.txt", "2");
        let mut j = Journal::open(&t.repo).unwrap();
        record(&t, &mut j, "Commit", |t| {
            t.git(&["commit", "-qam", "two"]);
        });
        j.undo(&t.repo).unwrap();
        assert_eq!(rev(&t, "HEAD"), c1);
        assert_eq!(read_head(&t.repo).unwrap(), HeadState::Detached(c1.clone()));
        assert_eq!(t.git(&["diff", "--name-only"]), "a.txt\n");
        assert_eq!(t.read("a.txt"), "2");
        j.redo(&t.repo).unwrap();
        assert_eq!(t.git(&["status", "--porcelain"]), "");
    }

    #[test]
    fn merge_undo() {
        let t = TestRepo::new();
        t.commit("one", &[("a.txt", "1")]);
        t.git(&["switch", "-q", "-c", "side"]);
        t.commit("side", &[("s.txt", "s")]);
        t.git(&["switch", "-q", "main"]);
        let m0 = t.commit("main2", &[("m.txt", "m")]);
        let mut j = Journal::open(&t.repo).unwrap();
        record(&t, &mut j, "Merge side", |t| {
            t.git(&["merge", "-q", "--no-edit", "side"]);
        });
        assert!(t.path().join("s.txt").exists());
        j.undo(&t.repo).unwrap();
        assert_eq!(rev(&t, "HEAD"), m0);
        assert!(!t.path().join("s.txt").exists());
        assert_eq!(t.git(&["status", "--porcelain"]), "");
    }

    #[test]
    fn stash_drop_undo() {
        let t = TestRepo::new();
        t.commit("one", &[("a.txt", "1")]);
        t.write("a.txt", "first");
        t.git(&["stash", "push", "-q", "-m", "first"]);
        t.write("a.txt", "second");
        t.git(&["stash", "push", "-q", "-m", "second"]);
        let before = read_stash(&t.repo).unwrap();
        assert_eq!(before.len(), 2);
        let mut j = Journal::open(&t.repo).unwrap();
        record(&t, &mut j, "Drop stash", |t| {
            t.git(&["stash", "drop", "-q", "stash@{1}"]);
        });
        assert_eq!(read_stash(&t.repo).unwrap().len(), 1);
        j.undo(&t.repo).unwrap();
        assert_eq!(read_stash(&t.repo).unwrap(), before);
        assert_eq!(t.git(&["status", "--porcelain"]), "", "worktree untouched");
        j.redo(&t.repo).unwrap();
        assert_eq!(read_stash(&t.repo).unwrap(), vec![before[1].clone()]);
    }

    #[test]
    fn stash_save_and_pop_undo() {
        let t = TestRepo::new();
        t.commit("one", &[("a.txt", "1"), ("b.txt", "b")]);
        t.write("a.txt", "work in progress");
        t.write("b.txt", "staged");
        t.git(&["add", "b.txt"]);
        let mut j = Journal::open(&t.repo).unwrap();
        record(&t, &mut j, "Stash", |t| {
            t.git(&["stash", "push", "-q", "-m", "wip"]);
        });
        assert_eq!(t.read("a.txt"), "1");
        // Undo of a stash save gives the changes back (index too).
        j.undo(&t.repo).unwrap();
        assert_eq!(t.read("a.txt"), "work in progress");
        assert_eq!(staged(&t), "b.txt\n");
        assert!(read_stash(&t.repo).unwrap().is_empty());
        // Redo stashes them again with the same entry.
        j.redo(&t.repo).unwrap();
        assert_eq!(t.read("a.txt"), "1");
        let stack = read_stash(&t.repo).unwrap();
        assert_eq!(stack.len(), 1);
        assert_eq!(stack[0].message, "On main: wip");

        // Pop, then undo the pop.
        record(&t, &mut j, "Pop", |t| {
            t.git(&["stash", "pop", "-q"]);
        });
        assert_eq!(t.read("a.txt"), "work in progress");
        j.undo(&t.repo).unwrap();
        assert_eq!(read_stash(&t.repo).unwrap(), stack);
        assert_eq!(t.read("a.txt"), "1");
        assert_eq!(t.git(&["status", "--porcelain"]), "");
    }

    #[test]
    fn undo_pop_refuses_after_further_edits() {
        let t = TestRepo::new();
        t.commit("one", &[("a.txt", "1")]);
        t.write("a.txt", "wip");
        t.git(&["stash", "push", "-q"]);
        let mut j = Journal::open(&t.repo).unwrap();
        record(&t, &mut j, "Pop", |t| {
            t.git(&["stash", "pop", "-q"]);
        });
        t.write("a.txt", "wip plus more");
        let e = j.undo(&t.repo).unwrap_err();
        assert!(e.to_string().contains("changed since"), "{e}");
        assert_eq!(t.read("a.txt"), "wip plus more");
        assert!(read_stash(&t.repo).unwrap().is_empty());
    }

    #[test]
    fn refuses_when_ref_moved_externally() {
        let t = TestRepo::new();
        t.commit("one", &[("a.txt", "1")]);
        let mut j = Journal::open(&t.repo).unwrap();
        record(&t, &mut j, "Commit", |t| {
            t.commit("two", &[("a.txt", "2")]);
        });
        // An agent commits on top without going through the journal.
        let agent = t.commit("agent", &[("a.txt", "3")]);
        let e = j.undo(&t.repo).unwrap_err();
        assert!(e.to_string().contains("refs/heads/main has moved"), "{e}");
        assert_eq!(rev(&t, "HEAD"), agent);
        assert_eq!(t.read("a.txt"), "3");
        assert!(j.can_undo());
    }

    #[test]
    fn refuses_to_move_branch_checked_out_elsewhere() {
        let t = TestRepo::new();
        t.commit("one", &[]);
        let mut j = Journal::open(&t.repo).unwrap();
        record(&t, &mut j, "Branch agent", |t| {
            t.git(&["branch", "agent"]);
        });
        let wt = t.dir.path().join("agent-wt");
        t.git(&["worktree", "add", "-q", wt.to_str().unwrap(), "agent"]);
        let e = j.undo(&t.repo).unwrap_err();
        assert!(
            e.to_string().contains("checked out in another worktree"),
            "{e}"
        );
        assert!(t.repo.rev_parse("refs/heads/agent").unwrap().is_some());
    }

    #[test]
    fn linked_worktrees_have_separate_journals() {
        let t = TestRepo::new();
        t.commit("one", &[]);
        let wt = t.dir.path().join("wt");
        t.git(&["worktree", "add", "-q", "-b", "w", wt.to_str().unwrap()]);
        let other = Repo::open(&wt).unwrap();
        let j1 = Journal::open(&t.repo).unwrap();
        let j2 = Journal::open(&other).unwrap();
        assert_ne!(j1.path(), j2.path());
        assert_eq!(j1.path().parent(), j2.path().parent());
    }

    #[test]
    fn rebase_completed_undo() {
        let t = TestRepo::new();
        t.commit("one", &[("a.txt", "1")]);
        t.git(&["switch", "-q", "-c", "topic"]);
        let topic = t.commit("topic", &[("t.txt", "t")]);
        t.git(&["switch", "-q", "main"]);
        t.commit("main2", &[("m.txt", "m")]);
        t.git(&["switch", "-q", "topic"]);
        let mut j = Journal::open(&t.repo).unwrap();
        record(&t, &mut j, "Rebase", |t| {
            t.git(&["rebase", "-q", "main"]);
        });
        assert!(t.path().join("m.txt").exists());
        j.undo(&t.repo).unwrap();
        assert_eq!(rev(&t, "HEAD"), topic);
        assert!(!t.path().join("m.txt").exists());
        assert_eq!(t.git(&["symbolic-ref", "--short", "HEAD"]).trim(), "topic");
    }
}
