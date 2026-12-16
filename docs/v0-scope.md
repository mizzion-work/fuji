# git-tool v0: scope และ architecture

เป้าหมาย v0: เปิด repo เดียว แล้ว review และ merge worktree ที่ agent แต่ละตัวทำไว้ จบในแอปเดียว ไม่ต้องสลับไป terminal

## สถานะ GPUI (เช็ค 2026-12-16)

- **gpui 0.3.0 อยู่บน crates.io แล้ว** (ออก 2026-12-09) repo แยกออกมาเป็น `zed-industries/gpui` ไม่ต้อง git dependency ชี้ไป repo ของ Zed อีกต่อไป
- เลือก platform ผ่าน crate `gpui_platform` (`gpui_platform::application()`)
- License: Apache-2.0
- ยัง pre-1.0 README เขียนชัดว่า release ถัดไปอาจ break API ให้ pin `=0.3.0` ไว้
- ไม่มี MSRV ต้องใช้ Rust stable ล่าสุด (1.97 compile `gpui-macros` ไม่ผ่าน, 1.100 ผ่าน)
- macOS: ต่ำสุด 12.0, build ปกติเรียก `xcrun metal` จึงต้องมี Xcode พร้อม Metal toolchain หรือเปิด feature `runtime_shaders` ถ้ามีแค่ Command Line Tools
- **gpui-kit 1.0** (Longbridge, Apache-2.0, ออก 2026-12-14) pin gpui 0.3.0 ให้ มี component 75+ ตัว รวม virtual list, data table, dock/resizable panels, text input, code editor (tree-sitter) ใช้จริงใน Longbridge Pro

แหล่งที่มา: crates.io API ของ `gpui`, `gpui_platform`, `gpui-component`, `gpui-kit`; README ของ github.com/zed-industries/gpui และ github.com/longbridge/gpui-kit; `build.rs` ของ `gpui_platform_apple` 0.3.0

## ตัดสินใจแล้ว

| เรื่อง | เลือก | เหตุผล |
|---|---|---|
| UI | gpui 0.3.0 + gpui-kit 1.0 (เริ่มใช้ตอนทำ staging/commit) | ได้ text input, resizable panel, virtual list ไม่ต้องเขียนเอง |
| Git reads | `gix` สำหรับ log, graph, status, diff | เร็ว ไม่ต้อง spawn process ต่อ commit |
| Git writes | system `git` CLI | hooks, SSH, credential helper, GPG signing ทำงานเหมือน terminal |
| Worktree list | `git worktree list --porcelain` (มีใน skeleton แล้ว) | output นิ่ง มี locked/prunable ครบ |
| Lock | ทุก read ใส่ `GIT_OPTIONAL_LOCKS=0` | ไม่แย่ง `index.lock` กับ agent ที่กำลัง commit |
| สี | ไม่ใช้คู่แดง/เขียว, สถานะมี label เป็นตัวหนังสือเสมอ | diff ใช้ น้ำเงิน (เพิ่ม) / ส้ม (ลบ) |

## Architecture

```
crates/
  git-core/   ไม่มี UI type เลย: repo, worktree, log, status, diff, writes
  app/        GPUI views + state
```

- **git-core** คืน struct ธรรมดา (`Worktree`, `Commit`, `FileStatus`, `Hunk`) ทุก call เป็น sync และถูกเรียกผ่าน `cx.background_spawn` เท่านั้น
- **app** ถือ state ต่อ repo ใน `Entity<RepoState>`; view แต่ละตัว (sidebar, graph, diff, commit box) subscribe entity นี้
- **Refresh**: watch `.git` และ worktree dirs ด้วย `notify` แล้ว debounce 200ms ก่อน reload; v0 skeleton ยังเป็นปุ่ม Refresh / ⌘R
- **Writes** ผ่าน job queue เดียวต่อ repo เพื่อไม่ให้ 2 คำสั่ง git ชนกัน แสดง stderr เต็มเมื่อพัง

## v0 scope

1. **Repo + worktree sidebar** — เปิด repo (⌘O / argv), list worktree พร้อม branch, จำนวนไฟล์ที่เปลี่ยน, ahead/behind เทียบ base branch, locked ✅ (ส่วน ahead/behind ยังไม่ทำ)
2. **Commit list ต่อ worktree** — commit ที่อยู่ใน branch นั้นแต่ยังไม่อยู่ใน base (`base..branch`) แบบ virtual list
3. **Commit graph** — lane graph วาดด้วย canvas ของ GPUI สำหรับ all branches, virtualized ตั้งแต่แรก
4. **Diff view** — unified diff ต่อไฟล์, ทั้ง working tree และ commit ที่เลือก, syntax highlight ด้วย tree-sitter ของ gpui-kit
5. **Staging** — stage/unstage ทั้งไฟล์และทีละ hunk (`git apply --cached`)
6. **Commit** — กล่อง message + ⌘Enter, ใช้ `git commit` จริง
7. **Merge worktree เข้า base** — ปุ่ม Merge บน worktree: เช็คว่า base สะอาด, รัน `git merge --no-ff <branch>` ใน main worktree, ถ้า conflict แสดงรายชื่อไฟล์ + ปุ่ม Abort; หลัง merge เสนอ remove worktree + ลบ branch (ถามก่อนเสมอ)

นอก v0 แต่ต้องคิดเผื่อ: diff ต้องรองรับไฟล์ใหญ่ (virtualize บรรทัด) และ repo ที่มี commit หลักแสนตั้งแต่แรก

## Later

- Line-level staging
- Conflict resolver แบบ 3-way
- Interactive rebase / squash ก่อน merge
- Push/fetch/PR (GitHub API)
- Undo (เก็บ reflog snapshot ก่อนทุก write)
- Terminal ในแอป, เปิด worktree ใน editor
- หลาย repo ใน window เดียว
- Signing + notarization สำหรับแจกจ่าย

## Milestones

1. ✅ Skeleton: window + worktree list (ไฟล์นี้)
2. ย้ายไป gpui-kit layout (resizable 3 panes) + file watcher
3. git-core: status + diff ด้วย gix → diff view
4. Staging + commit
5. Commit list + graph
6. Merge flow
