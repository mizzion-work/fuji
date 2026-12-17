# fuji roadmap: เป้าหมาย feature เท่า Adar

เขียนเองทั้งหมด ไม่ copy code จาก Adar (MIT) หรือ GitComet (AGPL)

| Milestone | เนื้อหา | สถานะ |
|---|---|---|
| M1 | Skeleton: GPUI window + worktree list | ✅ |
| M2 | git engine (`crates/git-core`) ครบทุก operation | ✅ |
| M3 | App shell: repo tabs, sidebar (branches/remotes/tags/stashes/worktrees), commit graph, diff unified/side-by-side, staging file/hunk/line, commit box + amend, command palette, file history + blame | ✅ |
| M4 | Conflict tool, visual interactive rebase, drag-to-merge, undo/redo, persistence | ✅ |
| M5 | Built-in terminal + agent terminal (profiles, worktree ต่อ agent, overview), file browser + editor (syntect highlight), markdown preview, Quick Open | ✅ |
| M6 | PR review: GitHub, GitLab, Bitbucket Cloud, Azure DevOps (`crates/forge`), list/detail/checks/threads/review/merge/checkout/create | ✅ |
| M7 | Tab groups, background fetch, settings (⌘,), clone, `fuji` CLI + single instance | ✅ (ไม่มี menu bar icon: GPUI 0.3 ไม่มี API) |

Tests บน Linux: git-core 207, forge 73, app 295

## สิ่งที่ยังไม่ได้ทดสอบบน Mac

UI ทั้งหมด build และ test บน Linux เท่านั้น ยังไม่เคยเปิดบน macOS: การวาดหน้าจอ, ปุ่มลัด, drag, Keychain, admin prompt ตอนติดตั้ง CLI, shell ของ macOS ใน terminal
PR providers ทดสอบกับ mock server เท่านั้น ยังไม่เคยเรียก GitHub/GitLab/Bitbucket/Azure จริง

## ช่องว่างที่รู้แล้ว

- Terminal: ไม่มี IME (ภาษาไทย/ญี่ปุ่นพิมพ์ไม่ได้), ไม่ส่ง mouse event ให้ vim/tmux, ไม่มีหน้าแก้ agent profile (แก้ `terminal.json`)
- Editor: ปิด repo tab หรือ quit ไม่เตือนไฟล์ที่ยังไม่ save
- GitLab: "request changes" ผ่าน API ไม่ได้ (โพสต์ comment แล้วแจ้ง)
- Review threads ใน diff แสดงเป็น badge บรรทัดเดียว ข้อความเต็มอยู่ใน panel ด้านล่าง
- Split diff ไม่มี horizontal scroll, ไม่มี image swipe

## M8 — UI polish ✅
Fuji Light/Dark palettes (slate surfaces, indigo accent; git-state colours unchanged), Lucide git icons (`icons.rs`), shared `ui.rs` helpers, main toolbar (Fetch/Pull/Push with counts, Branch, Stash, Pop, Undo/Redo, Graph/Files/PRs segmented control, Terminal, Palette, Settings), new tab bar and status bar, restyled sidebar, working copy, commit box, graph (16px lanes, author avatars, ref chips), commit details, PR views, diff toolbar and hunks, conflict resolver, rebase editor, blame, file history, dialogs, settings, palette.
Checked by screenshots on Linux (Xvfb + lavapipe, DejaVu fonts): `scripts`-style harness `shot.sh` + `mkdemo.sh`. Not yet compared on a Mac (SF Pro metrics, Retina hairlines).
Fixed on the way: Settings (⌘,) and the conflict resolver opened from the palette panicked with "already being updated".
