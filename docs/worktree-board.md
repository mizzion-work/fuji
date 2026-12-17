# Worktree board

The board is for working with AI agents that each run in their own git worktree (for example with herdr). It shows every worktree of the repo on one page, lets you read each agent's diff against your base branch, leave line comments the agent can read, and land the work into the base with one action.

Open it with the **Worktrees** button in the toolbar (the stacked layers icon), **⌘⌥4** (Ctrl+Alt+4 on Linux and Windows), or **Show Worktrees** in the command palette.

## What a row shows

Rows are grouped by state, most urgent first:

| Glyph | State | Meaning |
|---|---|---|
| `?` | Needs input | The agent reported `blocked` and asked a question |
| `✓` | Approved | You approved the current head |
| `◉` | In review | The agent said it's ready for review |
| `↺` | Changes requested | You asked for changes on the current head |
| `◐` | In progress | Commits ahead of the base, nothing reported yet |
| `○` | No changes | Nothing ahead of the base |
| `⬤` | Landed | Landed from the board (kept as a record) |

Each row also shows priority (bars, `!` for urgent), up to two labels, the branch, `⚠ n` files that would conflict with the base, `✎ n` uncommitted files, open comments, CI (`✓` passed, `✕` failed, `●` running, from GitHub checks once the branch is pushed; hover for the name), `+added −removed`, `↑ahead ↓behind`, the age of the last commit or report, and a dot when there's something you haven't seen. States use glyphs and letters, not only colour.

**V** switches between the list and columns (one column per state). **Space** or a click opens the side panel with the agent's last report, properties, notes, commits and the activity log.

## Review

**Enter** opens the review: the whole diff from the merge base to the branch head, with Lines/Syntax, split/unified and context controls like everywhere else in fuji. Click a line to comment on it. Comments sit in the column on the right; you can reply, resolve and delete. A comment on a line the agent has since changed is marked `◷ older commit`.

**A** approves and **R** requests changes (press again to clear). Both are tied to the head commit, so a new commit from the agent drops the item back to review. **C** copies a prompt with all open comments, for agents that don't use the MCP server.

## Land

**M** (or **Land…**) asks how to land the branch into the base:

- **Rebase and fast-forward**: rebases the agent's branch onto the base, then fast-forwards the base. This rewrites the agent's branch, so stop the agent first.
- **Merge commit**: adds a merge commit on the base. The branch is unchanged.
- **Squash into one commit**: adds one commit on the base with all the changes.

With **Remove the worktree and delete its branch afterwards** ticked, the worktree folder and its branch are removed once the land succeeds. Nothing happens until you confirm. Landing stops on the first conflict and leaves the repo as git left it, so you can resolve it in fuji. It's refused when the worktree has uncommitted changes, an operation in progress, or nothing to land. The base changes locally only; push it yourself.

**D** removes a worktree and its branch without landing, after a confirmation that says whether unlanded commits or uncommitted files would be lost. The worktree open in the current tab can't be removed.

Select several rows with **X** (or the checkboxes) to approve, label, land or remove them together.

## Triage

- **Inbox** (**I**): items with something you haven't seen. **U** marks one read or unread.
- **Ready to land**: approved items.
- **0–4** set priority (0 none, 1 urgent … 4 low). **L** edits labels.
- **/** focuses the filter. It matches title, branch and labels, and understands `label:auth`, `p:urgent` (or `priority:high`), `is:in_review`, `is:approved`, `is:needs_input`, `is:landed`, `is:unread`.
- **+** next to the filter saves the current filter as a view tab.
- **vs main** changes the base branch.
- **O** opens the worktree in a new fuji tab, **E** in your editor, **T** in a terminal.
- The command palette (⌘K or ⌘⇧P) has all of these under **Worktrees**.

## Where the data lives

Git facts (branches, diffs, conflicts) are read from git each time. Everything else (status, priority, labels, notes, comments, approvals, activity, landed records) is in `.git/fuji/board.json` in the main repo, shared by every worktree. It isn't committed or pushed. The board reloads when the file changes, so agents' reports show up within a few seconds.

## MCP server for agents

`fuji mcp` is a Model Context Protocol server over stdio. It runs inside the agent's worktree, writes to the same `board.json`, and opens no network port.

Add it to Claude Code once:

```sh
claude mcp add fuji -- fuji mcp
```

(`fuji` has to be on your PATH: Settings ▸ General ▸ Install Command Line Tools. The board's robot button copies this command.) Other MCP clients: run `fuji mcp` as a stdio server with the worktree as its working directory.

Tools:

| Tool | What it does |
|---|---|
| `board_status` | This worktree as the board shows it: ahead/behind, diff stat, conflicts with the base, review status, open comments, priority, labels |
| `report_status` | `status` = `working`, `blocked` (question in `summary`) or `ready_for_review`, plus `title` and `summary` |
| `get_review_comments` | Your line comments, with file, line, code, replies and whether they're outdated |
| `reply_to_comment` | Answer a comment, optionally marking it resolved |
| `get_diff` | The agent's committed changes against the base, optionally for one path |

Agents can't merge, rebase the base, approve, or delete worktrees or branches through it. Those stay in the app, behind a confirmation.

A line like this in the agent's instructions works well:

> When you finish, commit, then call `report_status` with `ready_for_review`. If you need a decision, call it with `blocked` and your question. Before starting again, read `get_review_comments` and reply to each one.
