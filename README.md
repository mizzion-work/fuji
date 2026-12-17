# fuji

Git client สำหรับ macOS เขียนด้วย Rust + [GPUI](https://github.com/zed-industries/gpui) เน้น review และ merge worktree ที่ agent ทำไว้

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

### App icon และ Fuji.app

`cargo run` ตั้ง Dock icon ให้เองตอนเปิด ถ้าอยากได้แอปจริง (ลากเข้า /Applications ได้):

```sh
sh tools/bundle.sh            # หรือ sh tools/bundle.sh --features runtime_shaders
open target/release/Fuji.app
```

Fuji อัปเดตตัวเองจาก GitHub Releases (channel Stable/Beta ใน Settings ▸ General) วิธีออก release และ secrets ที่ต้องใส่ดูที่ [docs/releasing.md](docs/releasing.md)

icon ต้นฉบับอยู่ที่ `crates/app/assets/icon/fuji.svg` แก้แล้วรัน `sh tools/make-icon.sh` (ต้องมี `cargo install resvg`) เพื่อสร้าง `Fuji.icns` กับ `fuji-1024.png` ใหม่

Shortcuts: ⌘O เปิด repo, ⌘R refresh, ⌘Q ออก

โหมด **Syntax** ใน diff (diff ตาม syntax ของภาษา) ใช้ [difftastic](https://difftastic.wilfred.me.uk) ต้องลงเพิ่ม: `brew install difftastic` (หรือชี้ path เองด้วย env `FUJI_DIFFT`)

## Test

```sh
cargo test -p git-core
```

## โครงสร้าง

- `crates/git-core` engine เรียก `git` CLI: refs, log, graph, status, diff, staging ระดับบรรทัด, commit/amend/reword, branch, merge/rebase, interactive rebase, conflict, stash, remote, worktree, undo/redo, askpass, signed-commit verification, Git LFS
- `crates/app` แอป GPUI (binary `fuji`)
