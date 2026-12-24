<p align="center">
  <img src="crates/app/assets/icon/fuji.svg" width="104" height="104" alt="fuji">
</p>

<h1 align="center">fuji</h1>

<p align="center">
  <b>A native Git client for working alongside coding agents.</b><br>
  Give every agent its own worktree, watch it work, then review, stage and land what it built, in one calm window.
</p>

<p align="center">
  <a href="https://github.com/mizzion-work/fuji/releases/latest"><img alt="Latest release" src="https://img.shields.io/github/v/release/mizzion-work/fuji?label=release&color=1f3a5f"></a>
  <a href="https://github.com/mizzion-work/fuji/actions/workflows/ci.yml"><img alt="CI" src="https://github.com/mizzion-work/fuji/actions/workflows/ci.yml/badge.svg"></a>
  <img alt="macOS, Windows and Linux" src="https://img.shields.io/badge/macOS%20%C2%B7%20Windows%20%C2%B7%20Linux-native-1f3a5f">
  <a href="LICENSE"><img alt="License: Apache-2.0" src="https://img.shields.io/badge/license-Apache--2.0-1f3a5f"></a>
</p>

<p align="center">
  <a href="https://gitfuji.dev">Website</a> ·
  <a href="https://gitfuji.dev/download">Download</a> ·
  <a href="#architecture">Architecture</a> ·
  <a href="#documentation">Docs</a> ·
  <a href="README.th.md">ภาษาไทย</a>
</p>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="site/public/shots/graph-dark.webp">
  <img src="site/public/shots/graph-light.webp" alt="fuji showing a repository's commit graph, branches sidebar and commit details">
</picture>

## Contents

- [Why fuji](#why-fuji)
- [Features](#features)
- [Install](#install)
- [Architecture](#architecture)
- [Tech stack](#tech-stack)
- [Build from source](#build-from-source)
- [Guides](#guides)
- [yama, fuji in the terminal](#yama-fuji-in-the-terminal)
- [Documentation](#documentation)
- [License](#license)

## Why fuji

Running several coding agents at once leaves you with a pile of branches, worktrees and terminals. fuji puts them on
one board: start an agent in its own worktree, see what it changes while it works, answer it when it is stuck, then
review the diff line by line and land it, from the desktop, the terminal or your phone.

- **Native and fast.** Written in Rust and drawn on the GPU with [GPUI](https://github.com/zed-industries/gpui). No web view, no Electron.
- **Your git, untouched.** Every operation runs the `git` you already have, so SSH keys, credential helpers, hooks and config keep working.
- **No account.** Open a repository and start. Sign in to a forge only if you want pull requests.
- **Colour-blind safe.** Added and removed lines are blue and orange with `+` and `−` marks, never red against green, and no theme can change that.

## Features

### Agents and worktrees

| | |
|---|---|
| **Worktree board** | Every worktree with its state, diff against main, CI and last activity. Comment on lines, approve or request changes, send the review straight to the agent, compare two agents' branches, then land it with rebase, merge or squash (conflicts: resolve in Fuji or hand back to the agent). Assignees, estimates and cycles for many agents and people at once. |
| **Start agent** | Type a task, pick the agent and how many. fuji makes a branch and worktree for each and runs it in its own terminal, herdr, tmux or a command of yours. Or put GitHub or Linear issues on the board and start an agent from an issue; landing the work closes the issue. |
| **Live diff** | The agent's terminal on one side and its changes against HEAD on the other, updating as it saves, with **Follow** to track the latest edit. Select lines and comment: the agent gets it in its terminal or chat. **Land…** right from there. |
| **Agent chat** | Talk to Claude Code, Codex, Gemini CLI, OpenCode, goose, Cursor, GitHub Copilot and 29 more agents over the [Agent Client Protocol](https://agentclientprotocol.com): permission prompts, the agent's plan and tool calls, and edited files that open in the diff. |
| **MCP server** | `fuji mcp` lets agents report their status, ask questions and read your review comments. It runs over stdio, opens no port, and can't merge, rebase or delete. |
| **Agent usage** | The status bar counts running agents and their tokens; click it for each agent's tokens (input, cache, output), working time, context, last step and cost when the agent reports it. Tokens come from each agent's own session log (Claude Code, Codex, Gemini CLI) or the chat's ACP usage. An agent that works 10 minutes with nothing new in its log is marked "may be stuck" and notifies you. |
| **Close and resume** | fuji warns before you close a tab, a window or the app while agents still run, and offers to resume those sessions the next time you open it. |
| **Phone companion** | Pair a phone by QR code to get notified when an agent is blocked or ready, answer its questions, review diffs, and use its terminal while you're away. |
| **Widgets and system stats** | macOS desktop and Notification Center widgets show which agents need you, finished or work, and your board cards; a click opens that agent. CPU, GPU, memory, temperature, disk and network in the status bar, in yama's header and in a widget. |

### Everyday Git

| | |
|---|---|
| **Commit graph** | Lanes, ref chips, avatars and a glowing HEAD. Search by `author:`, `sha:`, `msg:`, `path:` or `content:`. Drag a branch onto another to merge or rebase. |
| **Precise staging** | Stage a file, a hunk or a single line. Unified or split diffs, and a **Syntax** mode powered by [difftastic](https://difftastic.wilfred.me.uk). |
| **AI commit messages** | **Generate** writes the summary and description with the agent CLI you already use (no API key). It never commits for you. |
| **Conflicts and rebase** | Take ours, theirs or both per conflict and see the result before you mark it resolved. Reorder, squash, fixup and reword commits by dragging. |
| **Undo and redo** | Commit, checkout, merge or delete by mistake? `⌘Z` puts it back. |
| **Pull requests** | List, review, comment, merge and check out pull requests on GitHub, GitLab, Bitbucket Cloud and Azure DevOps. Tick review threads and send them to a coding agent on the PR branch, one already running or a new one in its own worktree. |
| **CI** | GitHub Actions runs per branch and worktree, with the failed step's log cut down to the part that failed. **Send to Agent…** hands it to the agent on that branch. |
| **Containers** | Docker or Podman containers, images and volumes per worktree, repository or group, with logs and a shell in fuji's terminal. |
| **More** | Blame and file history, file browser and editor, built-in terminal, Git LFS, signed-commit badges (GPG, SSH, X.509), tab groups, background fetch, command palette, `git difftool` and `git mergetool`. |

### Make it yours

- **14 themes** (Fuji Light and Dark, Catppuccin, Dracula, Gruvbox, Nord, One Dark, Rosé Pine Dawn, Solarized, Tokyo Night, GitHub Light) plus your own JSON themes, reloaded on save.
- **Attached or Islands** panes, your own interface and code fonts, and an optional **Pixel style** with dithered Mt Fuji art.
- **In-app tour** of every part of the window, on a sample repository.
- **Accessible**: keyboard navigation between panes, labelled controls, screen-reader announcements, IME input (Thai included) and Reduce Motion.
- **Auto-update** on a Stable or Beta channel, checked against each release's SHA-256.
- **Private by default**: crash reports and logs stay on your computer.

<table>
  <tr>
    <td width="50%">
      <picture>
        <source media="(prefers-color-scheme: dark)" srcset="site/public/shots/board-dark.webp">
        <img src="site/public/shots/board-light.webp" alt="The worktree board">
      </picture>
      <p align="center"><sub>Worktree board</sub></p>
    </td>
    <td width="50%">
      <picture>
        <source media="(prefers-color-scheme: dark)" srcset="site/public/shots/agent-dark.webp">
        <img src="site/public/shots/agent-light.webp" alt="An agent chat beside the live diff">
      </picture>
      <p align="center"><sub>Agent chat beside the live diff</sub></p>
    </td>
  </tr>
  <tr>
    <td width="50%">
      <picture>
        <source media="(prefers-color-scheme: dark)" srcset="site/public/shots/containers-dark.webp">
        <img src="site/public/shots/containers-light.webp" alt="The Containers view">
      </picture>
      <p align="center"><sub>Containers</sub></p>
    </td>
    <td width="50%">
      <picture>
        <source media="(prefers-color-scheme: dark)" srcset="site/public/shots/pair-dark.webp">
        <img src="site/public/shots/pair-light.webp" alt="Pairing a phone in Settings ▸ Mobile">
      </picture>
      <p align="center"><sub>Pairing a phone</sub></p>
    </td>
  </tr>
</table>

## Install

Download the latest build from [Releases](https://github.com/mizzion-work/fuji/releases/latest) or [gitfuji.dev/download](https://gitfuji.dev/download).

| Platform | File | Requirements |
|---|---|---|
| macOS | `Fuji-<version>.dmg` (signed and notarized) or `-macos-arm64.zip` | Apple Silicon, macOS 12 Monterey or later |
| Windows | `Fuji-<version>-windows-x86_64-setup.exe` or `.zip` | x64, Windows 10 or 11 |
| Linux | `Fuji-<version>-linux-x86_64.AppImage`, `.deb` or `.tar.gz` | x86_64, glibc 2.35+ (Ubuntu 22.04 or newer) |

fuji needs `git` on your `PATH`. Every file except the `.dmg` has a `.sha256` next to it. Windows builds aren't
code-signed yet, so SmartScreen may warn the first time: choose **More info ▸ Run anyway**.

**Homebrew (macOS)**

```sh
brew tap mizzion-work/fuji https://github.com/mizzion-work/fuji
brew install --cask mizzion-work/fuji/fuji
```

This installs `Fuji.app` and puts the `fuji` and `yama` commands on your `PATH`. fuji updates itself, so `brew upgrade`
skips it unless you add `--greedy`. Package files for other package managers are in [packaging/](packaging/README.md).

**apt (Debian, Ubuntu)**

```sh
curl -fsSL https://gitfuji.dev/apt/fuji.gpg | sudo tee /usr/share/keyrings/fuji.gpg >/dev/null
echo "deb [arch=amd64 signed-by=/usr/share/keyrings/fuji.gpg] https://gitfuji.dev/apt stable main" | sudo tee /etc/apt/sources.list.d/fuji.list
sudo apt update && sudo apt install fuji
```

This adds fuji's signed apt repository, so `apt upgrade` keeps fuji current.

**AUR (Arch Linux):** the `fuji-bin` package is temporarily unavailable. Use the AppImage or `.tar.gz` for now.

Every download includes `yama`. **Settings ▸ General ▸ Install Command Line Tools** puts `fuji` and `yama` launchers in
`/usr/local/bin` (macOS) or `~/.local/bin` (Linux); on Windows, the installer's **Add fuji to PATH** option covers both.

## Architecture

fuji is a Cargo workspace of small crates. The desktop app and the terminal app share one Git engine that drives the
`git` CLI, so both see exactly what `git` sees. Agents reach the same worktree board through an MCP server, and the
phone app connects peer to peer over iroh.

```mermaid
flowchart LR
  subgraph fronts["Front ends"]
    app["<b>fuji</b><br/>desktop app<br/>GPUI · gpui-component"]
    yama["<b>yama</b><br/>terminal app<br/>ratatui"]
    phone["<b>Fuji for phones</b><br/>Native Shell · TSX + Rust"]
  end

  subgraph crates["Shared Rust crates"]
    core["<b>git-core</b><br/>graph · diff · staging<br/>rebase · undo · board"]
    forge["<b>forge</b><br/>GitHub · GitLab<br/>Bitbucket · Azure DevOps"]
    remote["<b>remote</b><br/>pairing · protocol<br/>iroh host / client"]
    updater["<b>updater</b><br/>GitHub Releases<br/>SHA-256 checked"]
  end

  subgraph local["On your computer"]
    git[("git CLI")]
    board[(".git/fuji/board.json")]
    agents["Agent CLIs<br/>Claude Code · Codex · Gemini"]
    docker["docker / podman"]
  end

  app --> core & forge & remote & updater
  yama --> core
  core --> git
  core --> board
  agents -->|"MCP over stdio<br/>fuji mcp · yama mcp"| board
  app -->|"ACP chat · PTY terminal"| agents
  app -->|CLI| docker
  phone <-->|"QUIC · end-to-end encrypted"| remote
  remote -.->|"content-free ping"| relay["push relay<br/>Cloudflare Worker"]
  relay -.->|"APNs / FCM"| phone

  classDef front fill:#1f3a5f,stroke:#1f3a5f,color:#ffffff
  classDef crate fill:#eef3f9,stroke:#5b7fa8,color:#13263d
  classDef ext fill:#fff4e6,stroke:#d9822b,color:#3b2410
  class app,yama,phone front
  class core,forge,remote,updater crate
  class git,board,agents,docker,relay ext
```

| Path | What it is |
|---|---|
| [`crates/app`](crates/app) | The desktop app (binary `fuji`): window, panes, terminal, agent chat, board, containers, settings. See [docs/app-architecture.md](docs/app-architecture.md). |
| [`crates/git-core`](crates/git-core) | The Git engine over the `git` CLI: refs, log, graph, status, diff, line-level staging, commit, branch, merge, interactive rebase, conflicts, stash, remotes, worktrees, undo and redo, askpass, signatures, LFS, and the worktree board with its MCP server. |
| [`crates/forge`](crates/forge) | Pull request clients for GitHub, GitLab, Bitbucket Cloud and Azure DevOps. |
| [`crates/remote`](crates/remote) | Phone access: pairing codes, the length-prefixed JSON protocol and the iroh connection (desktop host and phone client). |
| [`crates/updater`](crates/updater) | Update checks and installs from GitHub Releases, on the Stable and Beta channels. |
| [`crates/yama`](crates/yama) | The terminal app (binary `yama`), with the same engine and board. |
| [`mobile/`](mobile) | The phone app (Native Shell), its Rust link module `ext/fuji-link`, and the push relay in `push-relay/`. |
| [`site/`](site) | The website at [gitfuji.dev](https://gitfuji.dev). |
| [`packaging/`](packaging/README.md), [`Casks/`](Casks) | Homebrew cask, winget manifest and AUR package. |

## Tech stack

| Area | Built with |
|---|---|
| Language | [Rust](https://www.rust-lang.org) (2024 edition, latest stable) |
| Desktop UI | [GPUI](https://github.com/zed-industries/gpui) 0.3 and [gpui-component](https://github.com/longbridge/gpui-kit) 1.0 (through gpui-kit), drawn with Metal on macOS, Vulkan on Linux (X11 and Wayland) and DirectX on Windows |
| Git | The system `git` CLI (no libgit2), Git LFS, [difftastic](https://difftastic.wilfred.me.uk) for Syntax diffs, [similar](https://crates.io/crates/similar) for in-app diffs |
| Editor and terminal | [syntect](https://crates.io/crates/syntect) highlighting, [alacritty_terminal](https://crates.io/crates/alacritty_terminal) and [portable-pty](https://crates.io/crates/portable-pty) |
| Agents | [Agent Client Protocol](https://agentclientprotocol.com) for chat, a [Model Context Protocol](https://modelcontextprotocol.io) server over stdio for the board |
| Forges | REST clients on [ureq](https://crates.io/crates/ureq); tokens kept in the OS keychain via [keyring](https://crates.io/crates/keyring) |
| Phone link | [iroh](https://iroh.computer) 1.7 (QUIC, end-to-end encrypted, peer to peer) on [tokio](https://tokio.rs) |
| Phone app | [Native Shell](https://nsh.dev) 0.10 (TSX screens on native views) with a Rust module; QR codes read with rxing and rqrr |
| Push relay | [Cloudflare Workers](https://workers.cloudflare.com), forwarding content-free pings to APNs and FCM |
| Terminal app | [ratatui](https://ratatui.rs) 0.30 |
| Website | [Vite](https://vite.dev), [React](https://react.dev) 19 and [Tailwind CSS](https://tailwindcss.com) v4, prerendered to static HTML on [Cloudflare Pages](https://pages.cloudflare.com) |
| Releases | GitHub Actions; signed and notarized `.dmg`, AppImage, `.deb`, `.tar.gz`, and an Inno Setup installer for Windows |

## Build from source

```sh
git clone https://github.com/mizzion-work/fuji
cd fuji
rustup update stable          # GPUI tracks the latest stable Rust
cargo run -p fuji -- ~/path/to/repo
```

<details>
<summary><b>macOS (Apple Silicon)</b></summary>

The build needs full Xcode (not only the Command Line Tools) for `xcrun metal`:

```sh
sudo xcode-select -s /Applications/Xcode.app
xcrun -sdk macosx metal --version     # if this errors: xcodebuild -downloadComponent MetalToolchain
cargo run -p fuji -- ~/path/to/repo
```

Without full Xcode, compile shaders at startup instead: `cargo run -p fuji --features runtime_shaders -- ~/path/to/repo`.

To build a real `Fuji.app` you can drag into /Applications:

```sh
sh tools/bundle.sh            # or: sh tools/bundle.sh --features runtime_shaders
open target/release/Fuji.app
```

</details>

<details>
<summary><b>Linux</b></summary>

```sh
# Debian / Ubuntu
sudo apt install pkg-config libssl-dev libfontconfig1-dev libfreetype6-dev \
  libxkbcommon-dev libxkbcommon-x11-dev libxcb1-dev libx11-xcb-dev libxcb-xkb-dev \
  libwayland-dev libvulkan-dev libdbus-1-dev libzstd-dev
# Fedora: pkgconf openssl-devel fontconfig-devel libxkbcommon-x11-devel libxcb-devel
#         wayland-devel vulkan-loader-devel dbus-devel libzstd-devel
cargo run -p fuji -- ~/path/to/repo
```

Needs a Vulkan driver (Mesa is fine) and runs on X11 and Wayland. Tokens are kept in the Secret Service (GNOME Keyring or
KWallet). The menu is a bar inside the window, and shortcuts use Ctrl instead of ⌘.

</details>

<details>
<summary><b>Windows</b></summary>

Install Rust (MSVC toolchain with the Visual Studio Build Tools) and Git for Windows, then:

```powershell
rustup update stable
cargo run -p fuji -- C:\path\to\repo
```

The built-in terminal uses PowerShell 7 (`pwsh`) when it is installed, otherwise Windows PowerShell; set `SHELL` to use
another shell. Shortcuts use Ctrl instead of ⌘, and terminal shortcuts use Ctrl+Shift (Ctrl+Shift+C/V, Ctrl+Shift+T),
because Ctrl+letter belongs to the shell.

</details>

**Tests**

```sh
cargo test -p git-core
cargo test -p yama
cargo test -p fuji
cargo test -p fuji --features ui-tests --test ui   # opens real windows and presses the controls
```

Cutting a release for all three platforms is described in [docs/releasing.md](docs/releasing.md). The app icon's
source is `crates/app/assets/icon/fuji.svg`; `sh tools/make-icon.sh` (needs `cargo install resvg`) regenerates the
`.icns` and PNG.

## Guides

### Worktree board and agents

Open **Worktrees** from the toolbar (`⌘⌥4`, Ctrl+Alt+4 on Linux and Windows). Enter opens a worktree's diff to comment
on lines, **A** and **R** approve or request changes, and **M** lands the branch (rebase, merge or squash) and removes
the worktree and branch after you confirm. **Start agent** (**N**) creates a branch and worktree per agent and connects
it to the board. **Clean up…** lists worktrees that are merged, idle for a week or large on disk, and removes the ones
you tick together with their branches, after warning about uncommitted changes, unpushed commits and agents still
running there.

Agents you start yourself can join the board through fuji's MCP server:

```sh
claude mcp add fuji -- fuji mcp
```

Keys, search syntax and the full tool list are in [docs/worktree-board.md](docs/worktree-board.md).

### Live diff and agent chat

`⌘⇧D` (Ctrl+Shift+D) splits the window into the terminal and a live diff of that worktree against HEAD, new files
included. Files changed in the last few seconds are marked, and **Follow** scrolls to the latest change until you pick
a file yourself.

`⌘⇧J` (Ctrl+Shift+J) swaps the terminal for a chat with the agent. Pick it from the ▾ menu: every agent in the
[ACP registry](https://agentclientprotocol.com/registry) that Fuji can start with one command is there. Agents on npm
or PyPI start through `npx` (Node.js) or `uvx` (uv); OpenCode, goose, Cursor, Kiro CLI, Devin, Amp and the others
need their own CLI on PATH. Add more under `chat_agents` in `terminal.json`. Sign in to each agent in its own CLI first.

### AI commit messages

**Generate** in the commit box runs your agent CLI headless (`claude -p`, `codex exec` or `gemini -p`) with the staged
changes and writes the summary and description. It uses the CLI's own sign-in, never commits, can be cancelled, and
**Restore mine** brings back what you had typed. Pick the agent from the ▾ menu or set `commit_agents` in `terminal.json`.

### Syntax diffs

The **Syntax** diff mode uses [difftastic](https://difftastic.wilfred.me.uk), which you install separately:
`brew install difftastic` on macOS, `cargo install difftastic` or your package manager on Linux and Windows. Set
`FUJI_DIFFT` to use a copy that isn't on your `PATH`.

### Containers

**Containers** (`⌘⌥5`) shows the containers, images and volumes that belong to this worktree, this repository, this
tab's group, or everything. It uses the `docker` CLI, so it works with Docker Desktop, OrbStack, Colima and Rancher
Desktop, or `podman`. A container belongs to a worktree when Compose started it there, it is a Dev Container of it, or
it mounts a folder inside it; anything else can be linked by hand. Removing always asks first. Details:
[docs/containers.md](docs/containers.md).

### CI

**CI** (`⌘⌥6`) lists GitHub Actions runs for the branches in your worktrees and other recently run branches. Pick a
run to see its jobs and steps; a failed job opens on its failed step's log, cut to the command, the errors and the
end. **Send to Agent…** hands that part to an agent running in the branch's worktree (terminal or chat) or starts a new
one there. It uses the token you signed in with under Pull Requests, which needs read access to Actions. The worktree
board's CI marks and a pull request's failing Checks chip open it too.

### Fuji on your phone

The companion app in [`mobile/`](mobile) shows your Worktrees boards while you're away: notifications when an agent is
blocked or ready for review, an inbox of every agent's worktree, answers to blocked agents (they read them with the MCP
tool `get_answers`), and diff review with line comments, Approve and Request changes. Landing stays on the computer.

Turn on **Settings ▸ Mobile ▸ Phone access**, click **Pair a Phone**, and scan the QR code or paste the code. fuji and
the phone talk directly over iroh, end-to-end encrypted, with no account. The app is a preview: build it from `mobile/`;
it isn't in the app stores yet.

**Settings ▸ Mobile ▸ Terminal** also lets a paired phone open shells on the computer and type into the terminals open in
fuji. It is off by default, because anyone holding the phone can then run any command as you. Details and status: [docs/mobile.md](docs/mobile.md).

### git difftool and mergetool

```sh
fuji setup              # configure ~/.gitconfig (--local for this repo, --dry-run to preview)
git difftool            # each file's diff in a fuji window (-d for the whole folder)
git mergetool           # the conflict view; Mark Resolved saves and moves on
fuji uninstall          # restore the previous diff.tool and merge.tool
```

`fuji setup` records the path of the running binary, so run it again if you move the app. Closing the window without
**Mark Resolved** exits with 1, so git treats the file as unresolved. Over SSH with no display, difftool prints the
diff in the terminal.

### Themes

Pick a light and a dark theme in **Settings ▸ General**. Custom themes are JSON files in the themes folder
(**Settings ▸ General ▸ Reveal Themes Folder**: `~/Library/Application Support/fuji/themes/` on macOS,
`~/.config/fuji/themes/` on Linux, `%APPDATA%\fuji\themes\` on Windows), in the format of
[`crates/app/assets/fuji-theme.json`](crates/app/assets/fuji-theme.json). They reload when you save, and a file that
fails to parse shows its error in Settings. To start from a built-in theme, copy it from
[`crates/app/assets/themes/`](crates/app/assets/themes) and rename the themes inside. Git state colours stay fuji's
own in every theme. Palette credits are in [NOTICE.md](crates/app/assets/themes/NOTICE.md).

### Crash reports

A panic writes `crash-<time>.log` (message, backtrace, version, OS) to the `logs` folder beside the themes folder,
and other errors go to `errors.log` with tokens hidden. After an abnormal exit, the next launch shows the report with
**Open Logs Folder** and **Copy Report**. Nothing is sent anywhere.

## yama, fuji in the terminal

yama (やま, “mountain”) uses the same `git-core` engine without GPUI, for SSH sessions and quick checks.

```sh
yama ~/path/to/repo
cargo install --path crates/yama   # or build it yourself
```

Tabs: `1` Log, `2` Status (stage files, hunks or lines; commit and amend), `3` Branches, `4` Stash, `5` Worktrees,
`6` Board. `f` / `p` / `P` fetch, pull and push, `z` / `Z` undo and redo, `?` lists every key. State shows as letters
and symbols (`M A D ?`, `+ -`, `↑↓`), not colour alone, and `NO_COLOR=1` turns colour off.

yama follows fuji's theme by default; `T` picks another with a live preview, and `--theme Nord` sets one for a single
run. The header shows CPU, GPU, memory, temperature, disk and network as room allows; `--no-stats` hides them. Up to
1.2 it was called `fuji-tui`.

## Documentation

| Document | Covers |
|---|---|
| [docs/worktree-board.md](docs/worktree-board.md) | The board, Start agent, keys and MCP tools |
| [docs/mobile.md](docs/mobile.md) | Phone access, pairing and push notifications |
| [docs/containers.md](docs/containers.md) | The Containers view and how containers are linked |
| [docs/widgets.md](docs/widgets.md) | System stats, what each OS gives, and the macOS widgets |
| [docs/app-architecture.md](docs/app-architecture.md) | How the desktop app is put together |
| [docs/releasing.md](docs/releasing.md) | Cutting a release and the secrets it needs |

## License

fuji is licensed under the [Apache License 2.0](LICENSE). Bundled theme palettes keep their authors' MIT licences,
listed in [NOTICE.md](crates/app/assets/themes/NOTICE.md).
