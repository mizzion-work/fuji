**English** | [ไทย](README.th.md)

# fuji

A Git client for macOS, Linux and Windows, written in Rust + [GPUI](https://github.com/zed-industries/gpui), focused on reviewing and merging worktrees that agents have worked on.

See scope and architecture in [docs/v0-scope.md](docs/v0-scope.md)

Website: [gitfuji.dev](https://gitfuji.dev)

## Download

Get the latest build from [Releases](https://github.com/mizzion-work/fuji/releases/latest):

| Platform | File | Needs |
|---|---|---|
| macOS | `Fuji-<version>.dmg` (signed and notarized) or `-macos-arm64.zip` | Apple Silicon, macOS 12+ |
| Windows | `Fuji-<version>-windows-x86_64-setup.exe` or `.zip` | x64, Windows 10 or 11 |
| Linux | `Fuji-<version>-linux-x86_64.AppImage`, `.deb` or `.tar.gz` | x86_64, glibc 2.35+ (Ubuntu 22.04 or newer) |

Every file except the `.dmg` has a `.sha256` next to it. Windows builds aren't code-signed yet, so SmartScreen may
warn the first time: choose More info ▸ Run anyway. fuji needs `git` on your PATH. Install notes for each platform
are on the website's download page (`site/`).

### Homebrew (macOS)

```sh
brew tap mizzion-work/fuji https://github.com/mizzion-work/fuji
brew install --cask mizzion-work/fuji/fuji
```

This installs `Fuji.app` and puts the `fuji` and `yama` commands on your PATH (`fuji-tui` in place of `yama` up to 1.2). Fuji updates itself, so
`brew upgrade` skips it unless you add `--greedy`. Package files for other package managers are in
[packaging/](packaging/README.md).

To build it yourself, clone the repo first:

```sh
git clone https://github.com/mizzion-work/fuji
cd fuji
```

## Build on Mac (Apple Silicon)

```sh
# 1. Latest stable Rust (GPUI has no MSRV)
rustup update stable

# 2. Full Xcode (not just the Command Line Tools), because the build needs `xcrun metal`
xcode-select -p          # should point to /Applications/Xcode.app/...
sudo xcode-select -s /Applications/Xcode.app
xcrun -sdk macosx metal --version   # if this errors, install the Metal toolchain:
xcodebuild -downloadComponent MetalToolchain

# 3. Run it against any repo
cargo run -p fuji -- ~/path/to/repo
```

If you don't want to install full Xcode: `cargo run -p fuji --features runtime_shaders -- ~/path/to/repo` (compiles shaders when the app starts instead)

## Build on Linux

```sh
# Debian / Ubuntu (Fedora: pkgconf openssl-devel fontconfig-devel libxkbcommon-x11-devel
#   libxcb-devel wayland-devel vulkan-loader-devel dbus-devel libzstd-devel)
sudo apt install pkg-config libssl-dev libfontconfig1-dev libfreetype6-dev \
  libxkbcommon-dev libxkbcommon-x11-dev libxcb1-dev libx11-xcb-dev libxcb-xkb-dev \
  libwayland-dev libvulkan-dev libdbus-1-dev libzstd-dev
rustup update stable
cargo run -p fuji -- ~/path/to/repo
```

Needs a Vulkan driver (Mesa is fine). Runs on both X11 and Wayland. The GitHub token is stored in the Secret Service
(GNOME Keyring / KWallet). The menu sits in a bar at the top of the window instead of the system menu bar, and shortcuts use Ctrl instead of ⌘.

## Build on Windows

Install Rust (MSVC toolchain + Visual Studio Build Tools) and Git for Windows, then:

```powershell
rustup update stable
cargo run -p fuji -- C:\path\to\repo
```

The in-app terminal uses PowerShell 7 (`pwsh`) if it is installed, otherwise Windows PowerShell. Set `SHELL` to the path of another shell to use that instead.
Shortcuts use Ctrl instead of ⌘. Shortcuts in the in-app terminal use Ctrl+Shift (Ctrl+Shift+C/V copy/paste, Ctrl+Shift+T new tab),
because Ctrl+letter belongs to the shell.

How to cut a release for all 3 OSes: see [docs/releasing.md](docs/releasing.md)

### App icon and Fuji.app

`cargo run` sets the Dock icon itself at launch. If you want a real app (one you can drag into /Applications):

```sh
sh tools/bundle.sh            # or sh tools/bundle.sh --features runtime_shaders
open target/release/Fuji.app
```

Fuji updates itself from GitHub Releases (Stable/Beta channel in Settings ▸ General). No GitHub sign-in is needed; if Fuji already has a GitHub token, the check uses it for GitHub's higher rate limit. How to cut a release and which secrets to set: see [docs/releasing.md](docs/releasing.md)

The source icon is `crates/app/assets/icon/fuji.svg`. After editing it, run `sh tools/make-icon.sh` (needs `cargo install resvg`) to regenerate `Fuji.icns` and `fuji-1024.png`.

Shortcuts: ⌘O open repo, ⌘R refresh, ⌘Q quit (Linux/Windows: Ctrl+O, Ctrl+R, Ctrl+Q)

The **Syntax** diff mode (diff by language syntax) uses [difftastic](https://difftastic.wilfred.me.uk), which you install separately: `brew install difftastic` (Linux/Windows: `cargo install difftastic` or your package manager) (or point to it yourself with the `FUJI_DIFFT` env var)

### Worktree board and agents

If you run AI agents in their own git worktrees, the **Worktrees** view (toolbar, ⌘⌥4) lists every worktree with its state, diff against main, CI and last activity. Enter opens the diff to comment on lines, **A**/**R** approve or request changes, and **M** lands the branch (rebase, merge or squash) and removes the worktree and branch, after you confirm. **Start agent** (**N**) covers the start too: type a task, pick the agent and how many, and fuji creates a branch and worktree for each, runs the agent there in its terminal, herdr, tmux or a command of yours, and connects it to the board. For many agents and people at once, each worktree can have an assignee, an estimate in points and a cycle (a time box like a sprint) with its progress, and the same board is tab `6` in yama. Agents report their status and read your comments through fuji's MCP server (Start agent connects it; for agents you start yourself):

```sh
claude mcp add fuji -- fuji mcp
```

The server runs over stdio with no network port, and agents can't merge, rebase or delete anything through it. Keys, search syntax and the tool list: [docs/worktree-board.md](docs/worktree-board.md).

To watch an agent work, press ⌘⇧D (Ctrl+Shift+D on Linux and Windows), click **Live diff** in the terminal header, or select a worktree on the board and click **Live diff**. The window splits into the terminal on one side and a diff of that worktree against HEAD on the other, new files included. The diff updates as the agent saves files, files changed in the last few seconds are marked, and **Follow** scrolls to the latest change until you pick a file yourself.

To talk to an agent instead of typing into its terminal, press ⌘⇧J (Ctrl+Shift+J on Linux and Windows) or click **Chat** in the terminal header. The chat takes the terminal's place beside the live diff and talks to the agent over the [Agent Client Protocol](https://agentclientprotocol.com): Claude Code and Codex (through their ACP adapters, which need Node.js for `npx`) and Gemini CLI are built in, and more go in `chat_agents` in `terminal.json`. The agent asks before it edits a file or runs a command, its plan and tool calls show as it works, and a click on a file it edited opens that file in the diff. Sign in to the agent in its own CLI first.

### Containers

The **Containers** view (toolbar, ⌘⌥5) shows the Docker containers, images and volumes that belong to this worktree, this repository (all its worktrees), this tab's group, or everything, with start, stop, restart, pause, logs and a shell in Fuji's terminal, links to published ports, and remove (always after you confirm). It uses the `docker` command, so it works with Docker Desktop, OrbStack, Colima and Rancher Desktop (whichever `docker context` points at), or `podman`. A container belongs to a worktree when Compose started it there, it is a Dev Container of it, or it mounts a folder inside it (`-v $PWD:/app`); anything else can be linked by hand from the **All** scope. Fuji remembers these links in `containers.json` in its config folder, so a container keeps its repository after a restart, a removed Compose service shows with **Compose Up**, and **Start on open** starts a worktree's stopped containers when its tab opens. Details: [docs/containers.md](docs/containers.md)

### Fuji on your phone

A companion app for iOS and Android ([`mobile/`](mobile)) shows the Worktrees boards while you're away: a notification when an agent is blocked or ready for review, an inbox of every agent's worktree, answering a blocked agent's question (the agent reads it with the MCP tool `get_answers`), and diff review with line comments, Approve and Request changes. It has the same themes as the desktop app. Landing stays on the computer. Turn on **Settings ▸ Mobile ▸ Phone access**, click **Pair a Phone** and scan the QR code. Fuji and the phone connect peer to peer over [iroh](https://iroh.computer), end-to-end encrypted, with no account; Fuji can keep the computer awake while agents work. The app isn't in the App Store or Play Store yet: build it from `mobile/`. Details, push notifications and what's been tested: [docs/mobile.md](docs/mobile.md).

### Use as git difftool / mergetool

```sh
fuji setup              # configure in ~/.gitconfig (--local = this repo, --dry-run = show the commands first)
git difftool            # open each file's diff in a Fuji window (git difftool -d = whole folder)
git mergetool           # during a merge conflict: opens the conflict view, Mark Resolved = save and go to the next file
fuji uninstall          # restore the previous diff.tool / merge.tool
```

`fuji setup` writes the path of the running binary into git config. If you move the app (e.g. from `target/debug` to `/Applications/Fuji.app`), run `fuji setup` again from the new location.
Closing the window without Mark Resolved = exit 1 (git treats it as not resolved). With no display (SSH), difftool prints the diff in the terminal instead.
You can also call it directly: `fuji difftool A B`, `fuji mergetool --base B --local L --remote R --merged M` (it also accepts KDiff3- and Meld-style arguments, see `fuji mergetool --help`)
### Themes

Besides Fuji Light and Fuji Dark, Fuji ships with these, ready to pick in Settings ▸ General ▸ Light theme / Dark theme:

- Light: Catppuccin Latte, GitHub Light, Gruvbox Light, Rosé Pine Dawn, Solarized Light
- Dark: Catppuccin Mocha, Dracula, Gruvbox Dark, Nord, One Dark, Solarized Dark, Tokyo Night

Each uses its authors' published palette (credits and MIT licences in [`crates/app/assets/themes/NOTICE.md`](crates/app/assets/themes/NOTICE.md)). Syntax colours never use a palette's red or green, and git state colours stay Fuji's own in every theme.

Settings ▸ General ▸ Panes sets how panes sit together: **Attached** (the default, panes touch with a line between them) or **Islands** (the tabs, the toolbar and each pane are rounded cards with a small gap around them).

### Custom themes

Put JSON files in `~/Library/Application Support/fuji/themes/` (Linux `~/.config/fuji/themes/`, Windows `%APPDATA%\fuji\themes\`) (Settings ▸ General ▸ Reveal Themes Folder). The format is the same as `crates/app/assets/fuji-theme.json`: a gpui-component theme set with `"themes": [{ "name", "mode": "light"|"dark", "colors": {...} }]`. Then pick it in Settings ▸ General ▸ Light theme / Dark theme. Edits are reloaded as soon as you save. A file that fails to parse shows its file name and the error in Settings and in a notification. Git state colours (added/removed/conflict, graph lanes) don't change with the theme, so they stay readable for people with red-green colour blindness.

To start from a built-in theme, copy its file from `crates/app/assets/themes/` into the themes folder and rename the themes inside (a file that reuses a built-in theme's name replaces that theme). `tools/make-themes.py` writes those files from palettes, if you'd rather start from a palette.

### Crash report

If the app panics, it writes `crash-<time>.log` (message, location, thread, backtrace, version, OS) to `~/Library/Application Support/fuji/logs/` (Linux `~/.config/fuji/logs/`, Windows `%APPDATA%\fuji\logs\`). Errors that don't close the app (failed git operations, `log::error!`) go to `errors.log` in the same folder (tokens in URLs are hidden). On the next launch after an abnormal exit, a window shows the report with Open Logs Folder and Copy Report buttons. Nothing is sent anywhere automatically.

## yama (terminal)

yama (やま, “mountain”) is fuji in the terminal. It uses the same `git-core` engine and doesn't need GPUI.

```sh
cargo run -p yama -- ~/path/to/repo
cargo install --path crates/yama   # install the yama binary
```

Every Fuji download contains `yama` (in `Fuji.app/Contents/MacOS`, the Linux packages and the Windows installer), and Fuji's updater keeps it up to date. **Settings ▸ General ▸ Install Command Line Tools** (or **Install Command Line Tools…** in the menu) puts `fuji` and `yama` launchers in `/usr/local/bin` on Mac or `~/.local/bin` on Linux; on Windows the installer's “Add fuji to PATH” option covers both. Each release also has `yama-<version>-<os>-<arch>` archives on their own (the Mac build is signed and notarized).

Up to 1.2, yama was called `fuji-tui` (1.1 and 1.2 ship it under that name). Later releases ship only `yama`: install the command line tools again to get the `yama` launcher, and remove an old `fuji-tui` one.

Tabs: `1` Log (graph, commit details, checkout/branch/tag/merge/rebase/revert/cherry-pick), `2` Status (stage/unstage whole files, by hunk or by line, commit/amend, conflict ours/theirs), `3` Branches, `4` Stash, `5` Worktrees, `6` Board (the worktree board: start agents, review, approve, assign, estimate, cycles, land). `f`/`p`/`P` fetch/pull/push, `z`/`Z` undo/redo, `?` shows all keys. Status uses letters and symbols (`M A D ?`, `+ -`, `↑↓`), not just red/green. `NO_COLOR=1` turns colour off.

yama uses Fuji's themes: by default the one the Fuji app shows (its light/dark/system setting and theme picks, checked again when the terminal regains focus). `T` picks another (the bundled themes, your files in the themes folder, or the terminal's own colours) with a live preview, and yama keeps it in `yama.json` next to Fuji's `state.json`; `--theme Nord` picks one for a single run. Themes set the background, text, borders and cursor; added/removed/conflict and graph colours stay Fuji's red-green-safe ones. Colours are 24-bit where the terminal says it can (`COLORTERM=truecolor`) and the nearest 256-colour entry elsewhere.

## Test

```sh
cargo test -p git-core
cargo test -p yama
```

## Layout

- `crates/git-core` engine that calls the `git` CLI: refs, log, graph, status, diff, line-level staging, commit/amend/reword, branch, merge/rebase, interactive rebase, conflict, stash, remote, worktree, undo/redo, askpass, signed-commit verification, Git LFS
- `crates/app` GPUI app (binary `fuji`)
- `crates/yama` ratatui terminal app (binary `yama`)
- `crates/remote` phone access: pairing, the protocol and the iroh connection (Fuji side and the phone's client)
- `mobile/` the phone app (Native Shell) and `mobile/push-relay` (Cloudflare Worker for push notifications)

## License

Fuji is licensed under the [Apache License 2.0](LICENSE).
