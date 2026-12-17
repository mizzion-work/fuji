# fuji roadmap: goal is feature parity with Adar

Everything is written from scratch; no code is copied from Adar (MIT) or GitComet (AGPL).

| Milestone | Contents | Status |
|---|---|---|
| M1 | Skeleton: GPUI window + worktree list | ✅ |
| M2 | git engine (`crates/git-core`) with every operation | ✅ |
| M3 | App shell: repo tabs, sidebar (branches/remotes/tags/stashes/worktrees), commit graph, diff unified/side-by-side, staging file/hunk/line, commit box + amend, command palette, file history + blame | ✅ |
| M4 | Conflict tool, visual interactive rebase, drag-to-merge, undo/redo, persistence | ✅ |
| M5 | Built-in terminal + agent terminal (profiles, one worktree per agent, overview), file browser + editor (syntect highlight), markdown preview, Quick Open | ✅ |
| M6 | PR review: GitHub, GitLab, Bitbucket Cloud, Azure DevOps (`crates/forge`), list/detail/checks/threads/review/merge/checkout/create | ✅ |
| M7 | Tab groups, background fetch, settings (⌘,), clone, `fuji` CLI + single instance | ✅ |


## Testing

Development and the automated tests run on Linux; CI builds and tests Linux and Windows. Fuji 1.0.0 shipped for macOS
(signed and notarized), Linux and Windows. PR providers have only been tested against a mock server, never against
the real GitHub/GitLab/Bitbucket/Azure.

## Known gaps

- Terminal: doesn't send mouse events to vim/tmux, no page for editing agent profiles (edit `terminal.json`)
- GitLab: "request changes" isn't possible through the API (posts a comment and notifies instead)
- Review threads in the diff show as a one-line badge; the full text is in the panel below
- Split diff has no horizontal scroll and no image swipe

## M8 — UI polish ✅
Fuji Light/Dark palettes (slate surfaces, indigo accent; git-state colours unchanged), Lucide git icons (`icons.rs`), shared `ui.rs` helpers, main toolbar (Fetch/Pull/Push with counts, Branch, Stash, Pop, Undo/Redo, Graph/Files/PRs segmented control, Terminal, Palette, Settings), new tab bar and status bar, restyled sidebar, working copy, commit box, graph (16px lanes, author avatars, ref chips), commit details, PR views, diff toolbar and hunks, conflict resolver, rebase editor, blame, file history, dialogs, settings, palette.
Checked by screenshots on Linux (Xvfb + lavapipe, DejaVu fonts): `scripts`-style harness `shot.sh` + `mkdemo.sh`. Not yet compared on a Mac (SF Pro metrics, Retina hairlines).
Fixed on the way: Settings (⌘,) and the conflict resolver opened from the palette panicked with "already being updated".
