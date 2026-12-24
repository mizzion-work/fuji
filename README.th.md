<p align="center">
  <img src="crates/app/assets/icon/fuji.svg" width="104" height="104" alt="fuji">
</p>

<h1 align="center">fuji</h1>

<p align="center">
  <b>Git client แบบ native สำหรับทำงานคู่กับ coding agent</b><br>
  ให้ agent แต่ละตัวมี worktree ของตัวเอง ดูมันทำงานแบบสด ๆ แล้ว review, stage และ land สิ่งที่มันทำ ได้ในหน้าต่างเดียว
</p>

<p align="center">
  <a href="https://github.com/mizzion-work/fuji/releases/latest"><img alt="Latest release" src="https://img.shields.io/github/v/release/mizzion-work/fuji?label=release&color=1f3a5f"></a>
  <a href="https://github.com/mizzion-work/fuji/actions/workflows/ci.yml"><img alt="CI" src="https://github.com/mizzion-work/fuji/actions/workflows/ci.yml/badge.svg"></a>
  <img alt="macOS, Windows and Linux" src="https://img.shields.io/badge/macOS%20%C2%B7%20Windows%20%C2%B7%20Linux-native-1f3a5f">
  <a href="LICENSE"><img alt="License: Apache-2.0" src="https://img.shields.io/badge/license-Apache--2.0-1f3a5f"></a>
</p>

<p align="center">
  <a href="https://gitfuji.dev">เว็บไซต์</a> ·
  <a href="https://gitfuji.dev/download">ดาวน์โหลด</a> ·
  <a href="#architecture">Architecture</a> ·
  <a href="#เอกสาร">เอกสาร</a> ·
  <a href="README.md">English</a>
</p>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="site/public/shots/graph-dark.webp">
  <img src="site/public/shots/graph-light.webp" alt="fuji แสดง commit graph, sidebar ของ branch และรายละเอียด commit">
</picture>

## สารบัญ

- [ทำไมต้อง fuji](#ทำไมต้อง-fuji)
- [Feature](#feature)
- [ติดตั้ง](#ติดตั้ง)
- [Architecture](#architecture)
- [Tech stack](#tech-stack)
- [Build จาก source](#build-จาก-source)
- [คู่มือ](#คู่มือ)
- [yama: fuji ใน terminal](#yama-fuji-ใน-terminal)
- [เอกสาร](#เอกสาร)
- [License](#license)

## ทำไมต้อง fuji

พอรัน coding agent หลายตัวพร้อมกัน ของที่ได้คือ branch, worktree และ terminal กองเต็มไปหมด fuji รวมทั้งหมดไว้บน board
เดียว: เริ่ม agent ใน worktree ของมันเอง ดูว่ามันแก้อะไรระหว่างทำงาน ตอบเมื่อมันติดคำถาม แล้ว review diff ทีละบรรทัดก่อน land
ทำได้ทั้งจากแอป desktop, terminal และมือถือ

- **Native และเร็ว** เขียนด้วย Rust วาดบน GPU ด้วย [GPUI](https://github.com/zed-industries/gpui) ไม่มี web view ไม่ใช่ Electron
- **ใช้ git ของคุณตามเดิม** ทุก operation เรียก `git` ที่มีอยู่แล้วในเครื่อง SSH key, credential helper, hook และ config จึงใช้ได้เหมือนเดิม
- **ไม่ต้องมี account** เปิด repository แล้วเริ่มได้เลย sign in กับ forge เฉพาะตอนอยากใช้ pull request
- **ปลอดภัยสำหรับคนตาบอดสี** บรรทัดที่เพิ่มและลบใช้สีฟ้ากับสีส้มพร้อมเครื่องหมาย `+` และ `−` ไม่ใช้แดงคู่เขียว และไม่มี theme ไหนเปลี่ยนสีนี้ได้

## Feature

### Agent และ worktree

| | |
|---|---|
| **Worktree board** | ทุก worktree พร้อมสถานะ, diff เทียบ main, CI และ activity ล่าสุด comment รายบรรทัด approve หรือขอให้แก้ ส่ง review ให้ agent ได้ตรง ๆ เทียบ branch ของ agent สองตัว แล้ว land ด้วย rebase, merge หรือ squash (ถ้า conflict แก้ใน Fuji หรือส่งกลับให้ agent) มี assignee, estimate และ cycle สำหรับ agent และคนหลายคนพร้อมกัน |
| **Start agent** | พิมพ์ task เลือก agent และจำนวน fuji สร้าง branch กับ worktree ให้ตัวละชุด แล้วรันใน terminal ของมันเอง, herdr, tmux หรือคำสั่งของคุณ หรือดึง issue จาก GitHub หรือ Linear มาเป็นการ์ดบน board แล้วสั่ง agent เริ่มจาก issue นั้น พอ land งานแล้ว issue ปิดให้เอง |
| **Live diff** | terminal ของ agent อยู่ด้านหนึ่ง สิ่งที่มันแก้เทียบกับ HEAD อยู่อีกด้าน อัปเดตทุกครั้งที่ save และมี **Follow** ตามไปที่จุดที่แก้ล่าสุด เลือกบรรทัดแล้ว comment ได้ agent ได้รับใน terminal หรือ chat ของมัน และกด **Land…** จากตรงนั้นได้เลย |
| **Agent chat** | คุยกับ Claude Code, Codex, Gemini CLI, OpenCode, goose, Cursor, GitHub Copilot และ agent อื่นอีก 29 ตัวผ่าน [Agent Client Protocol](https://agentclientprotocol.com): ขอ permission, แสดง plan และ tool call ของ agent และกดไฟล์ที่มันแก้เพื่อเปิดใน diff |
| **MCP server** | `fuji mcp` ให้ agent รายงานสถานะ ถามคำถาม และอ่าน review comment ของคุณ รันผ่าน stdio ไม่เปิด port และ merge, rebase หรือลบอะไรไม่ได้ |
| **Agent usage** | status bar บอกจำนวน agent ที่รันอยู่และ token ที่ใช้รวม กดดู token ของแต่ละตัว (input, cache, output), เวลาที่ทำงาน, context, step ล่าสุด และค่าใช้จ่ายถ้า agent ส่งมา token อ่านจาก session log ของ agent เอง (Claude Code, Codex, Gemini CLI) หรือ ACP usage ของ chat ถ้า agent ทำงานไป 10 นาทีโดยไม่มีอะไรใหม่ใน log จะขึ้นว่า "may be stuck" และแจ้งเตือน |
| **ปิดแล้วกลับมาทำต่อ** | fuji เตือนก่อนปิด tab, หน้าต่าง หรือแอป ขณะที่ agent ยังรันอยู่ และเสนอให้ resume session เหล่านั้นตอนเปิดครั้งถัดไป |
| **แอปคู่หูบนมือถือ** | pair มือถือด้วย QR code เพื่อรับแจ้งเตือนเมื่อ agent ติดคำถามหรือพร้อมให้ review ตอบคำถามของมัน review diff และใช้ terminal ของเครื่องตอนไม่อยู่หน้าเครื่อง |
| **Widget และ system stats** | widget บน desktop และ Notification Center ของ macOS บอกว่า agent ตัวไหนรอคุณ ทำเสร็จแล้ว หรือกำลังทำงาน พร้อมการ์ดบน board กดแล้วเปิด agent ตัวนั้น และมี CPU, GPU, memory, อุณหภูมิ, disk และ network ใน status bar, header ของ yama และใน widget |

### Git ประจำวัน

| | |
|---|---|
| **Commit graph** | lane, ref chip, avatar และ HEAD ที่เรืองแสง ค้นหาด้วย `author:`, `sha:`, `msg:`, `path:` หรือ `content:` ลาก branch ไปวางบนอีก branch เพื่อ merge หรือ rebase |
| **Stage ได้ละเอียด** | stage ทั้งไฟล์, ทีละ hunk หรือทีละบรรทัด diff แบบ unified หรือ split และโหมด **Syntax** ที่ใช้ [difftastic](https://difftastic.wilfred.me.uk) |
| **AI commit message** | **Generate** เขียน summary และ description ด้วย agent CLI ที่คุณใช้อยู่ (ไม่ต้องมี API key) และไม่ commit ให้เอง |
| **Conflict และ rebase** | เลือก ours, theirs หรือทั้งคู่ทีละ conflict และเห็นผลก่อน mark resolved เรียงลำดับ, squash, fixup และ reword commit ด้วยการลาก |
| **Undo และ redo** | commit, checkout, merge หรือลบพลาด? `⌘Z` เอาคืนได้ |
| **Pull request** | ดูรายการ, review, comment, merge และ check out pull request บน GitHub, GitLab, Bitbucket Cloud และ Azure DevOps ติ๊ก review thread แล้วส่งให้ coding agent บน branch ของ PR ได้ ทั้งตัวที่รันอยู่หรือตัวใหม่ใน worktree ของมันเอง |
| **CI** | run ของ GitHub Actions แยกตาม branch และ worktree พร้อม log ของ step ที่ fail ตัดเหลือเฉพาะส่วนที่พัง **Send to Agent…** ส่งให้ agent บน branch นั้น |
| **Containers** | container, image และ volume ของ Docker หรือ Podman แยกตาม worktree, repository หรือ group พร้อม log และ shell ใน terminal ของ fuji |
| **อื่น ๆ** | blame และ file history, file browser และ editor, terminal ในตัว, Git LFS, badge ของ signed commit (GPG, SSH, X.509), tab group, background fetch, command palette, `git difftool` และ `git mergetool` |

### ปรับให้เป็นแบบของคุณ

- **14 theme** (Fuji Light และ Dark, Catppuccin, Dracula, Gruvbox, Nord, One Dark, Rosé Pine Dawn, Solarized, Tokyo Night, GitHub Light) และ theme JSON ของคุณเอง โหลดใหม่ทันทีที่ save
- pane แบบ **Attached** หรือ **Islands** เลือก font ของ interface และ code เองได้ และมี **Pixel style** ภาพภูเขาไฟฟูจิแบบ dither ให้เลือกเปิด
- **In-app tour** พาดูทุกส่วนของหน้าต่างบน repository ตัวอย่าง
- **Accessible**: ใช้ keyboard ย้ายระหว่าง pane, control มี label, screen reader อ่านผลลัพธ์ของ git, พิมพ์ผ่าน IME ได้ (รวมภาษาไทย) และทำตาม Reduce Motion
- **อัปเดตอัตโนมัติ** ผ่าน channel Stable หรือ Beta ตรวจกับ SHA-256 ของแต่ละ release
- **เป็นส่วนตัวตั้งแต่ต้น** crash report และ log อยู่ในเครื่องคุณเท่านั้น

<table>
  <tr>
    <td width="50%">
      <picture>
        <source media="(prefers-color-scheme: dark)" srcset="site/public/shots/board-dark.webp">
        <img src="site/public/shots/board-light.webp" alt="Worktree board">
      </picture>
      <p align="center"><sub>Worktree board</sub></p>
    </td>
    <td width="50%">
      <picture>
        <source media="(prefers-color-scheme: dark)" srcset="site/public/shots/agent-dark.webp">
        <img src="site/public/shots/agent-light.webp" alt="Agent chat ข้าง live diff">
      </picture>
      <p align="center"><sub>Agent chat ข้าง live diff</sub></p>
    </td>
  </tr>
  <tr>
    <td width="50%">
      <picture>
        <source media="(prefers-color-scheme: dark)" srcset="site/public/shots/containers-dark.webp">
        <img src="site/public/shots/containers-light.webp" alt="หน้า Containers">
      </picture>
      <p align="center"><sub>Containers</sub></p>
    </td>
    <td width="50%">
      <picture>
        <source media="(prefers-color-scheme: dark)" srcset="site/public/shots/pair-dark.webp">
        <img src="site/public/shots/pair-light.webp" alt="Pair มือถือใน Settings ▸ Mobile">
      </picture>
      <p align="center"><sub>Pair มือถือ</sub></p>
    </td>
  </tr>
</table>

## ติดตั้ง

ดาวน์โหลด build ล่าสุดได้จาก [Releases](https://github.com/mizzion-work/fuji/releases/latest) หรือ [gitfuji.dev/download](https://gitfuji.dev/download)

| Platform | ไฟล์ | ต้องการ |
|---|---|---|
| macOS | `Fuji-<version>.dmg` (signed และ notarized) หรือ `-macos-arm64.zip` | Apple Silicon, macOS 12 Monterey ขึ้นไป |
| Windows | `Fuji-<version>-windows-x86_64-setup.exe` หรือ `.zip` | x64, Windows 10 หรือ 11 |
| Linux | `Fuji-<version>-linux-x86_64.AppImage`, `.deb` หรือ `.tar.gz` | x86_64, glibc 2.35 ขึ้นไป (Ubuntu 22.04 หรือใหม่กว่า) |

fuji ต้องมี `git` อยู่ใน `PATH` ทุกไฟล์ยกเว้น `.dmg` มีไฟล์ `.sha256` อยู่คู่กัน build ของ Windows ยังไม่ได้ code-sign
ครั้งแรกที่เปิด SmartScreen อาจเตือน ให้กด **More info ▸ Run anyway**

**Homebrew (macOS)**

```sh
brew tap mizzion-work/fuji https://github.com/mizzion-work/fuji
brew install --cask mizzion-work/fuji/fuji
```

คำสั่งนี้ติดตั้ง `Fuji.app` และใส่คำสั่ง `fuji` กับ `yama` ไว้ใน `PATH` fuji อัปเดตตัวเองได้ `brew upgrade` จึงข้ามมันไป
เว้นแต่จะใส่ `--greedy` ไฟล์สำหรับ package manager อื่นอยู่ใน [packaging/](packaging/README.md)

**apt (Debian, Ubuntu)**

```sh
curl -fsSL https://gitfuji.dev/apt/fuji.gpg | sudo tee /usr/share/keyrings/fuji.gpg >/dev/null
echo "deb [arch=amd64 signed-by=/usr/share/keyrings/fuji.gpg] https://gitfuji.dev/apt stable main" | sudo tee /etc/apt/sources.list.d/fuji.list
sudo apt update && sudo apt install fuji
```

คำสั่งนี้เพิ่ม apt repository ของ fuji ที่ sign ไว้ `apt upgrade` จึงอัปเดต fuji ให้เอง

**AUR (Arch Linux):** package `fuji-bin` ใช้ไม่ได้ชั่วคราว ระหว่างนี้ใช้ AppImage หรือ `.tar.gz` แทน

ทุกไฟล์ดาวน์โหลดมี `yama` มาด้วย **Settings ▸ General ▸ Install Command Line Tools** จะใส่ launcher ของ `fuji` และ `yama`
ไว้ใน `/usr/local/bin` (macOS) หรือ `~/.local/bin` (Linux) ส่วน Windows ใช้ตัวเลือก **Add fuji to PATH** ของ installer ได้ทั้งคู่

## Architecture

fuji เป็น Cargo workspace ที่แบ่งเป็น crate เล็ก ๆ แอป desktop และแอป terminal ใช้ Git engine ตัวเดียวกันที่สั่งงาน `git` CLI
จึงเห็นข้อมูลตรงกับที่ `git` เห็นทุกอย่าง agent เข้าถึง worktree board เดียวกันผ่าน MCP server และแอปมือถือต่อตรงแบบ peer
to peer ผ่าน iroh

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

| Path | คืออะไร |
|---|---|
| [`crates/app`](crates/app) | แอป desktop (binary `fuji`): หน้าต่าง, pane, terminal, agent chat, board, containers, settings ดู [docs/app-architecture.md](docs/app-architecture.md) |
| [`crates/git-core`](crates/git-core) | Git engine ที่เรียก `git` CLI: ref, log, graph, status, diff, stage รายบรรทัด, commit, branch, merge, interactive rebase, conflict, stash, remote, worktree, undo และ redo, askpass, signature, LFS และ worktree board พร้อม MCP server |
| [`crates/forge`](crates/forge) | client ของ pull request สำหรับ GitHub, GitLab, Bitbucket Cloud และ Azure DevOps |
| [`crates/remote`](crates/remote) | การเข้าถึงจากมือถือ: pairing code, protocol แบบ JSON ที่มี length prefix และการเชื่อมต่อ iroh (ฝั่ง host บน desktop และ client บนมือถือ) |
| [`crates/updater`](crates/updater) | ตรวจและติดตั้งอัปเดตจาก GitHub Releases ผ่าน channel Stable และ Beta |
| [`crates/yama`](crates/yama) | แอป terminal (binary `yama`) ใช้ engine และ board ชุดเดียวกัน |
| [`mobile/`](mobile) | แอปมือถือ (Native Shell), Rust module `ext/fuji-link` และ push relay ใน `push-relay/` |
| [`site/`](site) | เว็บไซต์ [gitfuji.dev](https://gitfuji.dev) |
| [`packaging/`](packaging/README.md), [`Casks/`](Casks) | Homebrew cask, winget manifest และ AUR package |

## Tech stack

| ส่วน | ใช้อะไร |
|---|---|
| ภาษา | [Rust](https://www.rust-lang.org) (edition 2024, stable ล่าสุด) |
| Desktop UI | [GPUI](https://github.com/zed-industries/gpui) 0.3 และ [gpui-component](https://github.com/longbridge/gpui-kit) 1.0 (ผ่าน gpui-kit) วาดด้วย Metal บน macOS, Vulkan บน Linux (X11 และ Wayland) และ DirectX บน Windows |
| Git | `git` CLI ของระบบ (ไม่ใช้ libgit2), Git LFS, [difftastic](https://difftastic.wilfred.me.uk) สำหรับ Syntax diff, [similar](https://crates.io/crates/similar) สำหรับ diff ในแอป |
| Editor และ terminal | [syntect](https://crates.io/crates/syntect) สำหรับ highlight, [alacritty_terminal](https://crates.io/crates/alacritty_terminal) และ [portable-pty](https://crates.io/crates/portable-pty) |
| Agent | [Agent Client Protocol](https://agentclientprotocol.com) สำหรับ chat และ [Model Context Protocol](https://modelcontextprotocol.io) server ผ่าน stdio สำหรับ board |
| Forge | REST client บน [ureq](https://crates.io/crates/ureq) เก็บ token ใน keychain ของ OS ผ่าน [keyring](https://crates.io/crates/keyring) |
| การเชื่อมกับมือถือ | [iroh](https://iroh.computer) 1.7 (QUIC, เข้ารหัส end-to-end, peer to peer) บน [tokio](https://tokio.rs) |
| แอปมือถือ | [Native Shell](https://nsh.dev) 0.10 (หน้าจอเขียนด้วย TSX บน native view) พร้อม Rust module อ่าน QR code ด้วย rxing และ rqrr |
| Push relay | [Cloudflare Workers](https://workers.cloudflare.com) ส่งต่อ ping ที่ไม่มีเนื้อหาไปยัง APNs และ FCM |
| แอป terminal | [ratatui](https://ratatui.rs) 0.30 |
| เว็บไซต์ | [Vite](https://vite.dev), [React](https://react.dev) 19 และ [Tailwind CSS](https://tailwindcss.com) v4 prerender เป็น static HTML บน [Cloudflare Pages](https://pages.cloudflare.com) |
| Release | GitHub Actions; `.dmg` ที่ signed และ notarized, AppImage, `.deb`, `.tar.gz` และ installer ของ Windows ด้วย Inno Setup |

## Build จาก source

```sh
git clone https://github.com/mizzion-work/fuji
cd fuji
rustup update stable          # GPUI ตาม Rust stable ล่าสุด
cargo run -p fuji -- ~/path/to/repo
```

<details>
<summary><b>macOS (Apple Silicon)</b></summary>

การ build ต้องใช้ Xcode ตัวเต็ม (Command Line Tools อย่างเดียวไม่พอ) เพราะต้องใช้ `xcrun metal`:

```sh
sudo xcode-select -s /Applications/Xcode.app
xcrun -sdk macosx metal --version     # ถ้า error: xcodebuild -downloadComponent MetalToolchain
cargo run -p fuji -- ~/path/to/repo
```

ถ้าไม่อยากลง Xcode ตัวเต็ม ให้ compile shader ตอนเปิดแอปแทน: `cargo run -p fuji --features runtime_shaders -- ~/path/to/repo`

ถ้าอยากได้ `Fuji.app` จริง ๆ ที่ลากไปไว้ใน /Applications ได้:

```sh
sh tools/bundle.sh            # หรือ: sh tools/bundle.sh --features runtime_shaders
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

ต้องมี Vulkan driver (Mesa ก็ได้) รันได้ทั้ง X11 และ Wayland token เก็บใน Secret Service (GNOME Keyring หรือ KWallet)
menu เป็นแถบในหน้าต่าง และ shortcut ใช้ Ctrl แทน ⌘

</details>

<details>
<summary><b>Windows</b></summary>

ติดตั้ง Rust (MSVC toolchain พร้อม Visual Studio Build Tools) และ Git for Windows แล้ว:

```powershell
rustup update stable
cargo run -p fuji -- C:\path\to\repo
```

terminal ในแอปใช้ PowerShell 7 (`pwsh`) ถ้าติดตั้งไว้ ไม่งั้นใช้ Windows PowerShell ตั้ง `SHELL` เพื่อใช้ shell อื่นได้
shortcut ใช้ Ctrl แทน ⌘ ส่วน shortcut ใน terminal ใช้ Ctrl+Shift (Ctrl+Shift+C/V, Ctrl+Shift+T) เพราะ Ctrl+ตัวอักษร
เป็นของ shell

</details>

**Test**

```sh
cargo test -p git-core
cargo test -p yama
cargo test -p fuji
cargo test -p fuji --features ui-tests --test ui   # เปิดหน้าต่างจริงแล้วกดปุ่มต่าง ๆ
```

วิธีออก release ทั้ง 3 OS อยู่ใน [docs/releasing.md](docs/releasing.md) ไฟล์ icon ต้นฉบับคือ `crates/app/assets/icon/fuji.svg`
รัน `sh tools/make-icon.sh` (ต้องมี `cargo install resvg`) เพื่อสร้าง `.icns` และ PNG ใหม่

## คู่มือ

### Worktree board และ agent

เปิด **Worktrees** จาก toolbar (`⌘⌥4`, Ctrl+Alt+4 บน Linux และ Windows) Enter เปิด diff ของ worktree เพื่อ comment
รายบรรทัด **A** และ **R** approve หรือขอให้แก้ และ **M** land branch (rebase, merge หรือ squash) แล้วลบ worktree กับ
branch หลังกดยืนยัน **Start agent** (**N**) สร้าง branch และ worktree ให้ agent ละชุดแล้วต่อเข้ากับ board
**Clean up…** แสดง worktree ที่ merge แล้ว ไม่ได้แตะมาเกินสัปดาห์ หรือกินดิสก์เยอะ แล้วลบอันที่ติ๊กพร้อม branch ทีเดียว
โดยเตือนก่อนถ้ามี change ที่ยังไม่ commit, commit ที่ยังไม่ push หรือ agent ที่ยังรันอยู่ในนั้น

agent ที่คุณเริ่มเองเข้าร่วม board ได้ผ่าน MCP server ของ fuji:

```sh
claude mcp add fuji -- fuji mcp
```

ปุ่มลัด, search syntax และรายการ tool ทั้งหมดอยู่ใน [docs/worktree-board.md](docs/worktree-board.md)

### Live diff และ agent chat

`⌘⇧D` (Ctrl+Shift+D) แบ่งหน้าต่างเป็น terminal กับ live diff ของ worktree นั้นเทียบกับ HEAD รวมไฟล์ใหม่ด้วย
ไฟล์ที่เพิ่งเปลี่ยนในไม่กี่วินาทีจะมีเครื่องหมาย และ **Follow** จะเลื่อนไปที่จุดที่เปลี่ยนล่าสุดจนกว่าคุณจะเลือกไฟล์เอง

`⌘⇧J` (Ctrl+Shift+J) เปลี่ยน terminal เป็นช่อง chat กับ agent เลือก agent จากเมนู ▾ ได้เลย มีทุกตัวใน
[ACP registry](https://agentclientprotocol.com/registry) ที่ Fuji เปิดได้ด้วยคำสั่งเดียว ตัวที่อยู่บน npm หรือ PyPI
รันผ่าน `npx` (ต้องมี Node.js) หรือ `uvx` (ต้องมี uv) ส่วน OpenCode, goose, Cursor, Kiro CLI, Devin, Amp และตัวอื่น ๆ
ต้องติดตั้ง CLI ของมันไว้ใน PATH เพิ่มตัวอื่นได้ใน `chat_agents` ของ `terminal.json` ต้อง sign in ใน CLI ของ agent
แต่ละตัวก่อน

### AI commit message

**Generate** ในช่อง commit จะรัน agent CLI แบบ headless (`claude -p`, `codex exec` หรือ `gemini -p`) กับ change ที่ stage
ไว้ แล้วเขียน summary และ description ให้ ใช้การ sign in ของ CLI นั้นเอง ไม่ commit ให้ กด cancel ได้ และ **Restore mine**
คืนข้อความที่คุณพิมพ์ไว้ เลือก agent จากเมนู ▾ หรือตั้ง `commit_agents` ใน `terminal.json`

### Syntax diff

โหมด diff **Syntax** ใช้ [difftastic](https://difftastic.wilfred.me.uk) ซึ่งต้องติดตั้งแยก: `brew install difftastic`
บน macOS, `cargo install difftastic` หรือ package manager ของคุณบน Linux และ Windows ตั้ง `FUJI_DIFFT` ถ้าตัวที่ใช้ไม่ได้อยู่ใน `PATH`

### Containers

**Containers** (`⌘⌥5`) แสดง container, image และ volume ที่เป็นของ worktree นี้, repository นี้, group ของ tab นี้
หรือทั้งหมด ใช้คำสั่ง `docker` จึงใช้ได้กับ Docker Desktop, OrbStack, Colima และ Rancher Desktop หรือ `podman`
container จะนับเป็นของ worktree เมื่อ Compose สั่งรันจากในนั้น เป็น Dev Container ของมัน หรือ mount folder ในนั้น
ส่วนตัวอื่น link เองได้ การลบถามยืนยันทุกครั้ง รายละเอียด: [docs/containers.md](docs/containers.md)

### CI

**CI** (`⌘⌥6`) แสดง run ของ GitHub Actions ของ branch ใน worktree ของคุณและ branch อื่นที่เพิ่งรัน เลือก run
เพื่อดู job และ step ถ้า job fail จะเปิดที่ log ของ step ที่ fail โดยตัดเหลือคำสั่ง, error และตอนท้าย
**Send to Agent…** ส่งส่วนนั้นให้ agent ที่รันอยู่ใน worktree ของ branch นั้น (terminal หรือ chat) หรือเริ่มตัวใหม่ในนั้น
ใช้ token ที่ sign in ไว้ใน Pull Requests ซึ่งต้องอ่าน Actions ได้ เครื่องหมาย CI บน worktree board และ Checks chip
ของ pull request ที่ fail ก็เปิดหน้านี้ได้

### Fuji บนมือถือ

แอปคู่หูใน [`mobile/`](mobile) ให้ดู Worktrees board ตอนไม่ได้อยู่หน้าเครื่อง: แจ้งเตือนเมื่อ agent ติดคำถามหรือพร้อมให้
review, inbox รวม worktree ของทุก agent, ตอบคำถามของ agent ที่ blocked (agent อ่านคำตอบผ่าน MCP tool `get_answers`)
และ review diff พร้อม comment รายบรรทัด, Approve และ Request changes ส่วนการ land ยังทำบนคอมพิวเตอร์

เปิด **Settings ▸ Mobile ▸ Phone access** กด **Pair a Phone** แล้วสแกน QR code หรือวาง code fuji กับมือถือคุยกันตรง ๆ
ผ่าน iroh เข้ารหัส end-to-end ไม่ต้องมี account ตอนนี้แอปยังเป็น preview: build เองได้จาก `mobile/`
และยังไม่อยู่ใน app store

**Settings ▸ Mobile ▸ Terminal** ให้มือถือที่ pair แล้วเปิด shell บนคอมพิวเตอร์ และพิมพ์ใน terminal ที่เปิดอยู่ใน fuji ได้
ค่าเริ่มต้นคือปิด เพราะใครที่ถือมือถือเครื่องนั้นจะรันคำสั่งอะไรก็ได้ในนามของคุณ รายละเอียดและสถานะ: [docs/mobile.md](docs/mobile.md)

### git difftool และ mergetool

```sh
fuji setup              # ตั้งค่าใน ~/.gitconfig (--local = repo นี้, --dry-run = ดูคำสั่งก่อน)
git difftool            # เปิด diff ทีละไฟล์ในหน้าต่าง fuji (-d = ทั้ง folder)
git mergetool           # เปิดหน้า conflict, Mark Resolved = save แล้วไปไฟล์ถัดไป
fuji uninstall          # คืนค่า diff.tool และ merge.tool เดิม
```

`fuji setup` บันทึก path ของ binary ที่รันอยู่ ถ้าย้ายแอปต้องรันใหม่จากที่ใหม่ ปิดหน้าต่างโดยไม่กด **Mark Resolved**
จะ exit 1 (git ถือว่ายังไม่ resolve) ถ้าไม่มีจอ (SSH) difftool จะพิมพ์ diff ใน terminal แทน

### Theme

เลือก theme สำหรับโหมดสว่างและมืดใน **Settings ▸ General** theme ของคุณเองเป็นไฟล์ JSON ใน themes folder
(**Settings ▸ General ▸ Reveal Themes Folder**: `~/Library/Application Support/fuji/themes/` บน macOS,
`~/.config/fuji/themes/` บน Linux, `%APPDATA%\fuji\themes\` บน Windows) format เดียวกับ
[`crates/app/assets/fuji-theme.json`](crates/app/assets/fuji-theme.json) โหลดใหม่ทันทีที่ save และไฟล์ที่ parse ไม่ผ่าน
จะแสดง error ใน Settings ถ้าอยากเริ่มจาก theme ในตัว ให้ copy จาก [`crates/app/assets/themes/`](crates/app/assets/themes)
แล้วเปลี่ยนชื่อ theme ข้างใน สีของสถานะ git เป็นของ fuji เองในทุก theme เครดิตของ palette อยู่ใน
[NOTICE.md](crates/app/assets/themes/NOTICE.md)

### Crash report

ถ้าแอป panic จะเขียน `crash-<time>.log` (ข้อความ, backtrace, version, OS) ลงใน folder `logs` ข้าง themes folder และ
error อื่น ๆ ไปที่ `errors.log` โดยซ่อน token ไว้ เปิดแอปครั้งถัดไปหลังปิดผิดปกติจะเห็น report พร้อมปุ่ม
**Open Logs Folder** และ **Copy Report** ไม่มีอะไรถูกส่งออกไปไหน

## yama: fuji ใน terminal

yama (やま แปลว่า “ภูเขา”) ใช้ engine `git-core` ตัวเดียวกันโดยไม่ต้องใช้ GPUI เหมาะกับ SSH และเช็กอะไรเร็ว ๆ

```sh
yama ~/path/to/repo
cargo install --path crates/yama   # หรือ build เอง
```

Tab: `1` Log, `2` Status (stage ทั้งไฟล์, hunk หรือบรรทัด; commit และ amend), `3` Branches, `4` Stash, `5` Worktrees,
`6` Board `f` / `p` / `P` fetch, pull และ push, `z` / `Z` undo และ redo, `?` แสดงปุ่มทั้งหมด สถานะแสดงเป็นตัวอักษร
และสัญลักษณ์ (`M A D ?`, `+ -`, `↑↓`) ไม่ใช่แค่สี และ `NO_COLOR=1` ปิดสีได้

yama ใช้ theme ตาม fuji เป็นค่าเริ่มต้น กด `T` เลือก theme อื่นพร้อม preview สด และ `--theme Nord` ใช้ theme นั้นเฉพาะรอบนั้น
header แสดง CPU, GPU, memory, อุณหภูมิ, disk และ network เท่าที่มีที่ว่าง `--no-stats` ซ่อนได้ จนถึง 1.2 ชื่อเดิมคือ `fuji-tui`

## เอกสาร

| เอกสาร | เนื้อหา |
|---|---|
| [docs/worktree-board.md](docs/worktree-board.md) | Board, Start agent, ปุ่มลัด และ MCP tool |
| [docs/mobile.md](docs/mobile.md) | การเข้าถึงจากมือถือ, pairing และ push notification |
| [docs/containers.md](docs/containers.md) | หน้า Containers และวิธีผูก container |
| [docs/widgets.md](docs/widgets.md) | System stats, ค่าที่แต่ละ OS ให้ได้ และ widget บน macOS |
| [docs/app-architecture.md](docs/app-architecture.md) | โครงสร้างของแอป desktop |
| [docs/releasing.md](docs/releasing.md) | วิธีออก release และ secret ที่ต้องใช้ |

## License

fuji ใช้ [Apache License 2.0](LICENSE) palette ของ theme ที่มากับแอปยังใช้ MIT license ของผู้สร้างแต่ละคน ดูใน
[NOTICE.md](crates/app/assets/themes/NOTICE.md)
