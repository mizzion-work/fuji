# git-tool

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
cargo run -p git-tool -- ~/path/to/repo
```

ถ้าไม่อยากลง Xcode เต็ม: `cargo run -p git-tool --features runtime_shaders -- ~/path/to/repo` (compile shader ตอนเปิดแอปแทน)

Shortcuts: ⌘O เปิด repo, ⌘R refresh, ⌘Q ออก

## Test

```sh
cargo test -p git-core
```

## โครงสร้าง

- `crates/git-core` อ่าน/เขียน git ไม่มี UI
- `crates/app` แอป GPUI (binary `git-tool`)
