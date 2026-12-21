//! Drawing. Everything reads from [`App`]; only scroll positions change here.

use git_core::log::{CommitDetails, RefKind};
use git_core::ops::OpState;
use git_core::refs::HeadState;
use git_core::status::ConflictKind;
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Clear, Paragraph, Wrap};
use unicode_width::UnicodeWidthStr;

use crate::app::{App, BranchRow, Focus, Section, StatusRow, Tab, state_letter};
use crate::diff::pad;
use crate::modal::{CommitField, HELP, Modal};
use crate::theme;

const SPINNER: [&str; 8] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧"];

pub fn draw(f: &mut Frame, app: &mut App) {
    let area = f.area();
    // The theme's background and text under everything.
    f.render_widget(Block::new().style(theme::base()), area);
    let [header, tabs, body, footer] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(3),
        Constraint::Length(1),
    ])
    .areas(area);
    draw_header(f, app, header);
    draw_tabs(f, app, tabs);
    draw_body(f, app, body);
    draw_footer(f, app, footer);
    if app.modal.is_some() {
        draw_modal(f, app, area);
    }
}

// ------------------------------------------------------------------ header

fn draw_header(f: &mut Frame, app: &App, area: Rect) {
    let mut spans = vec![
        Span::styled(" fuji ", theme::tab_active()),
        Span::raw(" "),
        Span::styled(app.repo_name(), theme::bold()),
        Span::raw("  "),
    ];
    match app.head() {
        Some(HeadState::Branch(b)) => {
            spans.push(Span::styled(format!("on {b}"), theme::local_branch()));
            if let Some(lb) = app.snap.as_ref().and_then(|s| s.refs.head_branch()) {
                match (&lb.upstream, lb.upstream_gone) {
                    (Some(_), true) => spans.push(Span::styled("  upstream gone", theme::warn())),
                    (Some(up), false) => {
                        if let Some(ab) = &lb.ahead_behind {
                            if ab.ahead > 0 {
                                spans.push(Span::styled(
                                    format!("  ↑{}", ab.ahead),
                                    theme::accent(),
                                ));
                            }
                            if ab.behind > 0 {
                                spans
                                    .push(Span::styled(format!("  ↓{}", ab.behind), theme::warn()));
                            }
                            if ab.ahead == 0 && ab.behind == 0 {
                                spans.push(Span::styled(
                                    format!("  = {}", up.short_name),
                                    theme::dim(),
                                ));
                            }
                        }
                    }
                    (None, _) => spans.push(Span::styled("  no upstream", theme::dim())),
                }
            }
        }
        Some(HeadState::Detached(o)) => spans.push(Span::styled(
            format!("detached at {}", o.short()),
            theme::warn(),
        )),
        Some(HeadState::Unborn(b)) => spans.push(Span::styled(
            format!("on {b} (no commits yet)"),
            theme::dim(),
        )),
        None => spans.push(Span::styled("loading…", theme::dim())),
    }
    if let Some(op) = app.op_state() {
        spans.push(Span::raw("  "));
        spans.push(Span::styled(
            format!(" ⚠ {} ", op_label(op)),
            theme::warn().add_modifier(Modifier::REVERSED),
        ));
        spans.push(Span::styled("  O: continue/skip/abort", theme::dim()));
    }
    if let Some(e) = &app.load_error {
        spans.push(Span::styled(format!("  ✗ {e}"), theme::error()));
    }
    let left = Line::from(spans);
    let left_width = left.width();
    f.render_widget(Paragraph::new(left), area);
    // System stats on the right, as many as fit after the repository's own.
    let room = (area.width as usize).saturating_sub(left_width + 2);
    if let Some(text) = app
        .stats
        .as_ref()
        .and_then(|s| s.latest())
        .and_then(|s| stats_text(&s, room))
    {
        let w = unicode_width::UnicodeWidthStr::width(text.as_str()) as u16 + 1;
        let right = Rect {
            x: area.x + area.width.saturating_sub(w),
            width: w.min(area.width),
            ..area
        };
        f.render_widget(Paragraph::new(Span::styled(text, theme::dim())), right);
    }
}

/// How often the header's system stats refresh.
pub const STATS_EVERY: std::time::Duration = std::time::Duration::from_secs(2);

/// The longest stats line that fits in `room` columns: CPU, GPU, memory,
/// temperature, disk, then network; values the computer doesn't give are
/// left out.
pub fn stats_text(s: &sysmon::Snapshot, room: usize) -> Option<String> {
    use sysmon::{fmt_percent, fmt_rate, fmt_temp};
    let cpu = format!("CPU {}", fmt_percent(s.cpu));
    let gpu = s.gpu.map(|g| format!("GPU {}", fmt_percent(g)));
    let ram = format!("RAM {}", fmt_percent(s.mem_percent()));
    let temp = s.hottest().map(|t| fmt_temp(Some(t)));
    let disk = format!("disk {}", fmt_percent(s.disk_percent()));
    let net = format!("↓{} ↑{}", fmt_rate(s.net_rx), fmt_rate(s.net_tx));
    let join = |parts: Vec<Option<&String>>| -> String {
        parts.into_iter().flatten().cloned().collect::<Vec<_>>().join(" · ")
    };
    let candidates = [
        join(vec![Some(&cpu), gpu.as_ref(), Some(&ram), temp.as_ref(), Some(&disk), Some(&net)]),
        join(vec![Some(&cpu), gpu.as_ref(), Some(&ram), temp.as_ref(), Some(&disk)]),
        join(vec![Some(&cpu), gpu.as_ref(), Some(&ram), temp.as_ref()]),
        join(vec![Some(&cpu), Some(&ram), temp.as_ref()]),
        join(vec![Some(&cpu), Some(&ram)]),
    ];
    candidates
        .into_iter()
        .find(|c| unicode_width::UnicodeWidthStr::width(c.as_str()) <= room)
}

pub fn op_name(op: &OpState) -> &'static str {
    match op {
        OpState::Merge { .. } => "merge",
        OpState::Rebase(_) => "rebase",
        OpState::CherryPick { .. } => "cherry-pick",
        OpState::Revert { .. } => "revert",
        OpState::Bisect => "bisect",
    }
}

fn op_label(op: &OpState) -> String {
    match op {
        OpState::Rebase(r) if r.total > 0 => format!("REBASE {}/{}", r.step, r.total),
        other => op_name(other).to_uppercase(),
    }
}

fn draw_tabs(f: &mut Frame, app: &App, area: Rect) {
    let mut spans = Vec::new();
    for (i, t) in Tab::ALL.iter().enumerate() {
        let count = match t {
            Tab::Status => app
                .snap
                .as_ref()
                .map(|s| s.status.entries.len())
                .filter(|n| *n > 0)
                .map(|n| format!(" {n}")),
            Tab::Board => Some(app.board.unread())
                .filter(|n| *n > 0)
                .map(|n| format!(" •{n}")),
            Tab::Stash => Some(app.stashes().len())
                .filter(|n| *n > 0)
                .map(|n| format!(" {n}")),
            _ => None,
        }
        .unwrap_or_default();
        let label = format!(" {} {}{} ", i + 1, t.title(), count);
        if *t == app.tab {
            spans.push(Span::styled(label, theme::tab_active()));
        } else {
            spans.push(Span::styled(label, theme::dim()));
        }
        spans.push(Span::raw(" "));
    }
    if let Some(filter) = &app.log.filter
        && app.tab == Tab::Log
    {
        spans.push(Span::styled(format!(" / {filter} "), theme::accent()));
        spans.push(Span::styled(" esc clears", theme::dim()));
    }
    if app.tab == Tab::Board && !app.board.search.is_empty() {
        spans.push(Span::styled(
            format!(" / {} ", app.board.search),
            theme::accent(),
        ));
        spans.push(Span::styled(" esc clears", theme::dim()));
    }
    f.render_widget(Paragraph::new(Line::from(spans)), area);
}

// -------------------------------------------------------------------- body

fn draw_body(f: &mut Frame, app: &mut App, area: Rect) {
    if app.tab == Tab::Worktrees {
        draw_list(f, app, area, true);
        return;
    }
    // Narrow terminals: only the focused pane.
    if area.width < 90 {
        match app.focus {
            Focus::List => draw_list(f, app, area, true),
            Focus::Diff => draw_diff(f, app, area, true),
        }
        return;
    }
    let pct = match app.tab {
        Tab::Log | Tab::Board => 50,
        _ => 38,
    };
    let [left, right] = Layout::horizontal([
        Constraint::Percentage(pct),
        Constraint::Percentage(100 - pct),
    ])
    .areas(area);
    let list_focus = app.focus == Focus::List;
    draw_list(f, app, left, list_focus);
    draw_diff(f, app, right, !list_focus);
}

fn pane_block(title: Line<'static>, focused: bool) -> Block<'static> {
    Block::default()
        .borders(Borders::ALL)
        .border_type(if focused {
            BorderType::Thick
        } else {
            BorderType::Rounded
        })
        .border_style(theme::border(focused))
        .title(title)
}

fn draw_list(f: &mut Frame, app: &mut App, area: Rect, focused: bool) {
    let title = match app.tab {
        Tab::Log => {
            let n = app.log.commits.len();
            let more = if app.log.complete { "" } else { "+" };
            format!(" Commits {n}{more} ")
        }
        Tab::Status => " Changes ".into(),
        Tab::Branches => " Branches ".into(),
        Tab::Stash => " Stashes ".into(),
        Tab::Worktrees => " Worktrees ".into(),
        Tab::Board => format!(
            " Board · {} · vs {} ",
            app.board.view_name(),
            if app.board.base.is_empty() {
                "…"
            } else {
                app.board.base.as_str()
            }
        ),
    };
    let block = pane_block(
        Line::styled(title, if focused { theme::bold() } else { theme::dim() }),
        focused,
    );
    let mut inner = block.inner(area);
    f.render_widget(block, area);
    if tab_is_board(app) && inner.height > 2 {
        let [top, rest] =
            Layout::vertical([Constraint::Length(1), Constraint::Min(1)]).areas(inner);
        f.render_widget(
            Paragraph::new(crate::board::cycle_line(&app.board, top.width as usize)),
            top,
        );
        inner = rest;
    }
    let height = inner.height as usize;
    let width = inner.width as usize;
    app.list_height = height;

    let tab = app.tab;
    let nav = match tab {
        Tab::Log => &mut app.log.nav,
        Tab::Status => &mut app.status_nav,
        Tab::Branches => &mut app.branch_nav,
        Tab::Stash => &mut app.stash_nav,
        Tab::Worktrees => &mut app.worktree_nav,
        Tab::Board => &mut app.board.nav,
    };
    nav.scroll_to_cursor(height);
    let (cursor, scroll) = (nav.cursor, nav.scroll);
    let len = app.list_len();
    let mut lines = Vec::with_capacity(height);
    for i in scroll..(scroll + height).min(len) {
        let mut line = match tab {
            Tab::Log => log_line(app, i, width),
            Tab::Status => status_line(app, i),
            Tab::Branches => branch_line(app, i),
            Tab::Stash => stash_line(app, i),
            Tab::Worktrees => worktree_line(app, i),
            Tab::Board => board_line(app, i, width),
        };
        if i == cursor {
            line = pad(line, width).patch_style(if focused {
                theme::cursor()
            } else {
                theme::cursor_unfocused()
            });
        }
        lines.push(line);
    }
    if lines.is_empty() {
        let empty = match tab {
            Tab::Log if app.log.loading => "Loading…",
            Tab::Log if app.log.filter.is_some() => "No commits match",
            Tab::Log => "No commits yet",
            Tab::Status => "Loading…",
            Tab::Branches => "No branches",
            Tab::Stash => "No stashes · n stashes your changes",
            Tab::Worktrees => "Loading…",
            Tab::Board if !app.board.loaded => "Loading…",
            Tab::Board if app.board.error.is_some() => "Couldn't read the board",
            Tab::Board if app.board.rows.is_empty() => {
                "No worktrees yet · n starts agents, each in its own worktree"
            }
            Tab::Board => "Nothing matches · v changes the view · esc clears search",
        };
        lines.push(Line::styled(empty, theme::dim()));
    }
    f.render_widget(Paragraph::new(lines), inner);
}

fn log_line(app: &App, i: usize, width: usize) -> Line<'static> {
    let c = &app.log.commits[i];
    let mut spans: Vec<Span<'static>> = Vec::new();
    if let Some(cells) = app.log.cells.get(i) {
        for cell in cells {
            spans.push(Span::styled(cell.ch.to_string(), theme::lane(cell.color)));
        }
    }
    spans.push(Span::raw(" "));
    spans.push(Span::styled(c.oid.short().to_string(), theme::sha()));
    spans.push(Span::raw(" "));
    for r in &c.refs {
        let (text, style) = match r.kind {
            RefKind::Head => continue,
            RefKind::LocalBranch if r.is_head => (
                format!("[→{}]", r.name),
                theme::local_branch().add_modifier(Modifier::BOLD),
            ),
            RefKind::LocalBranch => (format!("[{}]", r.name), theme::local_branch()),
            RefKind::RemoteBranch => (format!("[{}]", r.name), theme::remote_branch()),
            RefKind::Tag => (format!("<{}>", r.name), theme::tag()),
            RefKind::Stash => ("{stash}".to_string(), theme::dim()),
        };
        spans.push(Span::styled(text, style));
        spans.push(Span::raw(" "));
    }
    spans.push(Span::styled(c.subject.clone(), theme::text()));
    // Author and age on the right when there is room.
    let right = format!(" {} {}", initials(&c.author.name), age(c.author.time));
    let used: usize = spans.iter().map(|s| s.content.width()).sum();
    if used + right.width() + 2 <= width {
        spans.push(Span::raw(" ".repeat(width - used - right.width())));
        spans.push(Span::styled(right, theme::dim()));
    }
    Line::from(spans)
}

fn status_line(app: &App, i: usize) -> Line<'static> {
    match &app.status_rows[i] {
        StatusRow::Header(s, n) => {
            let style = if *s == Section::Conflicts {
                theme::warn()
            } else {
                theme::bold()
            };
            let hint = match s {
                Section::Conflicts => "  o ours · t theirs · M mark resolved",
                Section::Unstaged => "  space stage · a all",
                Section::Staged => "  space unstage · A all",
            };
            Line::from(vec![
                Span::styled(format!("{} ({n})", s.title()), style),
                Span::styled(hint, theme::faint()),
            ])
        }
        StatusRow::Entry(s, e) => {
            let (letter, style) = match s {
                Section::Conflicts => (conflict_code(e.conflict).to_string(), theme::warn()),
                Section::Staged => (
                    state_letter(e.index).to_string(),
                    state_style(state_letter(e.index)),
                ),
                Section::Unstaged => (
                    state_letter(e.worktree).to_string(),
                    state_style(state_letter(e.worktree)),
                ),
            };
            let mut spans = vec![
                Span::raw("  "),
                Span::styled(format!("{letter:<2}"), style),
                Span::raw(" "),
            ];
            if let Some(orig) = &e.orig_path {
                spans.push(Span::styled(format!("{orig} → "), theme::dim()));
            }
            spans.push(Span::styled(e.path.clone(), theme::text()));
            Line::from(spans)
        }
    }
}

fn conflict_code(k: Option<ConflictKind>) -> &'static str {
    match k {
        Some(ConflictKind::BothModified) => "UU",
        Some(ConflictKind::BothAdded) => "AA",
        Some(ConflictKind::BothDeleted) => "DD",
        Some(ConflictKind::AddedByUs) => "AU",
        Some(ConflictKind::AddedByThem) => "UA",
        Some(ConflictKind::DeletedByUs) => "DU",
        Some(ConflictKind::DeletedByThem) => "UD",
        None => "U",
    }
}

fn state_style(letter: char) -> Style {
    match letter {
        'A' | '?' => theme::added(),
        'D' => theme::removed(),
        'R' | 'C' => theme::accent(),
        _ => theme::warn(),
    }
}

fn branch_line(app: &App, i: usize) -> Line<'static> {
    let Some(snap) = &app.snap else {
        return Line::default();
    };
    let refs = &snap.refs;
    match &app.branch_rows[i] {
        BranchRow::Header(t) => Line::styled(t.to_string(), theme::bold()),
        BranchRow::Local(i) => {
            let b = &refs.branches[*i];
            let mut spans = vec![
                Span::styled(if b.is_head { " ● " } else { "   " }, theme::local_branch()),
                Span::styled(
                    b.name.clone(),
                    if b.is_head {
                        theme::local_branch().add_modifier(Modifier::BOLD)
                    } else {
                        theme::local_branch()
                    },
                ),
            ];
            if let Some(ab) = &b.ahead_behind {
                if ab.ahead > 0 {
                    spans.push(Span::styled(format!(" ↑{}", ab.ahead), theme::accent()));
                }
                if ab.behind > 0 {
                    spans.push(Span::styled(format!(" ↓{}", ab.behind), theme::warn()));
                }
            }
            match (&b.upstream, b.upstream_gone) {
                (Some(up), true) => spans.push(Span::styled(
                    format!("  {} (gone)", up.short_name),
                    theme::warn(),
                )),
                (Some(up), false) => {
                    spans.push(Span::styled(format!("  {}", up.short_name), theme::faint()))
                }
                _ => {}
            }
            spans.push(Span::styled(format!("  {}", age(b.time)), theme::faint()));
            Line::from(spans)
        }
        BranchRow::Remote(r, bi) => {
            let b = &refs.remotes[*r].branches[*bi];
            Line::from(vec![
                Span::raw("   "),
                Span::styled(b.short_name(), theme::remote_branch()),
                Span::styled(format!("  {}", age(b.time)), theme::faint()),
            ])
        }
        BranchRow::Tag(i) => {
            let t = &refs.tags[*i];
            Line::from(vec![
                Span::raw("   "),
                Span::styled(t.name.clone(), theme::tag()),
                Span::styled(format!("  {}", t.target.short()), theme::faint()),
            ])
        }
    }
}

fn stash_line(app: &App, i: usize) -> Line<'static> {
    let s = &app.stashes()[i];
    Line::from(vec![
        Span::styled(format!("stash@{{{}}} ", s.index), theme::sha()),
        Span::styled(s.message.clone(), theme::text()),
        Span::styled(format!("  {}", age(s.time)), theme::faint()),
    ])
}

fn worktree_line(app: &App, i: usize) -> Line<'static> {
    let w = &app.worktrees[i];
    let here = w.path == app.repo.workdir;
    let mut spans = vec![
        Span::styled(if here { " ● " } else { "   " }, theme::accent()),
        Span::styled(
            w.display_name(),
            if here { theme::bold() } else { theme::text() },
        ),
    ];
    match (&w.branch, w.is_detached) {
        (Some(b), _) => spans.push(Span::styled(format!("  [{b}]"), theme::local_branch())),
        (None, true) => spans.push(Span::styled(
            format!("  detached {}", w.short_head()),
            theme::warn(),
        )),
        _ => {}
    }
    if w.is_main {
        spans.push(Span::styled("  main", theme::dim()));
    }
    if let Some(n) = w.changed_files.filter(|n| *n > 0) {
        spans.push(Span::styled(format!("  ~{n} changed"), theme::warn()));
    }
    if w.locked.is_some() {
        spans.push(Span::styled("  locked", theme::dim()));
    }
    if w.prunable.is_some() {
        spans.push(Span::styled("  missing (x prunes)", theme::warn()));
    }
    spans.push(Span::styled(
        format!("  {}", w.path.display()),
        theme::faint(),
    ));
    Line::from(spans)
}

fn draw_diff(f: &mut Frame, app: &mut App, area: Rect, focused: bool) {
    let title = match app.tab {
        Tab::Log => " Commit ".to_string(),
        Tab::Status => match app.selected_status() {
            Some((Section::Staged, _)) => " Staged diff ".into(),
            Some(_) => " Unstaged diff ".into(),
            None => " Diff ".into(),
        },
        Tab::Branches => match app.selected_ref() {
            Some((_, _, short)) => format!(" HEAD → {short} "),
            None => " Diff ".into(),
        },
        Tab::Stash => " Stash ".into(),
        Tab::Worktrees => String::new(),
        Tab::Board => match app.board.selected_row() {
            Some(r) => format!(" Review {} ", r.key),
            None => " Review ".into(),
        },
    };
    let mut title_line = vec![Span::styled(
        title,
        if focused { theme::bold() } else { theme::dim() },
    )];
    if focused && app.tab == Tab::Status {
        let hint = if app.status_diff.anchor.is_some() {
            " space stage picked lines · esc cancel "
        } else {
            " space stage hunk · v pick lines · d discard "
        };
        title_line.push(Span::styled(hint, theme::faint()));
    }
    let block = pane_block(Line::from(title_line), focused);
    let inner = block.inner(area);
    f.render_widget(block, area);
    let height = inner.height as usize;
    app.diff_height = height;
    let Some(view) = app.current_diff_mut() else {
        return;
    };
    view.scroll_to_cursor(height);
    let lines = view.visible(height, inner.width as usize, focused);
    f.render_widget(Paragraph::new(lines), inner);
}

// ------------------------------------------------------------------ footer

fn draw_footer(f: &mut Frame, app: &App, area: Rect) {
    let line = if let Some(r) = &app.running {
        let frame = (r.started.elapsed().as_millis() / 120) as usize % SPINNER.len();
        let mut spans = vec![
            Span::styled(format!(" {} ", SPINNER[frame]), theme::accent()),
            Span::styled(r.label.clone(), theme::bold()),
        ];
        if let Some(p) = &r.progress {
            spans.push(Span::styled(format!("  {p}"), theme::dim()));
        }
        Line::from(spans)
    } else if let Some(t) = &app.toast {
        let (mark, style) = if t.warn {
            ("⚠ ", theme::warn())
        } else {
            ("✓ ", theme::accent())
        };
        Line::from(vec![
            Span::raw(" "),
            Span::styled(mark, style),
            Span::styled(t.text.clone(), style),
        ])
    } else {
        hints(app)
    };
    f.render_widget(Paragraph::new(line), area);
}

fn hints(app: &App) -> Line<'static> {
    let keys: &[(&str, &str)] = match (app.tab, app.focus) {
        (Tab::Status, Focus::Diff) => &[
            ("space", "stage"),
            ("v", "pick"),
            ("d", "discard"),
            ("[ ]", "hunk"),
            ("esc", "back"),
        ],
        (_, Focus::Diff) => &[
            ("j/k", "scroll"),
            ("[ ]", "hunk"),
            ("{ }", "file"),
            ("esc", "back"),
        ],
        (Tab::Log, _) => &[
            ("enter", "open"),
            ("/", "search"),
            ("o", "checkout"),
            ("b", "branch"),
            ("m", "merge"),
            ("r", "rebase"),
            ("X", "reset"),
        ],
        (Tab::Status, _) => &[
            ("space", "stage"),
            ("c", "commit"),
            ("d", "discard"),
            ("s", "stash"),
            ("tab", "diff"),
        ],
        (Tab::Branches, _) => &[
            ("enter", "checkout"),
            ("n", "new"),
            ("D", "delete"),
            ("m", "merge"),
            ("u", "upstream"),
        ],
        (Tab::Stash, _) => &[
            ("space", "apply"),
            ("g", "pop"),
            ("d", "drop"),
            ("n", "new"),
        ],
        (Tab::Board, _) => &[
            ("enter", "review"),
            ("a/r", "approve/changes"),
            ("m", "land"),
            ("w", "assign"),
            ("e", "estimate"),
            ("y", "cycle"),
            ("!", "priority"),
            ("v", "view"),
        ],
        (Tab::Worktrees, _) => &[
            ("enter", "open"),
            ("n", "new"),
            ("d", "remove"),
            ("x", "prune"),
        ],
    };
    let mut spans = vec![Span::raw(" ")];
    for (k, v) in keys.iter().chain(&[
        ("f/p/P", "fetch/pull/push"),
        ("z", "undo"),
        ("?", "help"),
        ("q", "quit"),
    ]) {
        spans.push(Span::styled(k.to_string(), theme::key()));
        spans.push(Span::styled(format!(" {v}  "), theme::dim()));
    }
    Line::from(spans)
}

// ------------------------------------------------------------------- modal

fn centered(area: Rect, width: u16, height: u16) -> Rect {
    let w = width
        .min(area.width.saturating_sub(2))
        .max(10.min(area.width));
    let h = height
        .min(area.height.saturating_sub(2))
        .max(3.min(area.height));
    Rect {
        x: area.x + (area.width.saturating_sub(w)) / 2,
        y: area.y + (area.height.saturating_sub(h)) / 3,
        width: w,
        height: h,
    }
}

/// Empties `rect` for a dialog, back to the theme's background.
fn clear(f: &mut Frame, rect: Rect) {
    f.render_widget(Clear, rect);
    f.render_widget(Block::new().style(theme::base()), rect);
}

fn modal_block(title: String, error: bool) -> Block<'static> {
    Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(if error {
            theme::error()
        } else {
            theme::border(true)
        })
        .title(Span::styled(
            format!(" {title} "),
            if error { theme::error() } else { theme::bold() },
        ))
}

fn wrapped_height(text: &str, width: u16) -> u16 {
    let w = width.max(1) as usize;
    text.lines()
        .map(|l| l.width().div_ceil(w).max(1))
        .sum::<usize>() as u16
}

fn draw_modal(f: &mut Frame, app: &mut App, area: Rect) {
    let Some(modal) = &mut app.modal else { return };
    match modal {
        Modal::Menu {
            title,
            items,
            cursor,
        } => {
            let width = items
                .iter()
                .map(|i| i.label.width() + 8)
                .chain([title.width() + 6])
                .max()
                .unwrap_or(30)
                .min(90) as u16;
            let rect = centered(area, width, items.len() as u16 + 4);
            clear(f, rect);
            let block = modal_block(String::new(), false);
            let inner = block.inner(rect);
            f.render_widget(block, rect);
            let mut lines = vec![Line::styled(title.clone(), theme::bold()), Line::default()];
            for (i, it) in items.iter().enumerate() {
                let mut l = Line::from(vec![
                    Span::styled(format!(" {} ", it.key), theme::key()),
                    Span::styled(format!(" {}", it.label), theme::text()),
                ]);
                if i == *cursor {
                    l = pad(l, inner.width as usize).patch_style(theme::cursor());
                }
                lines.push(l);
            }
            f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
        }
        Modal::Confirm {
            title, body, yes, ..
        } => {
            let width = 64u16;
            let h = wrapped_height(body, width - 2) + 5;
            let rect = centered(area, width, h);
            clear(f, rect);
            let block = modal_block(title.clone(), false);
            let inner = block.inner(rect);
            f.render_widget(block, rect);
            let lines = vec![
                Line::styled(body.clone(), theme::text()),
                Line::default(),
                Line::from(vec![
                    Span::styled(" y ", theme::key()),
                    Span::styled(format!(" {yes}    "), theme::text()),
                    Span::styled(" esc ", theme::key()),
                    Span::styled(" cancel", theme::text()),
                ]),
            ];
            f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
        }
        Modal::Input {
            title, hint, input, ..
        } => {
            let rect = centered(area, 70, 6);
            clear(f, rect);
            let block = modal_block(title.clone(), false);
            let inner = block.inner(rect);
            f.render_widget(block, rect);
            let (shown, col) = input.window(inner.width.saturating_sub(2) as usize);
            let lines = vec![
                Line::from(vec![Span::styled("› ", theme::accent()), Span::raw(shown)]),
                Line::default(),
                Line::styled(format!("{hint} · enter ok · esc cancel"), theme::dim()),
            ];
            f.render_widget(Paragraph::new(lines), inner);
            f.set_cursor_position((inner.x + 2 + col as u16, inner.y));
        }
        Modal::Askpass { prompt, input } => {
            let text = prompt.request.prompt.trim().to_string();
            let rect = centered(area, 72, wrapped_height(&text, 70) + 5);
            clear(f, rect);
            let block = modal_block("git asks".into(), false);
            let inner = block.inner(rect);
            f.render_widget(block, rect);
            let (shown, col) = input.window(inner.width.saturating_sub(2) as usize);
            let mut lines: Vec<Line> = text
                .lines()
                .map(|l| Line::styled(l.to_string(), theme::text()))
                .collect();
            let prompt_row = lines.len() as u16;
            lines.push(Line::from(vec![
                Span::styled("› ", theme::accent()),
                Span::raw(shown),
            ]));
            lines.push(Line::styled("enter send · esc cancel", theme::dim()));
            f.render_widget(Paragraph::new(lines), inner);
            f.set_cursor_position((inner.x + 2 + col as u16, inner.y + prompt_row));
        }
        Modal::Commit(ed) => {
            let rect = centered(area, 80, 20);
            clear(f, rect);
            let title = if ed.amend {
                "Amend last commit"
            } else {
                "Commit"
            };
            let block = modal_block(title.into(), false);
            let inner = block.inner(rect);
            f.render_widget(block, rect);
            let [sum_l, sum, _, desc_l, desc, note, keys] = Layout::vertical([
                Constraint::Length(1),
                Constraint::Length(1),
                Constraint::Length(1),
                Constraint::Length(1),
                Constraint::Min(2),
                Constraint::Length(1),
                Constraint::Length(1),
            ])
            .areas(inner);
            let len = ed.summary.text.width();
            let len_style = if len > 72 {
                theme::warn()
            } else {
                theme::faint()
            };
            f.render_widget(
                Paragraph::new(Line::from(vec![
                    Span::styled("Summary", field_style(ed.field == CommitField::Summary)),
                    Span::styled(format!("  {len}"), len_style),
                ])),
                sum_l,
            );
            let (shown, col) = ed.summary.window(sum.width.saturating_sub(2) as usize);
            f.render_widget(
                Paragraph::new(Line::from(vec![
                    Span::styled("› ", theme::accent()),
                    Span::raw(shown),
                ])),
                sum,
            );
            f.render_widget(
                Paragraph::new(Span::styled(
                    "Description",
                    field_style(ed.field == CommitField::Description),
                )),
                desc_l,
            );
            ed.description.scroll_to_cursor(desc.height as usize);
            let dl: Vec<Line> = ed
                .description
                .lines
                .iter()
                .skip(ed.description.scroll)
                .take(desc.height as usize)
                .map(|l| Line::raw(format!("  {l}")))
                .collect();
            f.render_widget(Paragraph::new(dl), desc);
            let note_text = if ed.amend {
                "Rewrites the last commit with the staged changes and this message".to_string()
            } else if ed.stage_all {
                "Nothing staged: all changes will be committed".to_string()
            } else {
                String::new()
            };
            f.render_widget(Paragraph::new(Span::styled(note_text, theme::warn())), note);
            f.render_widget(
                Paragraph::new(Line::from(vec![
                    Span::styled(" ctrl-s ", theme::key()),
                    Span::styled(" commit   ", theme::text()),
                    Span::styled(" tab ", theme::key()),
                    Span::styled(" switch field   ", theme::text()),
                    Span::styled(" esc ", theme::key()),
                    Span::styled(" close (keeps draft)", theme::text()),
                ])),
                keys,
            );
            match ed.field {
                CommitField::Summary => f.set_cursor_position((sum.x + 2 + col as u16, sum.y)),
                CommitField::Description => {
                    let row = ed.description.row.saturating_sub(ed.description.scroll) as u16;
                    f.set_cursor_position((
                        desc.x + 2 + ed.description.cursor_col() as u16,
                        desc.y + row,
                    ));
                }
            }
        }
        Modal::Message {
            title,
            body,
            error,
            scroll,
        } => {
            let width = 76u16;
            let h = (wrapped_height(body, width - 2) + 4).min(area.height.saturating_sub(4));
            let rect = centered(area, width, h);
            clear(f, rect);
            let block = modal_block(title.clone(), *error);
            let inner = block.inner(rect);
            f.render_widget(block, rect);
            let max = wrapped_height(body, inner.width)
                .saturating_sub(inner.height.saturating_sub(2)) as usize;
            *scroll = (*scroll).min(max);
            let mut lines: Vec<Line> = body
                .lines()
                .map(|l| Line::styled(l.to_string(), theme::text()))
                .collect();
            lines.push(Line::default());
            lines.push(Line::styled("any key closes", theme::dim()));
            f.render_widget(
                Paragraph::new(lines)
                    .wrap(Wrap { trim: false })
                    .scroll((*scroll as u16, 0)),
                inner,
            );
        }
        Modal::Help { scroll } => {
            let rect = centered(area, 72, area.height.saturating_sub(4));
            clear(f, rect);
            let block = modal_block("Keys".into(), false);
            let inner = block.inner(rect);
            f.render_widget(block, rect);
            let mut lines = Vec::new();
            for (group, keys) in HELP {
                lines.push(Line::styled(group.to_string(), theme::bold()));
                for (k, v) in keys.iter() {
                    lines.push(Line::from(vec![
                        Span::styled(format!("  {k:<10}"), theme::key()),
                        Span::styled(v.to_string(), theme::text()),
                    ]));
                }
                lines.push(Line::default());
            }
            let max = lines.len().saturating_sub(inner.height as usize);
            *scroll = (*scroll).min(max);
            f.render_widget(Paragraph::new(lines).scroll((*scroll as u16, 0)), inner);
        }
        Modal::Themes {
            entries, cursor, ..
        } => {
            // Swatch (11) + label + note, or the key line, plus the border.
            let label_w = entries.iter().map(|e| e.label.width()).max().unwrap_or(10);
            let note_w = entries.iter().map(|e| e.note.width()).max().unwrap_or(0);
            let width = (label_w + note_w + 16).clamp(44, 76) as u16 + 2;
            let rect = centered(area, width, entries.len() as u16 + 4);
            clear(f, rect);
            let block = modal_block("Theme".into(), false);
            let inner = block.inner(rect);
            f.render_widget(block, rect);
            let [list, keys] =
                Layout::vertical([Constraint::Min(1), Constraint::Length(2)]).areas(inner);
            let rows = list.height as usize;
            let top = (*cursor + 1).saturating_sub(rows);
            let lines: Vec<Line> = entries
                .iter()
                .enumerate()
                .skip(top)
                .take(rows)
                .map(|(i, e)| {
                    let mut spans = theme::swatch(&e.palette);
                    spans.push(Span::styled(
                        format!(" {:<label_w$}  ", e.label),
                        theme::text(),
                    ));
                    spans.push(Span::styled(e.note.clone(), theme::dim()));
                    let l = Line::from(spans);
                    if i == *cursor {
                        pad(l, list.width as usize).patch_style(theme::cursor())
                    } else {
                        l
                    }
                })
                .collect();
            f.render_widget(Paragraph::new(lines), list);
            f.render_widget(
                Paragraph::new(vec![
                    Line::default(),
                    Line::from(vec![
                        Span::styled(" j/k ", theme::key()),
                        Span::styled(" preview   ", theme::text()),
                        Span::styled(" enter ", theme::key()),
                        Span::styled(" keep   ", theme::text()),
                        Span::styled(" esc ", theme::key()),
                        Span::styled(" cancel", theme::text()),
                    ]),
                ]),
                keys,
            );
        }
    }
}

fn field_style(active: bool) -> Style {
    if active {
        theme::accent().add_modifier(Modifier::BOLD)
    } else {
        theme::dim()
    }
}

// --------------------------------------------------------------- headers

/// The commit message and metadata shown above a commit's diff.
pub fn commit_header(d: &CommitDetails) -> Vec<Line<'static>> {
    let mut out = vec![
        Line::from(vec![
            Span::styled("commit ", theme::dim()),
            Span::styled(d.oid.0.clone(), theme::sha()),
        ]),
        Line::from(vec![
            Span::styled("author ", theme::dim()),
            Span::raw(format!("{} <{}>", d.author.name, d.author.email)),
        ]),
        Line::from(vec![
            Span::styled("date   ", theme::dim()),
            Span::raw(format!(
                "{}  ({} ago)",
                date_utc(d.author.time),
                age(d.author.time)
            )),
        ]),
    ];
    if d.committer.name != d.author.name {
        out.push(Line::from(vec![
            Span::styled("commit by ", theme::dim()),
            Span::raw(d.committer.name.clone()),
        ]));
    }
    if d.parents.len() > 1 {
        let ps: Vec<&str> = d.parents.iter().map(|p| p.short()).collect();
        out.push(Line::from(vec![
            Span::styled("merge  ", theme::dim()),
            Span::raw(ps.join(" ")),
        ]));
    }
    out.push(Line::default());
    for (i, l) in d.message.lines().enumerate() {
        out.push(Line::styled(
            format!("  {l}"),
            if i == 0 { theme::bold() } else { theme::text() },
        ));
    }
    out.push(Line::default());
    let adds: u32 = d.files.iter().map(|f| f.additions).sum();
    let dels: u32 = d.files.iter().map(|f| f.deletions).sum();
    out.push(Line::from(vec![
        Span::styled(format!("{} file(s)  ", d.files.len()), theme::dim()),
        Span::styled(format!("+{adds}"), theme::added()),
        Span::raw(" "),
        Span::styled(format!("-{dels}"), theme::removed()),
    ]));
    for f in &d.files {
        out.push(Line::from(vec![
            Span::styled(
                format!("  {} ", f.status.letter()),
                state_style(f.status.letter()),
            ),
            Span::raw(f.path.clone()),
            Span::styled(
                format!("  +{} -{}", f.additions, f.deletions),
                theme::faint(),
            ),
        ]));
    }
    out.push(Line::default());
    out
}

/// Header above the branch comparison.
pub fn board_header(
    row: &git_core::board_view::Row,
    b: &crate::board::BoardState,
) -> Vec<Line<'static>> {
    crate::board::header_lines(row, b)
}

fn tab_is_board(app: &App) -> bool {
    app.tab == Tab::Board
}

fn board_line(app: &App, i: usize, width: usize) -> Line<'static> {
    use crate::board::{BoardLine, assignee_tag, priority_tag, status_style};
    let b = &app.board;
    match &b.lines[i] {
        BoardLine::Header {
            status,
            count,
            points,
        } => {
            let mut spans = vec![
                Span::styled(format!(" {} ", status.glyph()), status_style(*status)),
                Span::styled(status.label().to_string(), theme::bold()),
                Span::styled(format!("  {count}"), theme::dim()),
            ];
            if *points > 0 {
                spans.push(Span::styled(format!(" · {points} pts"), theme::dim()));
            }
            Line::from(spans)
        }
        BoardLine::Item(idx) => {
            let r = &b.rows[*idx];
            let mut left = vec![
                Span::styled(if r.unread { " •" } else { "  " }, theme::accent()),
                Span::styled(format!(" {} ", r.status.glyph()), status_style(r.status)),
                Span::styled(
                    priority_tag(r.priority).to_string(),
                    if r.priority.rank() <= 1 {
                        theme::warn()
                    } else {
                        theme::dim()
                    },
                ),
                Span::styled(
                    match r.estimate {
                        Some(e) => format!(" {e:>1}p "),
                        None => "    ".into(),
                    },
                    theme::dim(),
                ),
                Span::styled(assignee_tag(b, r.assignee.as_deref()), theme::accent()),
                Span::raw(" "),
            ];
            let mut right: Vec<Span<'static>> = Vec::new();
            if let Some(e) = &r.entry {
                if e.has_conflicts() {
                    right.push(Span::styled(" ⚠", theme::removed()));
                }
                if e.dirty() > 0 {
                    right.push(Span::styled(format!(" ~{}", e.dirty()), theme::warn()));
                }
                right.push(Span::styled(format!(" ↑{}", e.ahead()), theme::dim()));
                if e.behind() > 0 {
                    right.push(Span::styled(format!(" ↓{}", e.behind()), theme::dim()));
                }
            }
            if r.open_comments > 0 {
                right.push(Span::styled(format!(" ✎{}", r.open_comments), theme::dim()));
            }
            right.push(Span::raw(" "));
            let used: usize = left.iter().chain(&right).map(|s| s.width()).sum();
            let room = width.saturating_sub(used);
            let title = clip(&r.title, room);
            let gap = room.saturating_sub(title.width());
            left.push(Span::styled(
                title,
                if r.unread {
                    theme::bold()
                } else {
                    theme::text()
                },
            ));
            left.push(Span::raw(" ".repeat(gap)));
            left.extend(right);
            Line::from(left)
        }
    }
}

fn clip(s: &str, room: usize) -> String {
    use unicode_width::UnicodeWidthChar;
    let mut out = String::new();
    let mut w = 0;
    for ch in s.chars() {
        let cw = ch.width().unwrap_or(0);
        if w + cw + 1 > room {
            if w < s.chars().map(|c| c.width().unwrap_or(0)).sum::<usize>() {
                out.push('…');
            }
            return out;
        }
        w += cw;
        out.push(ch);
    }
    out
}

pub fn branch_header(app: &App) -> Vec<Line<'static>> {
    let Some((row, _, short)) = app.selected_ref() else {
        return Vec::new();
    };
    let refs = app.snap.as_ref().map(|s| &s.refs);
    let mut out = Vec::new();
    match row {
        BranchRow::Local(i) => {
            if let Some(b) = refs.and_then(|r| r.branches.get(i)) {
                out.push(Line::from(vec![
                    Span::styled(format!("{} ", b.oid.short()), theme::sha()),
                    Span::raw(b.subject.clone()),
                ]));
                if let Some(up) = &b.upstream {
                    let ab = b
                        .ahead_behind
                        .as_ref()
                        .map(|a| format!("  ↑{} ↓{}", a.ahead, a.behind))
                        .unwrap_or_default();
                    out.push(Line::styled(
                        format!("tracks {}{ab}", up.short_name),
                        theme::dim(),
                    ));
                }
            }
        }
        BranchRow::Remote(r, bi) => {
            if let Some(b) = refs.and_then(|x| x.remotes.get(r)?.branches.get(bi)) {
                out.push(Line::from(vec![
                    Span::styled(format!("{} ", b.oid.short()), theme::sha()),
                    Span::raw(b.subject.clone()),
                ]));
            }
        }
        BranchRow::Tag(i) => {
            if let Some(t) = refs.and_then(|x| x.tags.get(i)) {
                out.push(Line::from(vec![
                    Span::styled(format!("{} ", t.target.short()), theme::sha()),
                    Span::raw(
                        t.message
                            .clone()
                            .unwrap_or_default()
                            .lines()
                            .next()
                            .unwrap_or("")
                            .to_string(),
                    ),
                ]));
            }
        }
        BranchRow::Header(_) => {}
    }
    out.push(Line::styled(
        format!("Changes from HEAD to {short}:"),
        theme::dim(),
    ));
    out.push(Line::default());
    out
}

// ----------------------------------------------------------------- helpers

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Short age: "5m", "3h", "2d", "4w", "7mo", "2y".
pub fn age(ts: i64) -> String {
    let s = (now() - ts).max(0);
    match s {
        0..60 => "now".into(),
        60..3600 => format!("{}m", s / 60),
        3600..86400 => format!("{}h", s / 3600),
        86400..1_209_600 => format!("{}d", s / 86400),
        1_209_600..5_184_000 => format!("{}w", s / 604_800),
        5_184_000..31_536_000 => format!("{}mo", s / 2_592_000),
        _ => format!("{}y", s / 31_536_000),
    }
}

/// `YYYY-MM-DD HH:MM UTC`.
pub fn date_utc(ts: i64) -> String {
    let days = ts.div_euclid(86400);
    let secs = ts.rem_euclid(86400);
    // Howard Hinnant's civil_from_days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!(
        "{y:04}-{m:02}-{d:02} {:02}:{:02} UTC",
        secs / 3600,
        (secs % 3600) / 60
    )
}

fn initials(name: &str) -> String {
    let mut s: String = name
        .split_whitespace()
        .filter_map(|w| w.chars().next())
        .take(2)
        .collect();
    if s.is_empty() {
        s.push('?');
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates() {
        assert_eq!(date_utc(0), "1970-01-01 00:00 UTC");
        assert_eq!(date_utc(1_700_000_000), "2023-11-14 22:13 UTC");
    }

    #[test]
    fn initials_of_names() {
        assert_eq!(initials("Ada Lovelace"), "AL");
        assert_eq!(initials(""), "?");
    }
}

#[cfg(test)]
mod stats_tests {
    use super::stats_text;

    #[test]
    fn stats_shrink_to_fit() {
        let s = sysmon::Snapshot {
            cpu: 23.0,
            gpu: Some(4.0),
            mem_used: 61,
            mem_total: 100,
            cpu_temp: Some(54.0),
            disk_used: 83,
            disk_total: 100,
            net_rx: 2048,
            net_tx: 0,
            ..Default::default()
        };
        assert_eq!(
            stats_text(&s, 200).as_deref(),
            Some("CPU 23% · GPU 4% · RAM 61% · 54°C · disk 83% · ↓2.0 KB/s ↑0 B/s")
        );
        assert_eq!(
            stats_text(&s, 50).as_deref(),
            Some("CPU 23% · GPU 4% · RAM 61% · 54°C · disk 83%")
        );
        assert_eq!(stats_text(&s, 20).as_deref(), Some("CPU 23% · RAM 61%"));
        assert_eq!(stats_text(&s, 5), None);
        let bare = sysmon::Snapshot {
            mem_total: 1,
            ..Default::default()
        };
        assert_eq!(stats_text(&bare, 30).as_deref(), Some("CPU 0% · RAM 0% · disk 0%"));
    }
}
