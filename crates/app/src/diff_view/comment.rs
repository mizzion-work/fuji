//! Review comments on selected diff lines, for an agent: which file and
//! lines the selection covers ([`target`]) and the message that carries a
//! comment on them ([`message`]). Pure and unit-tested; the live diff sends
//! the message to the worktree's agent (`RepoView::send_to_agent`).

use git_core::diff::{DiffLine, FileDiff, LineKind};

use super::rows::{Row, RowSelection, Side};

/// At most this many selected lines are quoted in a message.
pub const MAX_QUOTED: usize = 20;

/// The lines a comment is about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommentTarget {
    /// New path; the old one when only removed lines are selected.
    pub path: String,
    /// First and last line (1-based), in the new file unless `removed`.
    pub first: u32,
    pub last: u32,
    /// Only removed lines are selected: the numbers count in the old file.
    pub removed: bool,
    /// The selected lines as the diff shows them: `+`, `-` or a space,
    /// then the text.
    pub quoted: Vec<String>,
}

impl CommentTarget {
    /// `src/main.rs:12` or `src/main.rs:12-18`.
    pub fn location(&self) -> String {
        if self.first == self.last {
            format!("{}:{}", self.path, self.first)
        } else {
            format!("{}:{}-{}", self.path, self.first, self.last)
        }
    }

    /// How many lines are selected.
    pub fn line_count(&self) -> usize {
        self.quoted.len()
    }
}

/// The file lines `sel` covers, in the first file it touches (a selection
/// across files comments on the first one). `None` when it holds no line
/// (headers, notices, markers only).
pub fn target(files: &[FileDiff], rows: &[Row], sel: &RowSelection) -> Option<CommentTarget> {
    let line = |file: usize, hunk: usize, i: usize| -> Option<&DiffLine> {
        files.get(file)?.hunks.get(hunk)?.lines.get(i)
    };
    let mut picked: Vec<&DiffLine> = Vec::new();
    let mut in_file: Option<usize> = None;
    for r in sel.rows(rows.len()) {
        let (file, l) = match rows[r] {
            Row::Line {
                file,
                hunk,
                line: i,
            } => (file, line(file, hunk, i)),
            Row::Split {
                file,
                hunk,
                left,
                right,
            } => {
                let pick = match sel.side {
                    Side::Old => left,
                    Side::New => right,
                    Side::Both => right.or(left),
                };
                (file, pick.and_then(|i| line(file, hunk, i)))
            }
            _ => continue,
        };
        let Some(l) = l else { continue };
        match in_file {
            None => in_file = Some(file),
            Some(f) if f != file => break,
            Some(_) => {}
        }
        picked.push(l);
    }
    let f = files.get(in_file?)?;
    let new: Vec<u32> = picked.iter().filter_map(|l| l.new_no).collect();
    let (numbers, removed) = if new.is_empty() {
        (picked.iter().filter_map(|l| l.old_no).collect(), true)
    } else {
        (new, false)
    };
    let first = *numbers.iter().min()?;
    let last = *numbers.iter().max()?;
    let quoted = picked
        .iter()
        .map(|l| {
            let mark = match l.kind {
                LineKind::Added => '+',
                LineKind::Removed => '-',
                _ => ' ',
            };
            let text = l.text.strip_suffix('\r').unwrap_or(&l.text);
            format!("{mark} {text}")
        })
        .collect();
    Some(CommentTarget {
        path: if removed {
            f.old_path.clone()
        } else {
            f.new_path.clone()
        },
        first,
        last,
        removed,
        quoted,
    })
}

/// The text an agent gets for `body` on `target`: where, the quoted lines
/// (at most [`MAX_QUOTED`]), then the comment.
pub fn message(target: &CommentTarget, body: &str) -> String {
    let mut s = format!("Review comment on {}", target.location());
    if target.removed {
        s.push_str(" (removed lines, old numbering)");
    }
    s.push_str(":\n");
    for q in target.quoted.iter().take(MAX_QUOTED) {
        s.push_str("> ");
        s.push_str(q.trim_end());
        s.push('\n');
    }
    if target.quoted.len() > MAX_QUOTED {
        s.push_str(&format!(
            "> … {} more lines\n",
            target.quoted.len() - MAX_QUOTED
        ));
    }
    s.push('\n');
    s.push_str(body.trim());
    s
}

#[cfg(test)]
mod tests {
    use super::super::rows::{Layout, build_rows};
    use super::*;

    fn diff() -> Vec<FileDiff> {
        let raw = [
            "diff --git a/src/a.rs b/src/a.rs",
            "index 1111111..2222222 100644",
            "--- a/src/a.rs",
            "+++ b/src/a.rs",
            "@@ -1,3 +1,4 @@",
            " fn main() {",
            "-    old();",
            "+    new();",
            "+    more();",
            " }",
            "diff --git a/b.txt b/b.txt",
            "index 1111111..2222222 100644",
            "--- a/b.txt",
            "+++ b/b.txt",
            "@@ -1 +1 @@",
            "-x",
            "+y",
            "",
        ]
        .join("\n");
        git_core::diff::parse_unified(raw.as_bytes()).unwrap()
    }

    fn row_of(rows: &[Row], files: &[FileDiff], text: &str) -> usize {
        rows.iter()
            .position(|r| match *r {
                Row::Line { file, hunk, line } => {
                    files[file].hunks[hunk].lines[line].text.trim() == text
                }
                _ => false,
            })
            .unwrap()
    }

    #[test]
    fn added_lines_count_in_the_new_file() {
        let files = diff();
        let rows = build_rows(&files, Layout::Unified);
        let mut sel = RowSelection::single(row_of(&rows, &files, "old();"), Side::Both);
        sel.extend_to(row_of(&rows, &files, "more();"));
        let t = target(&files, &rows, &sel).unwrap();
        assert_eq!(t.path, "src/a.rs");
        assert_eq!((t.first, t.last, t.removed), (2, 3, false));
        assert_eq!(t.location(), "src/a.rs:2-3");
        assert_eq!(
            t.quoted,
            vec!["-     old();", "+     new();", "+     more();"]
        );
        let m = message(&t, "  Keep old() for now. ");
        assert_eq!(
            m,
            "Review comment on src/a.rs:2-3:\n\
             > -     old();\n\
             > +     new();\n\
             > +     more();\n\
             \n\
             Keep old() for now."
        );
    }

    #[test]
    fn only_removed_lines_use_old_numbers() {
        let files = diff();
        let rows = build_rows(&files, Layout::Unified);
        let sel = RowSelection::single(row_of(&rows, &files, "old();"), Side::Both);
        let t = target(&files, &rows, &sel).unwrap();
        assert!(t.removed);
        assert_eq!(t.location(), "src/a.rs:2");
        assert!(message(&t, "why?").starts_with("Review comment on src/a.rs:2 (removed lines"));
    }

    #[test]
    fn a_selection_across_files_stays_in_the_first() {
        let files = diff();
        let rows = build_rows(&files, Layout::Unified);
        let mut sel = RowSelection::single(row_of(&rows, &files, "more();"), Side::Both);
        sel.extend_to(row_of(&rows, &files, "y"));
        let t = target(&files, &rows, &sel).unwrap();
        assert_eq!(t.path, "src/a.rs");
        assert_eq!(t.line_count(), 2); // more(); and the closing brace
    }

    #[test]
    fn headers_alone_are_no_target() {
        let files = diff();
        let rows = build_rows(&files, Layout::Unified);
        assert!(matches!(rows[0], Row::File { .. }));
        let sel = RowSelection::single(0, Side::Both);
        assert_eq!(target(&files, &rows, &sel), None);
    }

    #[test]
    fn long_selections_are_cut() {
        let t = CommentTarget {
            path: "a".into(),
            first: 1,
            last: 30,
            removed: false,
            quoted: (0..30).map(|i| format!("+ l{i}")).collect(),
        };
        let m = message(&t, "x");
        assert_eq!(m.matches("\n> ").count(), MAX_QUOTED + 1);
        assert!(m.contains("… 10 more lines"));
    }
}
