[English](README.md) | **ไทย**

# fuji

Git client สำหรับ macOS, Linux และ Windows เขียนด้วย Rust + [GPUI](https://github.com/zed-industries/gpui) เน้นการ review และ merge worktree ที่ agent ทำงานไว้

ขอบเขตและ architecture ดูได้ที่ [docs/v0-scope.md](docs/v0-scope.md)

เว็บไซต์: [gitfuji.dev](https://gitfuji.dev)

## ดาวน์โหลด

ดาวน์โหลด build ล่าสุดได้จาก [Releases](https://github.com/mizzion-work/fuji/releases/latest):

| Platform | ไฟล์ | ต้องการ |
|---|---|---|
| macOS | `Fuji-<version>.dmg` (signed และ notarized) หรือ `-macos-arm64.zip` | Apple Silicon, macOS 12 ขึ้นไป |
| Windows | `Fuji-<version>-windows-x86_64-setup.exe` หรือ `.zip` | x64, Windows 10 หรือ 11 |
| Linux | `Fuji-<version>-linux-x86_64.AppImage`, `.deb` หรือ `.tar.gz` | x86_64, glibc 2.35 ขึ้นไป (Ubuntu 22.04 หรือใหม่กว่า) |

ทุกไฟล์ยกเว้น `.dmg` มีไฟล์ `.sha256` อยู่คู่กัน build ของ Windows ยังไม่ได้ code-sign ครั้งแรกที่เปิด SmartScreen อาจเตือน
ให้กด More info ▸ Run anyway fuji ต้องมี `git` อยู่ใน PATH วิธีติดตั้งของแต่ละ platform อยู่ในหน้า download ของเว็บไซต์ (`site/`)

### Homebrew (macOS)

```sh
brew tap mizzion-work/fuji https://github.com/mizzion-work/fuji
brew install --cask mizzion-work/fuji/fuji
```

คำสั่งนี้ติดตั้ง `Fuji.app` และใส่คำสั่ง `fuji` กับ `yama` ไว้ใน PATH (จนถึง 1.2 เป็น `fuji-tui` แทน `yama`) ให้ Fuji อัปเดตตัวเองได้ `brew upgrade` จึงข้ามมันไป
เว้นแต่จะใส่ `--greedy` ไฟล์สำหรับ package manager อื่นอยู่ใน [packaging/](packaging/README.md)

ถ้าจะ build เอง ให้ clone repo ก่อน:

```sh
git clone https://github.com/mizzion-work/fuji
cd fuji
```

## Build บน Mac (Apple Silicon)

```sh
# 1. Rust stable ล่าสุด (GPUI ไม่มี MSRV)
rustup update stable

# 2. Xcode ตัวเต็ม (Command Line Tools อย่างเดียวไม่พอ) เพราะการ build ต้องใช้ `xcrun metal`
xcode-select -p          # ควรชี้ไปที่ /Applications/Xcode.app/...
sudo xcode-select -s /Applications/Xcode.app
xcrun -sdk macosx metal --version   # ถ้า error ให้ติดตั้ง Metal toolchain:
xcodebuild -downloadComponent MetalToolchain

# 3. รันกับ repo ไหนก็ได้
cargo run -p fuji -- ~/path/to/repo
```

ถ้าไม่อยากติดตั้ง Xcode ตัวเต็ม: `cargo run -p fuji --features runtime_shaders -- ~/path/to/repo` (compile shader ตอนเปิดแอปแทน)

## Build บน Linux

```sh
# Debian / Ubuntu (Fedora: pkgconf openssl-devel fontconfig-devel libxkbcommon-x11-devel
#   libxcb-devel wayland-devel vulkan-loader-devel dbus-devel libzstd-devel)
sudo apt install pkg-config libssl-dev libfontconfig1-dev libfreetype6-dev \
  libxkbcommon-dev libxkbcommon-x11-dev libxcb1-dev libx11-xcb-dev libxcb-xkb-dev \
  libwayland-dev libvulkan-dev libdbus-1-dev libzstd-dev
rustup update stable
cargo run -p fuji -- ~/path/to/repo
```

ต้องมี Vulkan driver (Mesa ก็ได้) รันได้ทั้ง X11 และ Wayland GitHub token เก็บใน Secret Service
(GNOME Keyring / KWallet) เมนูอยู่ในแถบด้านบนของหน้าต่างแทน system menu bar และ shortcut ใช้ Ctrl แทน ⌘

## Build บน Windows

ติดตั้ง Rust (MSVC toolchain + Visual Studio Build Tools) และ Git for Windows แล้วรัน:

```powershell
rustup update stable
cargo run -p fuji -- C:\path\to\repo
```

Terminal ในแอปใช้ PowerShell 7 (`pwsh`) ถ้าติดตั้งไว้ ไม่งั้นใช้ Windows PowerShell ถ้าอยากใช้ shell อื่น ให้ตั้ง `SHELL` เป็น path ของ shell นั้น
Shortcut ใช้ Ctrl แทน ⌘ ส่วน shortcut ใน terminal ของแอปใช้ Ctrl+Shift (Ctrl+Shift+C/V copy/paste, Ctrl+Shift+T เปิด tab ใหม่)
เพราะ Ctrl+ตัวอักษร เป็นของ shell

วิธีออก release สำหรับทั้ง 3 OS: ดู [docs/releasing.md](docs/releasing.md)

### App icon และ Fuji.app

`cargo run` ตั้ง Dock icon ให้เองตอนเปิด ถ้าอยากได้แอปจริง (ลากเข้า /Applications ได้):

```sh
sh tools/bundle.sh            # หรือ sh tools/bundle.sh --features runtime_shaders
open target/release/Fuji.app
```

Fuji อัปเดตตัวเองจาก GitHub Releases (channel Stable/Beta ใน Settings ▸ General) ไม่ต้อง sign in GitHub ถ้า Fuji มี GitHub token อยู่แล้ว ตอนเช็กจะใช้ token นั้นเพื่อได้ rate limit ของ GitHub ที่สูงขึ้น วิธีออก release และ secret ที่ต้องตั้ง: ดู [docs/releasing.md](docs/releasing.md)

ไฟล์ icon ต้นฉบับคือ `crates/app/assets/icon/fuji.svg` แก้แล้วให้รัน `sh tools/make-icon.sh` (ต้องมี `cargo install resvg`) เพื่อสร้าง `Fuji.icns` และ `fuji-1024.png` ใหม่

Shortcut: ⌘O เปิด repo, ⌘R refresh, ⌘Q ออก (Linux/Windows: Ctrl+O, Ctrl+R, Ctrl+Q)

Diff mode **Syntax** (diff ตาม syntax ของภาษา) ใช้ [difftastic](https://difftastic.wilfred.me.uk) ซึ่งต้องติดตั้งแยก: `brew install difftastic` (Linux/Windows: `cargo install difftastic` หรือ package manager ของคุณ) (หรือชี้ไปที่ตัวที่มีอยู่เองด้วย env var `FUJI_DIFFT`)

### Worktree board และ agent

ถ้ารัน AI agent แยก git worktree ละตัว หน้า **Worktrees** (toolbar, ⌘⌥4) จะแสดงทุก worktree พร้อมสถานะ, diff เทียบ main, CI และ activity ล่าสุด กด Enter เปิด diff เพื่อ comment ทีละบรรทัด **A**/**R** approve หรือขอให้แก้ และ **M** land branch (rebase, merge หรือ squash) แล้วลบ worktree กับ branch หลังจากกดยืนยัน ส่วนขาเริ่มงานใช้ **Start agent** (**N**): พิมพ์ task เลือก agent และจำนวน แล้ว fuji จะสร้าง branch กับ worktree ให้ agent ละชุด รัน agent ใน terminal ของ fuji, herdr, tmux หรือคำสั่งของคุณเอง และต่อเข้ากับ board ให้ รองรับ agent และคนหลายคนทำงานพร้อมกัน: แต่ละ worktree มี assignee, estimate เป็น point และ cycle (ช่วงเวลาแบบ sprint) พร้อม progress และ board เดียวกันอยู่ที่ tab `6` ใน yama agent รายงานสถานะและอ่าน comment ผ่าน MCP server ของ fuji (Start agent ต่อให้เอง ส่วน agent ที่เริ่มเองให้ใช้):

```sh
claude mcp add fuji -- fuji mcp
```

server รันผ่าน stdio ไม่เปิด network port และ agent merge, rebase หรือลบอะไรผ่านมันไม่ได้ ปุ่มลัด, search syntax และรายการ tool: [docs/worktree-board.md](docs/worktree-board.md)

ถ้าอยากดู agent ทำงานแบบสด ๆ กด ⌘⇧D (Ctrl+Shift+D บน Linux และ Windows) กด **Live diff** ที่ header ของ terminal หรือเลือก worktree ใน board แล้วกด **Live diff** หน้าต่างจะแบ่งเป็น terminal ด้านหนึ่ง และ diff ของ worktree นั้นเทียบกับ HEAD อีกด้านหนึ่ง (รวมไฟล์ใหม่ด้วย) diff อัปเดตทุกครั้งที่ agent save ไฟล์ ไฟล์ที่เพิ่งเปลี่ยนในไม่กี่วินาทีจะมีเครื่องหมาย และ **Follow** จะเลื่อนไปที่จุดที่เปลี่ยนล่าสุดจนกว่าคุณจะเลือกไฟล์เอง

ถ้าอยากคุยกับ agent แทนการพิมพ์ใน terminal กด ⌘⇧J (Ctrl+Shift+J บน Linux และ Windows) หรือกด **Chat** ที่ header ของ terminal ช่อง chat จะมาแทนที่ terminal ข้าง live diff และคุยกับ agent ผ่าน [Agent Client Protocol](https://agentclientprotocol.com) มี Claude Code และ Codex (ผ่าน ACP adapter ซึ่งต้องมี Node.js สำหรับ `npx`) กับ Gemini CLI ให้ในตัว และเพิ่มตัวอื่นได้ใน `chat_agents` ของ `terminal.json` agent จะถามก่อนแก้ไฟล์หรือรันคำสั่ง แผนงานและ tool call จะขึ้นระหว่างที่มันทำงาน และกดชื่อไฟล์ที่มันแก้เพื่อเปิดไฟล์นั้นใน diff ได้ ต้อง sign in ใน CLI ของ agent นั้นก่อน

### Containers

หน้า **Containers** (toolbar, ⌘⌥5) แสดง Docker container, image และ volume ที่เป็นของ worktree นี้, ของ repository นี้ (ทุก worktree), ของ group ที่ tab นี้อยู่ หรือทั้งหมด สั่ง start, stop, restart, pause, ดู log และเปิด shell ใน terminal ของ Fuji ได้ กด port ที่ publish ไว้เพื่อเปิดใน browser และลบได้ (ถามยืนยันทุกครั้ง) ใช้คำสั่ง `docker` จึงใช้ได้กับ Docker Desktop, OrbStack, Colima และ Rancher Desktop (ตาม `docker context` ที่ตั้งไว้) หรือ `podman` container จะนับเป็นของ worktree เมื่อ Compose สั่งรันจากในนั้น เป็น Dev Container ของมัน หรือ mount folder ในนั้น (`-v $PWD:/app`) ส่วนตัวอื่นกด link เองได้จาก scope **All** Fuji จำการ link เหล่านี้ไว้ใน `containers.json` ใน config folder ของมัน container จึงยังอยู่กับ repository เดิมหลังเปิดใหม่ Compose service ที่ถูกลบไปจะขึ้นพร้อมปุ่ม **Compose Up** และ **Start on open** จะ start container ที่หยุดอยู่ของ worktree นั้นเมื่อเปิด tab รายละเอียด: [docs/containers.md](docs/containers.md)

### Fuji บนมือถือ

แอปคู่หูสำหรับ iOS และ Android ([`mobile/`](mobile)) ให้ดู Worktrees board ตอนไม่ได้อยู่หน้าเครื่อง: แจ้งเตือนเมื่อ agent ติดคำถาม (blocked) หรือพร้อมให้ review, inbox รวม worktree ของทุก agent, ตอบคำถามของ agent ที่ blocked (agent อ่านคำตอบผ่าน MCP tool `get_answers`) และ review diff พร้อม comment รายบรรทัด, Approve และ Request changes ใช้ theme ชุดเดียวกับแอปบนคอมพิวเตอร์ ส่วนการ land ยังทำบนคอมพิวเตอร์เท่านั้น เปิด **Settings ▸ Mobile ▸ Phone access** กด **Pair a Phone** แล้วสแกน QR code Fuji กับมือถือต่อกันแบบ peer to peer ผ่าน [iroh](https://iroh.computer) เข้ารหัส end-to-end ไม่ต้องมี account และ Fuji สั่งให้คอมพิวเตอร์ไม่ sleep ระหว่างที่ agent ทำงานได้ ตอนนี้แอปยังไม่อยู่ใน App Store หรือ Play Store ต้อง build เองจาก `mobile/` รายละเอียด, push notification และสิ่งที่ทดสอบแล้ว: [docs/mobile.md](docs/mobile.md)

### ใช้เป็น git difftool / mergetool

```sh
fuji setup              # ตั้งค่าใน ~/.gitconfig (--local = เฉพาะ repo นี้, --dry-run = แสดงคำสั่งก่อน)
git difftool            # เปิด diff ของแต่ละไฟล์ในหน้าต่าง Fuji (git difftool -d = ทั้ง folder)
git mergetool           # ตอนมี merge conflict: เปิดหน้า conflict, Mark Resolved = save แล้วไปไฟล์ถัดไป
fuji uninstall          # คืนค่า diff.tool / merge.tool เดิม
```

`fuji setup` เขียน path ของ binary ที่รันอยู่ลงใน git config ถ้าย้ายแอป (เช่นจาก `target/debug` ไป `/Applications/Fuji.app`) ให้รัน `fuji setup` อีกครั้งจากที่ใหม่
ปิดหน้าต่างโดยไม่กด Mark Resolved = exit 1 (git ถือว่ายังไม่ resolve) ถ้าไม่มี display (SSH) difftool จะพิมพ์ diff ใน terminal แทน
เรียกตรงๆ ก็ได้: `fuji difftool A B`, `fuji mergetool --base B --local L --remote R --merged M` (รับ argument แบบ KDiff3 และ Meld ด้วย ดู `fuji mergetool --help`)

### Theme

นอกจาก Fuji Light กับ Fuji Dark แล้ว Fuji มี theme เหล่านี้ติดมาด้วย เลือกได้เลยใน Settings ▸ General ▸ Light theme / Dark theme:

- Light: Catppuccin Latte, GitHub Light, Gruvbox Light, Rosé Pine Dawn, Solarized Light
- Dark: Catppuccin Mocha, Dracula, Gruvbox Dark, Nord, One Dark, Solarized Dark, Tokyo Night

แต่ละ theme ใช้ palette ที่ผู้สร้างเผยแพร่ (เครดิตและ MIT license อยู่ใน [`crates/app/assets/themes/NOTICE.md`](crates/app/assets/themes/NOTICE.md)) สี syntax ไม่ใช้สีแดงหรือเขียวของ palette และสีสถานะ Git ยังเป็นของ Fuji เองในทุก theme

Settings ▸ General ▸ Panes เลือกว่าแต่ละ pane วางชิดกันแบบไหน: **Attached** (ค่าเริ่มต้น pane ติดกันมีเส้นคั่น) หรือ **Islands** (tab, toolbar และแต่ละ pane เป็นการ์ดมุมมนมีช่องว่างเล็ก ๆ รอบ ๆ)

### Theme ของตัวเอง

วางไฟล์ JSON ไว้ใน `~/Library/Application Support/fuji/themes/` (Linux `~/.config/fuji/themes/`, Windows `%APPDATA%\fuji\themes\`) (Settings ▸ General ▸ Reveal Themes Folder) format เหมือน `crates/app/assets/fuji-theme.json`: เป็น gpui-component theme set ที่มี `"themes": [{ "name", "mode": "light"|"dark", "colors": {...} }]` แล้วเลือกใน Settings ▸ General ▸ Light theme / Dark theme แก้ไฟล์แล้ว save จะ reload ทันที ไฟล์ที่ parse ไม่ผ่านจะแสดงชื่อไฟล์และ error ใน Settings และใน notification สีของสถานะ Git (added/removed/conflict, เส้น graph) ไม่เปลี่ยนตาม theme เพื่อให้คนที่ตาบอดสีแดง-เขียวยังอ่านได้

ถ้าอยากเริ่มจาก theme ที่ติดมา ให้ copy ไฟล์จาก `crates/app/assets/themes/` ไปไว้ใน themes folder แล้วเปลี่ยนชื่อ theme ข้างใน (ไฟล์ที่ใช้ชื่อซ้ำกับ theme ที่ติดมาจะแทนที่ theme นั้น) หรือเริ่มจาก palette ด้วย `tools/make-themes.py` ที่ใช้สร้างไฟล์เหล่านั้น

### Crash report

ถ้าแอป panic จะเขียน `crash-<time>.log` (message, ตำแหน่ง, thread, backtrace, version, OS) ไว้ที่ `~/Library/Application Support/fuji/logs/` (Linux `~/.config/fuji/logs/`, Windows `%APPDATA%\fuji\logs\`) error ที่ไม่ทำให้แอปปิด (git operation ที่ fail, `log::error!`) ไปอยู่ใน `errors.log` ใน folder เดียวกัน (token ใน URL ถูกซ่อน) เปิดแอปครั้งถัดไปหลังปิดผิดปกติ จะมีหน้าต่างแสดง report พร้อมปุ่ม Open Logs Folder และ Copy Report ไม่มีอะไรถูกส่งออกไปเองอัตโนมัติ

## yama (terminal)

yama (やま แปลว่าภูเขา) คือ fuji ใน terminal ใช้ engine `git-core` ตัวเดียวกัน และไม่ต้องใช้ GPUI

```sh
cargo run -p yama -- ~/path/to/repo
cargo install --path crates/yama   # ติดตั้ง binary yama
```

ไฟล์ download ของ Fuji ทุกแบบมี `yama` อยู่ข้างใน (`Fuji.app/Contents/MacOS`, package ของ Linux และ installer ของ Windows) และ updater ของ Fuji อัปเดตให้ด้วย **Settings ▸ General ▸ Install Command Line Tools** (หรือ **Install Command Line Tools…** ในเมนู) ติดตั้ง launcher `fuji` กับ `yama` ไว้ที่ `/usr/local/bin` บน Mac หรือ `~/.local/bin` บน Linux ส่วน Windows ใช้ตัวเลือก “Add fuji to PATH” ของ installer ได้ทั้งสองตัว ทุก release มีไฟล์ `yama-<version>-<os>-<arch>` แยกด้วย (build ของ Mac signed และ notarized)

จนถึง 1.2 yama ชื่อ `fuji-tui` (1.1 และ 1.2 ใช้ชื่อนั้น) release หลังจากนั้นมีแค่ `yama` ให้กด Install Command Line Tools อีกครั้งเพื่อได้ launcher `yama` และลบ launcher `fuji-tui` ตัวเก่าออกเอง

Tab: `1` Log (graph, รายละเอียด commit, checkout/branch/tag/merge/rebase/revert/cherry-pick), `2` Status (stage/unstage ทั้งไฟล์, ทีละ hunk หรือทีละบรรทัด, commit/amend, conflict ours/theirs), `3` Branches, `4` Stash, `5` Worktrees, `6` Board (worktree board: start agent, review, approve, assign, estimate, cycle, land) กด `f`/`p`/`P` fetch/pull/push, `z`/`Z` undo/redo, `?` ดู key ทั้งหมด Status ใช้ตัวอักษรและสัญลักษณ์ (`M A D ?`, `+ -`, `↑↓`) ไม่ได้ใช้แค่สีแดง/เขียว `NO_COLOR=1` ปิดสี

yama ใช้ theme ของ Fuji โดยค่าเริ่มต้นจะตาม theme ที่แอป Fuji แสดงอยู่ (ทั้ง light/dark/system และ theme ที่เลือกไว้ และเช็กใหม่ทุกครั้งที่ terminal กลับมา focus) กด `T` เพื่อเลือก theme อื่น (theme ที่มากับแอป, ไฟล์ของคุณในโฟลเดอร์ themes หรือสีของ terminal เอง) พร้อม preview ทันที yama จำค่าไว้ใน `yama.json` ข้าง `state.json` ของ Fuji ส่วน `--theme Nord` ใช้ theme นั้นแค่รอบเดียว theme กำหนดพื้นหลัง ตัวอักษร เส้นขอบ และ cursor ส่วนสีของ added/removed/conflict และ graph ยังเป็นชุดสีของ Fuji ที่ปลอดภัยกับคนตาบอดสีแดง-เขียว สีเป็น 24-bit ถ้า terminal บอกว่ารองรับ (`COLORTERM=truecolor`) ไม่อย่างนั้นใช้สีที่ใกล้ที่สุดใน 256 สี

## Test

```sh
cargo test -p git-core
cargo test -p yama
```

## โครงสร้าง

- `crates/git-core` engine ที่เรียก `git` CLI: refs, log, graph, status, diff, staging ทีละบรรทัด, commit/amend/reword, branch, merge/rebase, interactive rebase, conflict, stash, remote, worktree, undo/redo, askpass, ตรวจ signed commit, Git LFS
- `crates/app` แอป GPUI (binary `fuji`)
- `crates/yama` แอป terminal ด้วย ratatui (binary `yama`)
- `crates/remote` phone access: การ pair, protocol และการเชื่อมต่อ iroh (ฝั่ง Fuji และ client ของมือถือ)
- `mobile/` แอปมือถือ (Native Shell) และ `mobile/push-relay` (Cloudflare Worker สำหรับ push notification)

## License

Fuji ใช้ [Apache License 2.0](LICENSE)
