# Worktree board

The board is for working with AI agents that each run in their own git worktree (for example with herdr). It shows every worktree of the repo on one page, lets you read each agent's diff against your base branch, leave line comments the agent can read, and land the work into the base with one action.

Open it with the **Worktrees** button in the toolbar (the stacked layers icon), **⌘⌥4** (Ctrl+Alt+4 on Linux and Windows), or **Show Worktrees** in the command palette.

## Start agents

**Start agent** (the button at the top of the board, **N**, or **Worktrees: Start Agent…** in the command palette) gives a task to one or more agents in one step:

1. Type the task. It becomes the agent's first prompt, and its first line is the row's title.
2. Pick the agent: the profiles from Settings ▸ Terminal (Claude Code and Codex by default; add your own there).
3. Pick how many (1 to 8). Each agent gets the same task in its own branch and worktree (`agent/fix-login-1`, `agent/fix-login-2`, …), so you can compare their work and land the best one.
4. Check the branch (empty: `agent/` plus the task in a few words) and the base it starts from (the board's base).
5. Pick where it runs:
   - **fuji terminal**: a tab in the window's terminal panel.
   - **herdr**: a new herdr workspace per agent, labelled with the agent's name (`herdr workspace create --cwd … --label …`, then `herdr pane run`). herdr has to be running.
   - **tmux**: a new window when fuji runs inside tmux, otherwise a detached session named after the agent (`tmux attach -t <name>`).
   - **custom command**: any command line, with `{path}`, `{branch}`, `{name}` and `{command}` filled in (quoted), for example `wezterm cli spawn --cwd {path} -- sh -c {command}`.

   fuji remembers the choice. Until you pick one, herdr is offered when it's installed.

Nothing is created until you press **Start**, and nothing is created at all when a branch name or folder is already taken. Each worktree goes next to the repository (`<repo>-<branch>`), the same place **New Agent…** uses.

The new rows show up **In progress** before the first commit, assigned to the agent (`claude-fix-login-1`, a square avatar), in the running cycle, with "Started … in herdr" in the activity log.

**MCP is connected for you** (untick **Connect fuji's MCP server** to leave it out). Claude Code gets `--mcp-config` with a file in `.git/fuji/agents/` and a short note in its system prompt that asks it to report on the board; Codex gets `-c mcp_servers.fuji…`. Nothing is written into the worktree, so it stays clean for landing. The server knows the agent's name (`FUJI_AGENT`), so reports land on the right row without the agent naming itself. Other agents start with the task as their prompt only when their profile's command has `{prompt}` in it (for example `aider --message {prompt}`); connect their MCP yourself.

The preview at the bottom of the dialog shows the folder and the exact command line before you start.

## Issues from GitHub and Linear

**Issues** (the button at the top of the board, or **Worktrees: Add GitHub / Linear Issues…** in the command palette) puts open issues on the board as cards, in their own **Issues** group:

- **GitHub**: open issues of the repository's GitHub remote (github.com or Enterprise), with the same sign-in as the Pull Requests pane. Pull requests are left out. The search box takes GitHub search words (`label:bug`, `milestone:v2`).
- **Linear**: paste a personal API key (Linear ▸ Settings ▸ Security & access ▸ Personal API keys) once; it's kept in the system's secret store like forge tokens, and `LINEAR_API_KEY` in the environment works too. Issues that are done or cancelled are left out; `ENG-123` in the search box finds that issue, other words match titles.

**Assigned to me** (on by default) lists only your issues. Click issues to pick them, then **Add to board**. An issue already on the board, as a card or as the work of a worktree, can't be added twice.

A card shows the issue's title, labels and (Linear) priority. Its panel shows the description and three buttons:

- **Start agent** (**Enter**) opens Start agent with the issue as the task (title, description and link) and the branch Linear suggests, or `issue-12-…` for GitHub. Change anything before **Start**. Once the agent starts, the card leaves the board and the worktree remembers the issue (its row's panel links to it), with the issue's priority and labels.
- **Open on GitHub / Linear** (**O**).
- **Remove card** (**D**) takes the card off the board; the issue stays open.

When that worktree lands, the land dialog has **Close #12 on GitHub after landing** (or the Linear issue), ticked. The issue is closed as completed (GitHub) or moved to the team's first Done state (Linear) right after the land succeeds; the base still changes locally only, so push it yourself. A failed close says why and leaves the issue open. Untick it to keep the issue open. yama shows neither issue cards nor this step yet: landing from yama records the issue but doesn't close it.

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

Each row also shows priority (bars, `!` for urgent), the estimate in points, who it's assigned to (a round avatar for a person, a square one for an agent), up to two labels, the branch, `⚠ n` files that would conflict with the base, `✎ n` uncommitted files, open comments, CI (`✓` passed, `✕` failed, `●` running, from GitHub checks once the branch is pushed; hover for the name), `+added −removed`, `↑ahead ↓behind`, the age of the last commit or report, and a dot when there's something you haven't seen. States use glyphs and letters, not only colour.

When an agent in one of Fuji's terminal tabs or in the agent chat works in a row's worktree, the row (and its card) also shows `? needs you` while it asks a question or for a permission, and `✓ done` after its turn ends until you look. Click it to go to that agent.

### Agent notifications

Fuji notifies when an agent asks for something or finishes its turn and you aren't looking at it: Claude Code with Fuji's hooks, Codex and other tools that send terminal notifications (`OSC 9` / `OSC 777`), and every agent in the agent chat (a permission request, or the end of a turn). It's a toast in the window and, while Fuji is in the background, a system notification (Notification Center on macOS, the desktop's notification daemon on Linux, a toast on Windows). Clicking either one brings Fuji forward on that repository and shows the agent: its terminal tab, or the chat. The repository's tab shows `?` or `✓` too.

**Settings ▸ Terminal ▸ Notifications** turns each kind on or off (an agent needs you, an agent finished), and **Also on your phone** sends them to paired phones over the phone link ([mobile.md](mobile.md)). On macOS, system notifications need Fuji.app (the first one asks for permission); `cargo run` falls back to `osascript`, which can't be clicked through.

### Agent usage and stuck agents

While agents run, the status bar shows how many and the tokens they used (`◐ 3 agents · 1.2M tok · ⚠ 1 may be stuck`). Click it for every agent of every open repository: what it does and for how long, its working time out of its running time, tokens split into new input, cache and output with the number of model requests, the model, how full its context is, the step it's on (`running Bash: cargo test`) and, in the agent chat, the cost when the agent reports one. Click an agent to go to it. The terminal's **Agents** overview has the same time and tokens per tab.

Where the numbers come from:

| Agent | Tokens | Working or not |
|---|---|---|
| Claude Code | its session log `~/.claude/projects/<folder>/<session>.jsonl` (`$CLAUDE_CONFIG_DIR`), found from Fuji's hooks or by folder | Fuji's hooks (prompt, each tool step, turn end); typed into a shell: whether it draws |
| Codex | its rollout `~/.codex/sessions/…/rollout-…jsonl` (`$CODEX_HOME`), the newest one of its folder since it started | whether it draws (its spinner), its notifications |
| Gemini CLI | its chat log `~/.gemini/tmp/<project>/chats/` | whether it draws |
| Agent chat (ACP) | the agent's `usage_update` (context, cost) and the session log above for Claude Code, Codex and Gemini CLI | the turn, and permission requests |
| Other agents | unknown: Fuji says so | whether it draws |

Fuji only reads these files. A log matched by folder (an agent typed into a shell, two agents in one folder) can belong to the wrong one; the popover says how each log was matched. Cost is shown only when the agent reports it; Fuji keeps no price list.

An agent **may be stuck** when it has been working for **Settings ▸ Terminal ▸ Stuck after** (default 10 minutes, or Never) with nothing new in its session log, its hooks or, in the chat, its updates. It's marked in the status bar, the popover and the Agents overview, and notifies once (**An agent may be stuck**). A long build or test run looks the same, so the step it's on is shown with it. Without a log or hooks to watch, Fuji can't tell and says so instead of guessing.

**V** switches between the list and columns (one column per state). **Space** or a click opens the side panel with the agent's last report, properties, notes, commits and the activity log.

## Plan: assignees, estimates and cycles

The board assumes many agents and people working at once, so each worktree can be owned, sized and planned like an issue.

- **Assignee**: **W** (or **Assign…** in the panel) assigns a worktree to a person or an agent; type `me` for yourself (your git `user.name`) or leave it empty to unassign. An agent that reports through the MCP server with its `agent` name is added as a member and takes unassigned work it reports on. **My work** shows what's assigned to you.
- **Estimate**: **P** steps through 1, 2, 3, 5 and 8 points and back to none. Group and column headers add up the points.
- **Cycle**: a time box like a sprint (7 days unless you choose otherwise). **Y** puts the worktree in the running cycle or takes it out; with no cycle running it starts one. The bar right of the tabs shows the cycle's dates, days left and how many points (or items, when nothing is estimated) have landed, with buttons to plan the next cycle and to end this one. When a cycle ends, its unfinished work moves to the running cycle by itself. The tab named after the running cycle (like **Cycle 3**) shows only its work; work an agent reports on joins it.

All three show in the side panel, can be set for several selected rows at once, and are kept on landed records, so a cycle's progress counts what landed in it.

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

### Clean up

**Clean up…** in the board's header (palette: *Worktrees: Clean Up Merged and Stale…*) lists every linked worktree, those worth removing first:

- **Merged into main**: every commit of the branch is on the base. **No commits**: nothing was ever committed on it.
- **Remote branch deleted**: it tracked a remote branch that's gone, often a pull request merged and deleted on the forge.
- **Idle 12d**: no commit, checkout or edited file for 7 days or more.
- **▲ 1.4 GB**: the folder takes 1 GB or more on disk (sizes fill in while the dialog is open).
- **Folder missing**: the folder was deleted outside git; removing it clears git's record.

Under each one, `⚠` lines say what removing it would lose or disturb: uncommitted changes, commits that are neither on the base nor on any remote, a lock (lifted when you remove it), agents, Run commands or an agent chat still running there in any fuji tab, and the worktree being open in another tab. Merged, missing or long-idle unused worktrees that lose nothing and run nothing come ticked. **Remove N…** shows the full list once more, then removes each worktree and deletes its local branch (remote branches stay). A branch that got new commits after the list was shown, or a worktree with changes that weren't shown, is left alone and reported.

## Triage

- **Inbox** (**I**): items with something you haven't seen. **U** marks one read or unread.
- **Ready to land**: approved items.
- **My work**: assigned to you. The running cycle's tab: work planned in it.
- **0–4** set priority (0 none, 1 urgent … 4 low). **L** edits labels.
- **/** focuses the filter. It matches title, branch and labels, and understands `label:auth`, `p:urgent` (or `priority:high`), `is:in_review`, `is:approved`, `is:needs_input`, `is:landed`, `is:unread`, `@ada` or `assignee:ada` (also `assignee:me`, `assignee:none`), `cycle:current`, `cycle:next`, `cycle:none` or a cycle number.
- **+** next to the filter saves the current filter, search words included, as a view tab.
- **vs main** changes the base branch.
- **O** opens the worktree in a new fuji tab, **E** in your editor, **T** in a terminal.
- The command palette (⌘K or ⌘⇧P) has all of these under **Worktrees**.

## In the terminal

yama (fuji in the terminal, called fuji-tui up to 1.2) has the same board on tab **6**, reading and writing the same `board.json`, so the app, the terminal and the agents all see the same state. Keys:

| Key | |
|---|---|
| `n` | Start agents: task, agent, how many, branch, then herdr, tmux or a custom command (yama has no terminal panel), and a last look before anything is created |
| `enter` | Read the diff (marks the worktree read); `tab` / `esc` move between list and diff |
| `a` `r` | Approve · request changes (again clears) |
| `R` | Copy the open comments for the agent (OSC 52) |
| `m` | Land: pick rebase, merge or squash, then land and remove the worktree and branch, or land and keep it. `esc` cancels; nothing changes before that last choice |
| `d` | Remove the worktree and its branch, after a confirmation |
| `w` `W` | Assign to someone · assign to me (again unassigns) |
| `e` | Estimate: 1, 2, 3, 5, 8 points, then none |
| `y` `Y` | In or out of the running cycle · start, plan or end a cycle |
| `!` | Priority |
| `u` | Mark read or unread |
| `v` `/` | View (all, inbox, ready to land, my work, current cycle, saved views) · search with the words above |
| `o` `B` | Open that worktree in yama · change the base branch |

The line above the list shows the running cycle and its progress. Agents started from yama connect to `yama mcp`, the same server as `fuji mcp`. Line comments are written in the app; the terminal shows how many are open.

## Where the data lives

Git facts (branches, diffs, conflicts) are read from git each time. Everything else (status, priority, labels, estimates, assignees, cycles, notes, comments, approvals, activity, landed records, issue cards) is in `.git/fuji/board.json` in the main repo, shared by every worktree. Start agent keeps each agent's MCP config in `.git/fuji/agents/`. It isn't committed or pushed. The board reloads when the file changes, so agents' reports show up within a few seconds. Writes take a lock, so several agents and people can change it at the same time.

That file belongs to one clone: people on other machines see their own board, not yours. Assignees and cycles are shared by everyone and every agent working in the same clone.

## MCP server for agents

`fuji mcp` is a Model Context Protocol server over stdio. It runs inside the agent's worktree, writes to the same `board.json`, and opens no network port.

Start agent connects it by itself. For an agent you started another way, add it to Claude Code once:

```sh
claude mcp add fuji -- fuji mcp
```

(`fuji` has to be on your PATH: Settings ▸ General ▸ Install Command Line Tools. The board's robot button copies this command.) Other MCP clients: run `fuji mcp` as a stdio server with the worktree as its working directory.

Tools:

| Tool | What it does |
|---|---|
| `board_status` | This worktree as the board shows it: ahead/behind, diff stat, conflicts with the base, review status, open comments, priority, labels, assignee, estimate, cycle |
| `report_status` | `status` = `working`, `blocked` (question in `summary`) or `ready_for_review`, plus `title`, `summary` and the agent's `agent` name. The first agent to report on an unassigned worktree becomes its assignee, and the worktree joins the running cycle |
| `get_review_comments` | Your line comments, with file, line, code, replies and whether they're outdated |
| `reply_to_comment` | Answer a comment, optionally marking it resolved |
| `get_diff` | The agent's committed changes against the base, optionally for one path |
| `get_answers` | Your answers to the agent's `blocked` question, newest last, and whether the question is still open. You answer from the phone app ([docs/mobile.md](mobile.md)) |

Agents can't merge, rebase the base, approve, or delete worktrees or branches through it. Those stay in the app and yama, behind a confirmation.

A line like this in the agent's instructions works well:

> Call `report_status` with your name as `agent`. When you finish, commit, then call `report_status` with `ready_for_review`. If you need a decision, call it with `blocked` and your question, then check `get_answers` until it has my answer. Before starting again, read `get_review_comments` and reply to each one.
