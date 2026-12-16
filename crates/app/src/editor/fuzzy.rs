//! Fuzzy matching of file paths for Quick Open (pure, tested).
//!
//! The query's characters must appear in order in the path (ignoring case
//! and spaces). Among all ways to place them, [`score`] picks the best by a
//! small dynamic programme that rewards:
//! * matches at the start of a path segment or word (`/`, `_`, `-`, `.`,
//!   space, camelCase hump),
//! * runs of consecutive characters,
//! * matches inside the file name rather than the folders,
//!
//! and penalises gaps. Shorter paths win ties.

const MATCH: i32 = 16;
const BOUNDARY: i32 = 24;
const SEGMENT_START: i32 = 32;
const CONSECUTIVE: i32 = 20;
const IN_FILE_NAME: i32 = 12;
const GAP_START: i32 = 6;
const GAP_EXTEND: i32 = 1;
const FIRST_CHAR_OF_NAME: i32 = 40;
const NEG: i32 = i32::MIN / 4;

/// Score of `query` against `path`, `None` when it does not match. Higher is
/// better. An empty query matches everything with score 0.
pub fn score(query: &str, path: &str) -> Option<i32> {
    let q: Vec<char> = query
        .chars()
        .filter(|c| !c.is_whitespace())
        .flat_map(char::to_lowercase)
        .collect();
    if q.is_empty() {
        return Some(0);
    }
    let orig: Vec<char> = path.chars().collect();
    let t: Vec<char> = orig
        .iter()
        .map(|c| c.to_lowercase().next().unwrap_or(*c))
        .collect();
    if q.len() > t.len() || !is_subsequence(&q, &t) {
        return None;
    }
    let name_start = orig
        .iter()
        .rposition(|&c| c == '/')
        .map(|i| i + 1)
        .unwrap_or(0);

    // Bonus for matching at each position.
    let bonus: Vec<i32> = (0..orig.len())
        .map(|j| {
            let mut b = 0;
            let prev = if j == 0 { None } else { Some(orig[j - 1]) };
            match prev {
                None | Some('/') => b += SEGMENT_START,
                Some(p) if matches!(p, '_' | '-' | '.' | ' ') => b += BOUNDARY,
                Some(p) if p.is_lowercase() && orig[j].is_uppercase() => b += BOUNDARY,
                Some(p) if !p.is_alphanumeric() => b += BOUNDARY / 2,
                _ => {}
            }
            if j >= name_start {
                b += IN_FILE_NAME;
            }
            if j == name_start {
                b += FIRST_CHAR_OF_NAME;
            }
            b
        })
        .collect();

    // m[j]: best score with the current query char matched exactly at j.
    let n = t.len();
    let mut prev_row = vec![NEG; n];
    let mut row = vec![NEG; n];
    for (i, &qc) in q.iter().enumerate() {
        // best[j-1] with a gap ending before j, for i > 0.
        let mut carry = NEG;
        for j in 0..n {
            // Update the gap carry with the previous row's value at j-1.
            if i > 0 && j > 0 {
                let from = prev_row[j - 1];
                carry = (carry - GAP_EXTEND).max(if from > NEG { from - GAP_START } else { NEG });
            }
            row[j] = NEG;
            if t[j] != qc {
                continue;
            }
            let here = MATCH + bonus[j];
            if i == 0 {
                // Leading unmatched characters cost a little, capped.
                row[j] = here - (j as i32).min(12);
            } else if j > 0 {
                let consec = if prev_row[j - 1] > NEG {
                    prev_row[j - 1] + here + CONSECUTIVE
                } else {
                    NEG
                };
                let gapped = if carry > NEG { carry + here } else { NEG };
                row[j] = consec.max(gapped);
            }
        }
        std::mem::swap(&mut prev_row, &mut row);
    }
    let best = prev_row.into_iter().max().unwrap_or(NEG);
    (best > NEG).then(|| best * 4 - n as i32)
}

fn is_subsequence(q: &[char], t: &[char]) -> bool {
    let mut it = t.iter();
    q.iter().all(|c| it.any(|x| x == c))
}

/// Indices into `paths` matching `query`, best first, at most `limit`.
/// An empty query keeps the original order.
pub fn rank(query: &str, paths: &[String], limit: usize) -> Vec<usize> {
    if query.trim().is_empty() {
        return (0..paths.len().min(limit)).collect();
    }
    let mut hits: Vec<(i32, usize)> = paths
        .iter()
        .enumerate()
        .filter_map(|(i, p)| score(query, p).map(|s| (s, i)))
        .collect();
    hits.sort_by(|a, b| b.0.cmp(&a.0).then(paths[a.1].cmp(&paths[b.1])));
    hits.truncate(limit);
    hits.into_iter().map(|(_, i)| i).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ranked(query: &str, paths: &[&str]) -> Vec<String> {
        let v: Vec<String> = paths.iter().map(|s| s.to_string()).collect();
        rank(query, &v, 100)
            .into_iter()
            .map(|i| v[i].clone())
            .collect()
    }

    #[test]
    fn requires_an_in_order_subsequence() {
        assert!(score("mrs", "src/main.rs").is_some());
        assert!(score("srm", "src/main.rs").is_some());
        assert!(score("xyz", "src/main.rs").is_none());
        assert!(score("sm", "ms").is_none());
        assert_eq!(score("", "anything"), Some(0));
        assert!(score("MAIN", "src/main.rs").is_some());
        assert!(score("main rs", "src/main.rs").is_some());
    }

    #[test]
    fn file_name_matches_beat_folder_matches() {
        assert_eq!(
            ranked("main", &["main/zzz/other.txt", "src/main.rs"]),
            ["src/main.rs", "main/zzz/other.txt"]
        );
    }

    #[test]
    fn contiguous_beats_scattered() {
        assert_eq!(
            ranked("repo", &["src/r_e_p_o.rs", "src/repo.rs"]),
            ["src/repo.rs", "src/r_e_p_o.rs"]
        );
    }

    #[test]
    fn word_starts_count() {
        // f-p-m: files_pane/mod.rs hits three segment starts.
        let out = ranked(
            "fpm",
            &["fpmxyz/zzz.txt", "a/files_pane/mod.rs", "afxpxm.rs"],
        );
        assert_eq!(out[0], "a/files_pane/mod.rs");
        // camelCase humps.
        assert_eq!(
            ranked("rv", &["src/rover.rs", "src/RepoView.swift"]),
            ["src/RepoView.swift", "src/rover.rs"]
        );
    }

    #[test]
    fn shorter_path_wins_a_tie() {
        assert_eq!(
            ranked("lib", &["crates/app/src/lib.rs", "src/lib.rs"]),
            ["src/lib.rs", "crates/app/src/lib.rs"]
        );
    }

    #[test]
    fn exact_name_ranks_first() {
        let out = ranked(
            "mod.rs",
            &["src/model.rs", "src/editor/mod.rs", "src/modules/rs.txt"],
        );
        assert_eq!(out[0], "src/editor/mod.rs");
    }

    #[test]
    fn unicode_paths() {
        assert!(score("日本", "docs/日本語.md").is_some());
        assert!(score("naive", "naïve.txt").is_none());
        assert!(score("NAÏ", "naïve.txt").is_some());
    }

    #[test]
    fn rank_limits_and_keeps_order_for_empty_query() {
        let v: Vec<String> = (0..10).map(|i| format!("f{i}")).collect();
        assert_eq!(rank("", &v, 3), vec![0, 1, 2]);
        assert_eq!(rank("f", &v, 4).len(), 4);
    }
}
