//! "Save changes to these N files?" when a repository tab, a window or the
//! app closes with unsaved editor tabs.
//!
//! The decisions are plain functions and a small queue, tested without a
//! window: [`resolve`] (what an answer and its saves mean for the tab),
//! [`ConfirmQueue`] (which tabs to ask about, in what order, and where to
//! stop), and the dialog text ([`prompt_title`], [`file_list_lines`]). The
//! dialog itself is [`ask`], which returns a future so callers can await the
//! answer inside a spawned task.

use std::cell::Cell;
use std::collections::VecDeque;
use std::future::Future;
use std::path::Path;
use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::{App, ParentElement as _, SharedString, Styled as _, Window, div, px};

use super::document::{self, Stamp};

/// How many file names the dialog lists before "and N more".
pub const LIST_LIMIT: usize = 8;

/// The user's answer to the unsaved-files dialog.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnsavedChoice {
    SaveAll,
    DontSave,
    Cancel,
}

/// A file that could not be written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SaveFailure {
    /// Repo-relative path.
    pub path: String,
    pub error: String,
}

/// What happens to the tab (or window, or app) after the answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Resolution {
    /// Close it.
    Proceed,
    /// Keep it open and stop.
    Keep,
}

/// Decides from the answer and, for Save All, the saves that failed. A
/// failed save keeps the tab (like Cancel), so nothing is lost.
pub fn resolve(choice: UnsavedChoice, failures: &[SaveFailure]) -> Resolution {
    match choice {
        UnsavedChoice::SaveAll if failures.is_empty() => Resolution::Proceed,
        UnsavedChoice::SaveAll => Resolution::Keep,
        UnsavedChoice::DontSave => Resolution::Proceed,
        UnsavedChoice::Cancel => Resolution::Keep,
    }
}

/// Error text for failed saves, one line per file.
pub fn failure_text(failures: &[SaveFailure]) -> String {
    failures
        .iter()
        .map(|f| format!("Couldn't save {}: {}", f.path, f.error))
        .collect::<Vec<_>>()
        .join("\n")
}

/// "1 unsaved file" / "3 unsaved files".
pub fn unsaved_label(n: usize) -> String {
    if n == 1 {
        "1 unsaved file".into()
    } else {
        format!("{n} unsaved files")
    }
}

/// Dialog title: `Save changes to 2 files in fuji?`.
pub fn prompt_title(n: usize, repo: &str) -> String {
    let files = if n == 1 {
        "1 file".to_string()
    } else {
        format!("{n} files")
    };
    if repo.is_empty() {
        format!("Save changes to {files}?")
    } else {
        format!("Save changes to {files} in {repo}?")
    }
}

/// The listed files: the first [`LIST_LIMIT`], then "and N more".
pub fn file_list_lines(files: &[String]) -> Vec<String> {
    let mut lines: Vec<String> = files.iter().take(LIST_LIMIT).cloned().collect();
    if files.len() > LIST_LIMIT {
        lines.push(format!("and {} more", files.len() - LIST_LIMIT));
    }
    lines
}

/// One file of [`write_all`]: (tab id, repo-relative path, text).
pub type SaveJob = (u64, String, String);
/// A written file: (tab id, text written, new stamp).
pub type Saved = (u64, String, Stamp);

/// Writes each job under `workdir` with [`document::save_atomic`] and
/// splits the results into written files and failures (blocking; run it on
/// the background executor).
pub fn write_all(workdir: &Path, jobs: Vec<SaveJob>) -> (Vec<Saved>, Vec<(u64, SaveFailure)>) {
    let mut saved = Vec::new();
    let mut failures = Vec::new();
    for (id, path, text) in jobs {
        match document::save_atomic(&workdir.join(&path), text.as_bytes()) {
            Ok(stamp) => saved.push((id, text, stamp)),
            Err(e) => failures.push((
                id,
                SaveFailure {
                    path,
                    error: e.to_string(),
                },
            )),
        }
    }
    (saved, failures)
}

/// Asks about several tabs one after another, in the order given. Clean
/// tabs need no question; the first Cancel (or failed save) stops the
/// queue: that tab and every later one stay.
///
/// Drive it with [`ConfirmQueue::next_question`] / [`ConfirmQueue::answer`],
/// then read [`ConfirmQueue::finish`].
#[derive(Debug)]
pub struct ConfirmQueue<T> {
    items: VecDeque<(T, bool)>,
    asking: Option<T>,
    approved: Vec<T>,
    cancelled: bool,
}

/// The result of a [`ConfirmQueue`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Confirmed<T> {
    /// Items that may close, in order (all of them unless cancelled).
    pub approved: Vec<T>,
    pub cancelled: bool,
}

impl<T: Clone> ConfirmQueue<T> {
    /// `items`: each item with whether it has unsaved files.
    pub fn new(items: impl IntoIterator<Item = (T, bool)>) -> Self {
        Self {
            items: items.into_iter().collect(),
            asking: None,
            approved: Vec::new(),
            cancelled: false,
        }
    }

    /// Whether any item will need a question.
    pub fn needs_prompt(&self) -> bool {
        self.items.iter().any(|(_, dirty)| *dirty)
    }

    /// Approves clean items up to the next dirty one and returns it, or
    /// `None` when the queue is done (or cancelled).
    pub fn next_question(&mut self) -> Option<T> {
        if self.cancelled {
            return None;
        }
        debug_assert!(self.asking.is_none(), "answer the previous question first");
        while let Some((item, dirty)) = self.items.pop_front() {
            if dirty {
                self.asking = Some(item.clone());
                return Some(item);
            }
            self.approved.push(item);
        }
        None
    }

    /// Records the answer to the last question.
    pub fn answer(&mut self, resolution: Resolution) {
        let Some(item) = self.asking.take() else {
            return;
        };
        match resolution {
            Resolution::Proceed => self.approved.push(item),
            Resolution::Keep => {
                self.cancelled = true;
                self.items.clear();
            }
        }
    }

    pub fn finish(self) -> Confirmed<T> {
        Confirmed {
            approved: self.approved,
            cancelled: self.cancelled,
        }
    }
}

/// Shows the dialog listing `files` (repo-relative) of repository `repo`
/// with Save All / Don't Save / Cancel. Closing the dialog any other way
/// (Escape, the close button) answers Cancel.
pub fn ask(
    repo: &str,
    files: &[String],
    window: &mut Window,
    cx: &mut App,
) -> impl Future<Output = UnsavedChoice> + use<> {
    let (tx, rx) = futures::channel::oneshot::channel::<UnsavedChoice>();
    let tx = Rc::new(Cell::new(Some(tx)));
    let title: SharedString = prompt_title(files.len(), repo).into();
    let lines: Vec<SharedString> = file_list_lines(files)
        .into_iter()
        .map(SharedString::from)
        .collect();
    let more = files.len() > LIST_LIMIT;
    window.open_dialog(cx, move |dialog, _, cx| {
        let reply = {
            let tx = tx.clone();
            move |choice: UnsavedChoice| {
                if let Some(tx) = tx.take() {
                    let _ = tx.send(choice);
                }
            }
        };
        let (on_close, on_cancel, on_discard, on_save) =
            (reply.clone(), reply.clone(), reply.clone(), reply);
        let muted = cx.theme().muted_foreground;
        let last = lines.len().saturating_sub(1);
        dialog
            .title(title.clone())
            .w(px(480.))
            .child(
                v_flex()
                    .gap_2()
                    .child(
                        div()
                            .text_sm()
                            .child("Your changes will be lost if you don't save them."),
                    )
                    .child(
                        v_flex()
                            .gap_0p5()
                            .pl_2()
                            .text_xs()
                            .font_family(cx.theme().mono_font_family.clone())
                            .children(lines.iter().enumerate().map(|(i, l)| {
                                let row = div().child(l.clone());
                                if more && i == last {
                                    row.text_color(muted)
                                } else {
                                    row
                                }
                            })),
                    ),
            )
            .on_close(move |_, _, _| on_close(UnsavedChoice::Cancel))
            .footer(
                h_flex()
                    .justify_end()
                    .gap_2()
                    .child(Button::new("unsaved-cancel").label("Cancel").on_click(
                        move |_, window, cx| {
                            on_cancel(UnsavedChoice::Cancel);
                            window.close_dialog(cx);
                        },
                    ))
                    .child(Button::new("unsaved-discard").label("Don't Save").on_click(
                        move |_, window, cx| {
                            on_discard(UnsavedChoice::DontSave);
                            window.close_dialog(cx);
                        },
                    ))
                    .child(
                        Button::new("unsaved-save")
                            .primary()
                            .label("Save All")
                            .on_click(move |_, window, cx| {
                                on_save(UnsavedChoice::SaveAll);
                                window.close_dialog(cx);
                            }),
                    ),
            )
    });
    // A dialog dropped without an answer counts as Cancel.
    async move { rx.await.unwrap_or(UnsavedChoice::Cancel) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fail(p: &str) -> SaveFailure {
        SaveFailure {
            path: p.into(),
            error: "Permission denied".into(),
        }
    }

    #[test]
    fn write_all_reports_failures() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), "old").unwrap();
        // A regular file where a folder should be: the save can't succeed.
        std::fs::write(dir.path().join("blocker"), "x").unwrap();
        let jobs = vec![
            (1, "a.txt".to_string(), "new".to_string()),
            (2, "blocker/b.txt".to_string(), "b".to_string()),
            (3, "sub/c.txt".to_string(), "c".to_string()),
        ];
        let (saved, failures) = write_all(dir.path(), jobs);
        assert_eq!(
            saved
                .iter()
                .map(|(id, t, _)| (*id, t.as_str()))
                .collect::<Vec<_>>(),
            vec![(1, "new"), (3, "c")]
        );
        assert_eq!(failures.len(), 1);
        assert_eq!(failures[0].0, 2);
        assert_eq!(failures[0].1.path, "blocker/b.txt");
        assert!(!failures[0].1.error.is_empty());
        assert_eq!(
            std::fs::read_to_string(dir.path().join("a.txt")).unwrap(),
            "new"
        );
        assert_eq!(
            std::fs::read_to_string(dir.path().join("sub/c.txt")).unwrap(),
            "c"
        );
        let f: Vec<SaveFailure> = failures.into_iter().map(|(_, f)| f).collect();
        assert_eq!(
            resolve(UnsavedChoice::SaveAll, &f),
            Resolution::Keep,
            "a failed save keeps the tab"
        );
    }

    #[test]
    fn resolutions() {
        use UnsavedChoice::*;
        assert_eq!(resolve(SaveAll, &[]), Resolution::Proceed);
        assert_eq!(resolve(SaveAll, &[fail("a.rs")]), Resolution::Keep);
        assert_eq!(resolve(DontSave, &[]), Resolution::Proceed);
        assert_eq!(resolve(Cancel, &[]), Resolution::Keep);
        assert_eq!(
            failure_text(&[fail("a.rs"), fail("b/c.md")]),
            "Couldn't save a.rs: Permission denied\nCouldn't save b/c.md: Permission denied"
        );
    }

    #[test]
    fn dialog_text() {
        assert_eq!(prompt_title(1, "fuji"), "Save changes to 1 file in fuji?");
        assert_eq!(prompt_title(3, "fuji"), "Save changes to 3 files in fuji?");
        assert_eq!(prompt_title(2, ""), "Save changes to 2 files?");
        assert_eq!(unsaved_label(1), "1 unsaved file");
        assert_eq!(unsaved_label(4), "4 unsaved files");

        let few: Vec<String> = (1..=3).map(|i| format!("src/f{i}.rs")).collect();
        assert_eq!(file_list_lines(&few), few);
        let exact: Vec<String> = (1..=LIST_LIMIT).map(|i| format!("f{i}")).collect();
        assert_eq!(file_list_lines(&exact).len(), LIST_LIMIT);
        assert!(
            !file_list_lines(&exact)
                .iter()
                .any(|l| l.starts_with("and "))
        );
        let many: Vec<String> = (1..=11).map(|i| format!("f{i}")).collect();
        let lines = file_list_lines(&many);
        assert_eq!(lines.len(), LIST_LIMIT + 1);
        assert_eq!(lines[0], "f1");
        assert_eq!(lines[LIST_LIMIT - 1], "f8");
        assert_eq!(lines[LIST_LIMIT], "and 3 more");
        assert!(file_list_lines(&[]).is_empty());
    }

    /// Runs a queue with scripted answers; returns (questions asked, result).
    fn run(
        items: Vec<(&'static str, bool)>,
        answers: &[Resolution],
    ) -> (Vec<&'static str>, Confirmed<&'static str>) {
        let mut q = ConfirmQueue::new(items);
        let mut asked = Vec::new();
        let mut answers = answers.iter();
        while let Some(item) = q.next_question() {
            asked.push(item);
            q.answer(*answers.next().expect("unexpected question"));
        }
        (asked, q.finish())
    }

    #[test]
    fn queue_without_dirty_tabs_asks_nothing() {
        let q = ConfirmQueue::new(vec![("a", false), ("b", false)]);
        assert!(!q.needs_prompt());
        let (asked, done) = run(vec![("a", false), ("b", false)], &[]);
        assert!(asked.is_empty());
        assert_eq!(done.approved, vec!["a", "b"]);
        assert!(!done.cancelled);
    }

    #[test]
    fn queue_asks_dirty_tabs_in_order() {
        use Resolution::*;
        let items = vec![("a", true), ("b", false), ("c", true), ("d", false)];
        assert!(ConfirmQueue::new(items.clone()).needs_prompt());
        let (asked, done) = run(items, &[Proceed, Proceed]);
        assert_eq!(asked, vec!["a", "c"]);
        assert_eq!(done.approved, vec!["a", "b", "c", "d"]);
        assert!(!done.cancelled);
    }

    #[test]
    fn cancel_stops_the_queue() {
        use Resolution::*;
        let items = vec![
            ("a", false),
            ("b", true),
            ("c", true),
            ("d", false),
            ("e", true),
        ];
        let (asked, done) = run(items, &[Proceed, Keep]);
        // e is never asked; c and everything after it stay.
        assert_eq!(asked, vec!["b", "c"]);
        assert_eq!(done.approved, vec!["a", "b"]);
        assert!(done.cancelled);

        let (asked, done) = run(vec![("x", true), ("y", false)], &[Keep]);
        assert_eq!(asked, vec!["x"]);
        assert!(done.approved.is_empty());
        assert!(done.cancelled);
    }

    #[test]
    fn save_failure_counts_as_cancel_in_the_queue() {
        let items = vec![("a", true), ("b", true)];
        let first = resolve(UnsavedChoice::SaveAll, &[fail("a.rs")]);
        let (asked, done) = run(items, &[first]);
        assert_eq!(asked, vec!["a"]);
        assert!(done.cancelled);
        assert!(done.approved.is_empty());
    }
}
