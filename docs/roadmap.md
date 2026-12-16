# fuji roadmap: เป้าหมาย feature เท่า Adar

เขียนเองทั้งหมด ไม่ copy code จาก Adar (MIT) หรือ GitComet (AGPL)

| Milestone | เนื้อหา | สถานะ |
|---|---|---|
| M1 | Skeleton: GPUI window + worktree list | ✅ |
| M2 | git engine (`crates/git-core`) ครบทุก operation, 187 tests บน Linux | ✅ |
| M3 | App shell: repo tabs, sidebar (branches/remotes/tags/stashes/worktrees), commit graph, diff unified/side-by-side, staging file/hunk/line, commit box + amend, command palette | กำลังทำ |
| M4 | Conflict tool, visual interactive rebase, drag-to-merge/rebase, undo/redo, file history + blame | |
| M5 | Built-in terminal, file editor, markdown preview | |
| M6 | PR review: GitHub, GitLab, Bitbucket, Azure DevOps | |
| M7 | Tab groups, background fetch, menu bar icon, `fuji` CLI command | |

## สิ่งที่ยังไม่ได้ทดสอบบน Mac

ทุกอย่างที่เป็น UI build และ test บน Linux เท่านั้น (`cargo check`) ยังไม่เคยเปิดบน macOS
