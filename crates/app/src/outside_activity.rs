//! Commits and pushes that happen outside Fuji's own operations (an agent in
//! a terminal, another app), found by comparing branch tips across model
//! reloads. The workspace turns them into notifications for tabs that are
//! not in front (Settings ▸ Terminal ▸ "Agent commits or pushes").

use std::collections::BTreeMap;

use git_core::Oid;
use git_core::refs::RefsSnapshot;

/// Branch tips at one reload.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Tips {
    /// Local branch name → tip.
    local: BTreeMap<String, Oid>,
    /// `remote/branch` → tip.
    remote: BTreeMap<String, Oid>,
}

impl Tips {
    pub fn of(refs: &RefsSnapshot) -> Self {
        Self {
            local: refs
                .branches
                .iter()
                .map(|b| (b.name.clone(), b.oid.clone()))
                .collect(),
            remote: refs
                .remotes
                .iter()
                .flat_map(|r| {
                    r.branches
                        .iter()
                        .map(|b| (format!("{}/{}", b.remote, b.name), b.oid.clone()))
                })
                .collect(),
        }
    }
}

/// One thing that happened between two reloads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Activity {
    /// An existing local branch moved to a commit no remote has.
    Committed { branch: String, oid: Oid },
    /// A remote-tracking branch moved to a local branch's (unchanged) tip.
    Pushed { branch: String, remote: String },
}

/// What changed from `before` to `after`. Ambiguous moves (a local branch
/// and its remote landing on the same new commit in one step, as a pull
/// does) report nothing.
pub fn diff(before: &Tips, after: &Tips) -> Vec<Activity> {
    let mut out = Vec::new();
    let remote_tips: Vec<&Oid> = after.remote.values().collect();
    for (branch, oid) in &after.local {
        let Some(old) = before.local.get(branch) else {
            continue; // new branch
        };
        if old != oid && !remote_tips.contains(&oid) {
            out.push(Activity::Committed {
                branch: branch.clone(),
                oid: oid.clone(),
            });
        }
    }
    for (remote, oid) in &after.remote {
        if before.remote.get(remote) == Some(oid) {
            continue;
        }
        // Prefer the local branch with the same name as the remote branch.
        let short = remote.split_once('/').map(|(_, b)| b).unwrap_or(remote);
        let mut matches = after
            .local
            .iter()
            .filter(|(b, tip)| *tip == oid && before.local.get(*b) == Some(oid));
        let first = matches.next();
        let branch = after
            .local
            .get_key_value(short)
            .filter(|(b, tip)| *tip == oid && before.local.get(*b) == Some(oid))
            .or(first);
        if let Some((branch, _)) = branch {
            out.push(Activity::Pushed {
                branch: branch.clone(),
                remote: remote.clone(),
            });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn oid(n: u8) -> Oid {
        Oid(format!("{:0>40}", n))
    }

    fn tips(local: &[(&str, u8)], remote: &[(&str, u8)]) -> Tips {
        Tips {
            local: local
                .iter()
                .map(|(b, o)| (b.to_string(), oid(*o)))
                .collect(),
            remote: remote
                .iter()
                .map(|(b, o)| (b.to_string(), oid(*o)))
                .collect(),
        }
    }

    #[test]
    fn commit_then_push() {
        let a = tips(&[("main", 1), ("wt", 1)], &[("origin/main", 1)]);
        let b = tips(&[("main", 2), ("wt", 1)], &[("origin/main", 1)]);
        assert_eq!(
            diff(&a, &b),
            vec![Activity::Committed {
                branch: "main".into(),
                oid: oid(2)
            }]
        );
        let c = tips(&[("main", 2), ("wt", 1)], &[("origin/main", 2)]);
        assert_eq!(
            diff(&b, &c),
            vec![Activity::Pushed {
                branch: "main".into(),
                remote: "origin/main".into()
            }]
        );
    }

    #[test]
    fn pulls_new_branches_and_fetches_are_quiet() {
        // Pull: both move to the same commit in one step.
        let a = tips(&[("main", 1)], &[("origin/main", 1)]);
        let b = tips(&[("main", 2)], &[("origin/main", 2)]);
        assert!(diff(&a, &b).is_empty());
        // Fetch of someone else's work.
        let c = tips(&[("main", 2)], &[("origin/main", 3)]);
        assert!(diff(&b, &c).is_empty());
        // New branch.
        let d = tips(&[("main", 2), ("x", 4)], &[("origin/main", 3)]);
        assert!(diff(&c, &d).is_empty());
        // Reset to the remote tip.
        let e = tips(&[("main", 3), ("x", 4)], &[("origin/main", 3)]);
        assert!(diff(&d, &e).is_empty());
    }
}
