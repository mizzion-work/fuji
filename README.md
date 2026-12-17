# fuji

Git client สำหรับ macOS, Linux และ Windows เขียนด้วย Rust + [GPUI](https://github.com/zed-industries/gpui) เน้น review และ merge worktree ที่ agent ทำไว้

ดู scope และ architecture ที่ [docs/v0-scope.md](docs/v0-scope.md)

## Build บน Mac (Apple Silicon)

```sh
# 1. Rust stable ล่าสุด (GPUI ไม่มี MSRV)
rustup update stable

# 2. Xcode เต็มตัว (ไม่ใช่แค่ Command Line Tools) เพราะ build ต้องใช้ `xcrun metal`
xcode-select -p          # ควรชี้ไป /Applications/Xcode.app/...
sudo xcode-select -s /Applications/Xcode.app
xcrun -sdk macosx metal --version   # ถ้า error ให้ติดตั้ง Metal toolchain:
xcodebuild -downloadComponent MetalToolchain

# 3. รัน กับ repo ไหนก็ได้
cargo run -p fuji -- ~/path/to/repo
```

ถ้าไม่อยากลง Xcode เต็ม: `cargo run -p fuji --features runtime_shaders -- ~/path/to/repo` (compile shader ตอนเปิดแอปแทน)

## Build บน Linux

```sh
# Debian / Ubuntu (Fedora: pkgconf openssl-devel fontconfig-devel libxkbcommon-x11-devel
#   libxcb-devel wayland-devel vulkan-loader-devel dbus-devel)
sudo apt install pkg-config libssl-dev libfontconfig1-dev libfreetype6-dev \
  libxkbcommon-dev libxkbcommon-x11-dev libxcb1-dev libx11-xcb-dev libxcb-xkb-dev \
  libwayland-dev libvulkan-dev libdbus-1-dev
rustup update stable
cargo run -p fuji -- ~/path/to/repo
```

ต้องมี Vulkan driver (Mesa ก็ได้) รันได้ทั้ง X11 และ Wayland GitHub token เก็บใน Secret Service
(GNOME Keyring / KWallet) menu อยู่ในแถบบนของ window แทน menu bar ของระบบ และ shortcut ใช้ Ctrl แทน ⌘

## Build บน Windows

ลง Rust (MSVC toolchain + Visual Studio Build Tools) กับ Git for Windows แล้ว

```powershell
rustup update stable
cargo run -p fuji -- C:\path\to\repo
```

Terminal ในแอปใช้ PowerShell 7 (`pwsh`) ถ้ามี ไม่งั้นใช้ Windows PowerShell, ตั้ง `SHELL` เป็น path ของ shell อื่นได้
shortcut ใช้ Ctrl แทน ⌘ ส่วน shortcut ของ terminal ในแอปใช้ Ctrl+Shift (Ctrl+Shift+C/V copy/paste, Ctrl+Shift+T tab ใหม่)
เพราะ Ctrl+ตัวอักษรเป็นของ shell

วิธีออก release ทั้ง 3 OS ดูที่ [docs/releasing.md](docs/releasing.md)

### App icon และ Fuji.app

`cargo run` ตั้ง Dock icon ให้เองตอนเปิด ถ้าอยากได้แอปจริง (ลากเข้า /Applications ได้):

```sh
sh tools/bundle.sh            # หรือ sh tools/bundle.sh --features runtime_shaders
open target/release/Fuji.app
```

Fuji อัปเดตตัวเองจาก GitHub Releases (channel Stable/Beta ใน Settings ▸ General) วิธีออก release และ secrets ที่ต้องใส่ดูที่ [docs/releasing.md](docs/releasing.md)

icon ต้นฉบับอยู่ที่ `crates/app/assets/icon/fuji.svg` แก้แล้วรัน `sh tools/make-icon.sh` (ต้องมี `cargo install resvg`) เพื่อสร้าง `Fuji.icns` กับ `fuji-1024.png` ใหม่

Shortcuts: ⌘O เปิด repo, ⌘R refresh, ⌘Q ออก (Linux/Windows: Ctrl+O, Ctrl+R, Ctrl+Q)

โหมด **Syntax** ใน diff (diff ตาม syntax ของภาษา) ใช้ [difftastic](https://difftastic.wilfred.me.uk) ต้องลงเพิ่ม: `brew install difftastic` (Linux/Windows: `cargo install difftastic` หรือ package manager) (หรือชี้ path เองด้วย env `FUJI_DIFFT`)

### ใช้เป็น git difftool / mergetool

```sh
fuji setup              # ตั้งใน ~/.gitconfig (--local = repo นี้, --dry-run = ดูคำสั่งก่อน)
git difftool            # เปิด diff ทีละไฟล์ใน window ของ Fuji (git difftool -d = ทั้ง folder)
git mergetool           # ตอน merge conflict: เปิด conflict view, Mark Resolved = บันทึกแล้วไปไฟล์ถัดไป
fuji uninstall          # คืนค่า diff.tool / merge.tool เดิม
```

`fuji setup` เขียน path ของ binary ที่รันอยู่ลง git config ถ้าย้ายแอป (เช่นจาก `target/debug` ไป `/Applications/Fuji.app`) ให้รัน `fuji setup` ใหม่จากที่ใหม่
ปิด window โดยไม่ Mark Resolved = exit 1 (git ถือว่ายังไม่ resolve) ถ้าไม่มีหน้าจอ (SSH) difftool จะพิมพ์ diff ใน terminal แทน
เรียกตรงได้ด้วย: `fuji difftool A B`, `fuji mergetool --base B --local L --remote R --merged M` (รับรูปแบบ argument แบบ KDiff3 และ Meld ด้วย ดู `fuji mergetool --help`)
### Theme ของตัวเอง

วางไฟล์ JSON ไว้ที่ `~/Library/Application Support/fuji/themes/` (Linux `~/.config/fuji/themes/`, Windows `%APPDATA%\fuji\themes\`) (Settings ▸ General ▸ Reveal Themes Folder) รูปแบบเดียวกับ `crates/app/assets/fuji-theme.json` คือ theme set ของ gpui-component ที่มี `"themes": [{ "name", "mode": "light"|"dark", "colors": {...} }]` แล้วเลือกใน Settings ▸ General ▸ Light theme / Dark theme แก้ไฟล์แล้ว save โหลดใหม่ทันที ไฟล์ที่ parse ไม่ผ่านจะขึ้นชื่อไฟล์กับ error ใน Settings และ notification สีของ git state (เพิ่ม/ลบ/conflict, lane ใน graph) ไม่เปลี่ยนตาม theme เพื่อให้อ่านได้สำหรับคนตาบอดสีแดง-เขียว

ตัวอย่าง: `examples/themes/gruvbox.json` (Gruvbox Dark + Gruvbox Light, palette จาก [morhetz/gruvbox](https://github.com/morhetz/gruvbox)) copy ไปไว้ในโฟลเดอร์ themes แล้วเลือกได้เลย

### Crash report

ถ้าแอป panic จะเขียน `crash-<เวลา>.log` (message, ตำแหน่ง, thread, backtrace, version, OS) ไว้ที่ `~/Library/Application Support/fuji/logs/` (Linux `~/.config/fuji/logs/`, Windows `%APPDATA%\fuji\logs\`) ส่วน error ที่ไม่ทำให้แอปปิด (git operation ที่ fail, `log::error!`) ไปอยู่ใน `errors.log` ในโฟลเดอร์เดียวกัน (token ใน URL ถูกซ่อน) เปิดครั้งถัดไปหลังปิดผิดปกติจะขึ้นหน้าต่างแสดง report พร้อมปุ่ม Open Logs Folder และ Copy Report ไม่มีการส่งอะไรออกไปเอง

## fuji-tui (terminal)

fuji เวอร์ชัน terminal ใช้ engine `git-core` ตัวเดียวกัน ไม่ต้องใช้ GPUI

```sh
cargo run -p fuji-tui -- ~/path/to/repo
cargo install --path crates/tui   # ติดตั้ง binary fuji-tui
```

หรือโหลด `fuji-tui-<version>-<os>-<arch>` จากหน้า Release (Mac sign + notarize แล้ว)

แท็บ `1` Log (graph, commit details, checkout/branch/tag/merge/rebase/revert/cherry-pick) `2` Status (stage/unstage ทั้งไฟล์, ทีละ hunk, ทีละบรรทัด, commit/amend, conflict ours/theirs) `3` Branches `4` Stash `5` Worktrees, `f`/`p`/`P` fetch/pull/push, `z`/`Z` undo/redo, `?` ดู key ทั้งหมด สถานะใช้ตัวอักษรและสัญลักษณ์ (`M A D ?`, `+ -`, `↑↓`) ไม่ใช่แค่สีแดง/เขียว, `NO_COLOR=1` ปิดสี

## Test

```sh
cargo test -p git-core
cargo test -p fuji-tui
```

## โครงสร้าง

- `crates/git-core` engine เรียก `git` CLI: refs, log, graph, status, diff, staging ระดับบรรทัด, commit/amend/reword, branch, merge/rebase, interactive rebase, conflict, stash, remote, worktree, undo/redo, askpass, signed-commit verification, Git LFS
- `crates/app` แอป GPUI (binary `fuji`)
- `crates/tui` แอป terminal ratatui (binary `fuji-tui`)
