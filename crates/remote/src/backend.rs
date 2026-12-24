//! The worktree boards as the phone sees them, read and written with
//! git-core. Everything here is blocking (git processes, file locks); the
//! host runs it off the network threads.
//!
//! Only what the phone may do is here: read, answer an agent, comment,
//! reply, resolve, review and mark read. Landing, removing worktrees and
//! anything else that changes branches stays on the computer.

use std::collections::HashMap;
use std::hash::Hasher;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use git_core::Repo;
use git_core::board::{self, BoardEntry};
use git_core::board_store::{
    self, Actor, BoardData, ItemMeta, LineComment, Reply, ReviewMark, Status,
};
use git_core::board_view;
use git_core::diff::{self, ChangeKind, DiffOptions, LineKind};

use crate::proto::{
    ActivityView, AnswerView, Author, CommentView, CommitView, DiffView, FileView, HunkView,
    ItemDetail, ItemSummary, LineView, Overview, ReplyView, RepoSummary, Report, ReviewView, Side,
    State, Verdict,
};

pub type Result<T> = std::result::Result<T, String>;

/// Diff lines sent in one answer; the rest is left out (ask per file).
const MAX_DIFF_LINES: usize = 20_000;
/// Files larger than this (either side) are sent without hunks.
const MAX_FILE_BYTES: u64 = 1024 * 1024;

/// A repository Fuji shares with the phone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SharedRepo {
    /// Stable id derived from the repository's location (never the path itself).
    pub id: String,
    pub name: String,
    /// The main worktree.
    pub workdir: PathBuf,
    pub common_dir: PathBuf,
}

/// The repositories behind these paths, each once (two tabs of one
/// repository, or a worktree and its main checkout, are one repository).
pub fn resolve(paths: &[PathBuf]) -> Vec<SharedRepo> {
    let mut out: Vec<SharedRepo> = Vec::new();
    for p in paths {
        let Ok(r) = Repo::open(p) else { continue };
        let common = std::fs::canonicalize(&r.common_dir).unwrap_or(r.common_dir.clone());
        if out.iter().any(|s| s.common_dir == common) {
            continue;
        }
        // The main worktree is the common dir's parent for a normal `.git`.
        let workdir = if common.file_name().is_some_and(|n| n == ".git") {
            common
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or(r.workdir.clone())
        } else {
            r.workdir.clone()
        };
        let name = workdir
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "repository".into());
        out.push(SharedRepo {
            id: repo_id(&common),
            name,
            workdir,
            common_dir: common,
        });
    }
    out
}

/// FNV-1a of the canonical common dir: stable across runs, says nothing
/// readable about the path.
pub fn repo_id(common: &Path) -> String {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in common.to_string_lossy().as_bytes() {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x100000001b3);
    }
    format!("{h:016x}")
}

pub fn find<'a>(repos: &'a [SharedRepo], id: &str) -> Result<&'a SharedRepo> {
    repos
        .iter()
        .find(|r| r.id == id)
        .ok_or_else(|| "That repository isn't open in Fuji any more.".to_string())
}

/// The folder of the worktree `key`, for a shell in it.
pub fn worktree_dir(repo: &SharedRepo, key: &str) -> Result<PathBuf> {
    Ok(entry(&load(repo)?, key)?.worktree.path.clone())
}

fn base_for(repo: &SharedRepo, data: &BoardData) -> Result<String> {
    match &data.base {
        Some(b) => Ok(b.clone()),
        None => board::default_base(&repo.workdir).map_err(|e| e.to_string()),
    }
}

struct Loaded {
    data: BoardData,
    base: String,
    entries: Vec<BoardEntry>,
}

fn load(repo: &SharedRepo) -> Result<Loaded> {
    let data = board_store::load(&repo.common_dir).map_err(|e| e.to_string())?;
    let base = base_for(repo, &data)?;
    let entries = board::entries(&repo.workdir, &base).map_err(|e| e.to_string())?;
    Ok(Loaded {
        data,
        base,
        entries,
    })
}

fn entry<'a>(l: &'a Loaded, key: &str) -> Result<&'a BoardEntry> {
    l.entries
        .iter()
        .find(|e| e.name() == key)
        .ok_or_else(|| format!("The worktree {key} is gone (landed or removed)."))
}

pub fn state(s: Status) -> State {
    match s {
        Status::NeedsInput => State::NeedsInput,
        Status::InReview => State::InReview,
        Status::Approved => State::Approved,
        Status::ChangesRequested => State::ChangesRequested,
        Status::InProgress => State::InProgress,
        Status::NoChanges | Status::Todo | Status::Landed => State::NoChanges,
    }
}

fn author(a: Actor) -> Author {
    match a {
        Actor::You => Author::You,
        Actor::Agent => Author::Agent,
    }
}

fn first_lines(s: &str, max: usize) -> String {
    let t = s.trim();
    if t.chars().count() <= max {
        return t.to_string();
    }
    let mut out: String = t.chars().take(max).collect();
    out.push('…');
    out
}

fn summary(row: &board_view::Row, meta: Option<&ItemMeta>) -> ItemSummary {
    let st = state(row.status);
    let e = row.entry.as_ref();
    ItemSummary {
        key: row.key.clone(),
        title: row.title.clone(),
        state: st,
        glyph: st.glyph().into(),
        label: st.label().into(),
        question: meta.and_then(ItemMeta::open_question).map(|r| {
            if r.summary.trim().is_empty() {
                r.title.clone()
            } else {
                r.summary.clone()
            }
        }),
        summary: first_lines(&row.summary, 400),
        agent: row.agent.clone(),
        assignee: row.assignee.clone(),
        priority: format!("{:?}", row.priority).to_ascii_lowercase(),
        labels: row.labels.clone(),
        head: row.head().unwrap_or_default().to_string(),
        ahead: e.map_or(0, BoardEntry::ahead),
        behind: e.map_or(0, BoardEntry::behind),
        files: e.map_or(0, |e| e.stat.files),
        insertions: e.map_or(0, |e| e.stat.insertions),
        deletions: e.map_or(0, |e| e.stat.deletions),
        open_comments: row.open_comments,
        conflicts: e.and_then(|e| e.conflicts.as_ref()).map_or(0, Vec::len),
        dirty: e.map_or(0, BoardEntry::dirty),
        unread: row.unread,
        updated: row.updated,
    }
}

fn repo_summary(repo: &SharedRepo) -> RepoSummary {
    match load(repo) {
        Ok(l) => {
            let rows = board_view::rows(&l.entries, &l.data);
            let mut items: Vec<ItemSummary> = rows
                .iter()
                .filter(|r| r.entry.is_some())
                .map(|r| summary(r, l.data.item(&r.key)))
                .collect();
            // What needs you first, then the newest.
            items.sort_by_key(|i| (!i.state.needs_you(), std::cmp::Reverse(i.updated)));
            RepoSummary {
                id: repo.id.clone(),
                name: repo.name.clone(),
                base: l.base,
                items,
                error: None,
            }
        }
        Err(e) => RepoSummary {
            id: repo.id.clone(),
            name: repo.name.clone(),
            base: String::new(),
            items: Vec::new(),
            error: Some(e),
        },
    }
}

pub fn overview(repos: &[SharedRepo], computer: &str) -> Overview {
    Overview {
        computer: computer.to_string(),
        repos: repos.iter().map(repo_summary).collect(),
        at: board_store::now(),
    }
}

/// Each worktree's state, to notice what started needing the person.
pub fn states(o: &Overview) -> HashMap<(String, String), (State, String)> {
    o.repos
        .iter()
        .flat_map(|r| {
            r.items
                .iter()
                .map(|i| ((r.id.clone(), i.key.clone()), (i.state, i.title.clone())))
        })
        .collect()
}

pub fn item(repo: &SharedRepo, key: &str) -> Result<ItemDetail> {
    let l = load(repo)?;
    let e = entry(&l, key)?;
    let rows = board_view::rows(std::slice::from_ref(e), &l.data);
    let row = rows.first().ok_or("no row")?;
    let meta = l.data.item(key);
    let head = e.worktree.head.clone().unwrap_or_default();
    Ok(ItemDetail {
        repo: repo.id.clone(),
        base: l.base.clone(),
        item: summary(row, meta),
        report: meta.and_then(|m| m.agent.as_ref()).map(|a| Report {
            state: format!("{:?}", a.state)
                .chars()
                .fold(String::new(), |mut s, c| {
                    if c.is_uppercase() && !s.is_empty() {
                        s.push('_');
                    }
                    s.push(c.to_ascii_lowercase());
                    s
                }),
            title: a.title.clone(),
            summary: a.summary.clone(),
            agent: a.agent.clone(),
            at: a.at,
        }),
        answers: meta
            .map(|m| {
                m.current_answers()
                    .into_iter()
                    .map(|a| AnswerView {
                        body: a.body.clone(),
                        at: a.at,
                        via: a.via.clone(),
                    })
                    .collect()
            })
            .unwrap_or_default(),
        review: meta.and_then(|m| m.review.as_ref()).map(|r| ReviewView {
            verdict: match r.verdict {
                board_store::Verdict::Approved => Verdict::Approved,
                board_store::Verdict::ChangesRequested => Verdict::ChangesRequested,
            },
            head: r.head.clone(),
            current: r.head == head,
            at: r.at,
        }),
        comments: meta
            .map(|m| {
                m.comments
                    .iter()
                    .map(|c| CommentView {
                        id: c.id,
                        path: c.path.clone(),
                        side: match c.side {
                            board_store::Side::Old => Side::Old,
                            board_store::Side::New => Side::New,
                        },
                        line: c.line,
                        body: c.body.clone(),
                        code: c.code.clone(),
                        author: author(c.author),
                        at: c.at,
                        resolved: c.resolved,
                        outdated: !c.head.is_empty() && c.head != head,
                        replies: c
                            .replies
                            .iter()
                            .map(|r| ReplyView {
                                author: author(r.author),
                                body: r.body.clone(),
                                at: r.at,
                            })
                            .collect(),
                    })
                    .collect()
            })
            .unwrap_or_default(),
        commits: e
            .commits
            .iter()
            .take(30)
            .map(|c| CommitView {
                oid: c.oid.as_str().to_string(),
                subject: c.subject.clone(),
                author: c.author.clone(),
                time: c.time,
            })
            .collect(),
        activity: meta
            .map(|m| {
                let skip = m.activity.len().saturating_sub(30);
                m.activity
                    .iter()
                    .skip(skip)
                    .map(|a| ActivityView {
                        at: a.at,
                        author: author(a.actor),
                        text: a.text.clone(),
                    })
                    .collect()
            })
            .unwrap_or_default(),
    })
}

fn change_name(c: ChangeKind) -> &'static str {
    match c {
        ChangeKind::Added => "added",
        ChangeKind::Deleted => "deleted",
        ChangeKind::Modified => "modified",
        ChangeKind::Renamed { .. } => "renamed",
        ChangeKind::Copied { .. } => "copied",
        ChangeKind::TypeChanged => "type_changed",
    }
}

fn raw_diff(
    repo: &SharedRepo,
    e: &BoardEntry,
    paths: &[String],
) -> Result<(String, String, Vec<diff::FileDiff>)> {
    let head = e
        .worktree
        .head
        .clone()
        .ok_or("This worktree has no commits yet.")?;
    let mb = e
        .merge_base
        .as_ref()
        .ok_or("This branch shares no history with the base.")?
        .as_str()
        .to_string();
    let r = Repo::open(&repo.workdir).map_err(|e| e.to_string())?;
    let opts = DiffOptions {
        max_bytes: Some(MAX_FILE_BYTES),
        ..DiffOptions::default()
    };
    let files = diff::diff_range(&r, &mb, &head, paths, &opts).map_err(|e| e.to_string())?;
    Ok((mb, head, files))
}

pub fn diff(repo: &SharedRepo, key: &str, path: Option<&str>) -> Result<DiffView> {
    let l = load(repo)?;
    let e = entry(&l, key)?;
    let paths: Vec<String> = path.map(|p| vec![p.to_string()]).unwrap_or_default();
    let (mb, head, files) = raw_diff(repo, e, &paths)?;
    let mut budget = MAX_DIFF_LINES;
    let mut truncated = false;
    let files = files
        .into_iter()
        .map(|f| {
            let (additions, deletions) = f.stats();
            let lines: usize = f.hunks.iter().map(|h| h.lines.len()).sum();
            let omitted = f.too_large || lines > budget;
            if omitted && !f.too_large {
                truncated = true;
            }
            if !omitted {
                budget -= lines;
            }
            FileView {
                path: f.path().to_string(),
                old_path: (f.old_path != f.new_path
                    && !f.old_path.is_empty()
                    && f.change != ChangeKind::Added
                    && f.change != ChangeKind::Deleted)
                    .then(|| f.old_path.clone()),
                change: change_name(f.change).into(),
                binary: f.binary,
                additions,
                deletions,
                hunks: if omitted {
                    Vec::new()
                } else {
                    f.hunks
                        .iter()
                        .map(|h| HunkView {
                            header: format!(
                                "@@ -{},{} +{},{} @@{}{}",
                                h.old_start,
                                h.old_lines,
                                h.new_start,
                                h.new_lines,
                                if h.section_header.is_empty() { "" } else { " " },
                                h.section_header
                            ),
                            lines: h
                                .lines
                                .iter()
                                .map(|l| LineView {
                                    k: match l.kind {
                                        LineKind::Context => ' ',
                                        LineKind::Added => '+',
                                        LineKind::Removed => '-',
                                    },
                                    o: l.old_no,
                                    n: l.new_no,
                                    t: l.text.clone(),
                                })
                                .collect(),
                        })
                        .collect()
                },
                omitted,
            }
        })
        .collect();
    Ok(DiffView {
        base: l.base.clone(),
        merge_base: mb,
        head,
        files,
        truncated,
    })
}

fn via_name(device: &str) -> String {
    first_lines(device, 60)
}

fn write<T>(repo: &SharedRepo, f: impl FnOnce(&mut BoardData) -> Result<T>) -> Result<T> {
    let (r, _) = board_store::update(&repo.common_dir, f).map_err(|e| e.to_string())?;
    r
}

/// Answers the agent's open question.
pub fn answer(repo: &SharedRepo, key: &str, body: &str, device: &str) -> Result<()> {
    let body = body.trim();
    if body.is_empty() {
        return Err("Write an answer first.".into());
    }
    let l = load(repo)?;
    entry(&l, key)?;
    let via = via_name(device);
    write(repo, |d| {
        d.item_mut(key)
            .answer(body, Some(&via))
            .map_err(|e| e.to_string())
    })
}

fn check_head(e: &BoardEntry, head: &str) -> Result<String> {
    let cur = e.worktree.head.clone().unwrap_or_default();
    if cur != head {
        return Err(
            "The branch has new commits since you opened it. Pull to refresh and try again.".into(),
        );
    }
    Ok(cur)
}

/// Comments on one line of the diff; returns the new comment's id.
#[allow(clippy::too_many_arguments)]
pub fn comment(
    repo: &SharedRepo,
    key: &str,
    path: &str,
    side: Side,
    line: u32,
    body: &str,
    head: &str,
    device: &str,
) -> Result<u64> {
    let body = body.trim();
    if body.is_empty() {
        return Err("Write a comment first.".into());
    }
    let l = load(repo)?;
    let e = entry(&l, key)?;
    let head = check_head(e, head)?;
    let (_, _, files) = raw_diff(repo, e, &[path.to_string()])?;
    let code = files
        .iter()
        .flat_map(|f| &f.hunks)
        .flat_map(|h| &h.lines)
        .find(|l| match side {
            Side::Old => l.kind != LineKind::Added && l.old_no == Some(line),
            Side::New => l.kind != LineKind::Removed && l.new_no == Some(line),
        })
        .map(|l| l.text.clone())
        .ok_or("That line isn't in the diff any more.")?;
    let via = via_name(device);
    write(repo, |d| {
        let id = d.next_comment_id();
        let it = d.item_mut(key);
        it.log(
            Actor::You,
            format!("Commented on {path}:{line} (from {via})"),
        );
        it.comments.push(LineComment {
            id,
            path: path.to_string(),
            side: match side {
                Side::Old => board_store::Side::Old,
                Side::New => board_store::Side::New,
            },
            line,
            body: body.to_string(),
            code,
            head,
            author: Actor::You,
            at: board_store::now(),
            resolved: false,
            replies: Vec::new(),
        });
        Ok(id)
    })
}

pub fn reply(repo: &SharedRepo, key: &str, id: u64, body: &str) -> Result<()> {
    let body = body.trim();
    if body.is_empty() {
        return Err("Write a reply first.".into());
    }
    write(repo, |d| {
        let c = d
            .item_mut(key)
            .comments
            .iter_mut()
            .find(|c| c.id == id)
            .ok_or("That comment was deleted.")?;
        c.replies.push(Reply {
            author: Actor::You,
            body: body.to_string(),
            at: board_store::now(),
        });
        Ok(())
    })
}

pub fn resolve_comment(repo: &SharedRepo, key: &str, id: u64, resolved: bool) -> Result<()> {
    write(repo, |d| {
        let c = d
            .item_mut(key)
            .comments
            .iter_mut()
            .find(|c| c.id == id)
            .ok_or("That comment was deleted.")?;
        c.resolved = resolved;
        Ok(())
    })
}

/// Approves or requests changes for `head`; `None` clears the review.
pub fn review(
    repo: &SharedRepo,
    key: &str,
    verdict: Option<Verdict>,
    head: &str,
    device: &str,
) -> Result<()> {
    let l = load(repo)?;
    let e = entry(&l, key)?;
    let head = check_head(e, head)?;
    let via = via_name(device);
    write(repo, |d| {
        let it = d.item_mut(key);
        match verdict {
            None => {
                it.review = None;
                it.log(Actor::You, format!("Cleared the review (from {via})"));
            }
            Some(v) => {
                it.review = Some(ReviewMark {
                    verdict: match v {
                        Verdict::Approved => board_store::Verdict::Approved,
                        Verdict::ChangesRequested => board_store::Verdict::ChangesRequested,
                    },
                    head,
                    at: board_store::now(),
                });
                it.log(
                    Actor::You,
                    match v {
                        Verdict::Approved => format!("Approved (from {via})"),
                        Verdict::ChangesRequested => format!("Requested changes (from {via})"),
                    },
                );
            }
        }
        Ok(())
    })
}

pub fn mark_read(repo: &SharedRepo, key: &str) -> Result<()> {
    let l = load(repo)?;
    let e = entry(&l, key)?;
    let head = e.worktree.head.clone();
    write(repo, |d| {
        let it = d.item_mut(key);
        it.seen_head = head;
        it.seen_report_at = it.agent.as_ref().map(|a| a.at);
        Ok(())
    })
}

/// Changes whenever a board, a worktree's HEAD or index, or a branch
/// changes. Only file times: cheap enough to check every few seconds.
pub fn fingerprint(repos: &[SharedRepo]) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    fn stamp(h: &mut impl Hasher, p: &Path) {
        let t = std::fs::metadata(p)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_nanos());
        h.write(p.as_os_str().as_encoded_bytes());
        h.write_u128(t);
    }
    fn walk(h: &mut impl Hasher, dir: &Path, depth: usize) {
        stamp(h, dir);
        if depth == 0 {
            return;
        }
        let Ok(rd) = std::fs::read_dir(dir) else {
            return;
        };
        let mut entries: Vec<PathBuf> = rd.filter_map(|e| e.ok().map(|e| e.path())).collect();
        entries.sort();
        for p in entries {
            if p.is_dir() {
                walk(h, &p, depth - 1);
            } else {
                stamp(h, &p);
            }
        }
    }
    for r in repos {
        let c = &r.common_dir;
        h.write(r.id.as_bytes());
        stamp(&mut h, &board_store::path_for(c));
        for f in ["HEAD", "index", "packed-refs"] {
            stamp(&mut h, &c.join(f));
        }
        walk(&mut h, &c.join("refs").join("heads"), 6);
        let wts = c.join("worktrees");
        stamp(&mut h, &wts);
        if let Ok(rd) = std::fs::read_dir(&wts) {
            let mut dirs: Vec<PathBuf> = rd.filter_map(|e| e.ok().map(|e| e.path())).collect();
            dirs.sort();
            for d in dirs {
                for f in ["HEAD", "index", "logs/HEAD", "MERGE_HEAD", "rebase-merge"] {
                    stamp(&mut h, &d.join(f));
                }
            }
        }
    }
    h.finish()
}
