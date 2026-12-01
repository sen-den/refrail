//! Unread origin commits.
//!
//! Opening a repo stores a snapshot of its `refs/remotes/origin/*` tips. The rail badge counts
//! the commits the current origin tips reach and the snapshot does not (`git rev-list --count
//! <tips> --not <snapshot>`), plus the branches created, deleted and force-pushed since. A
//! force-push is an old tip that the new one does not contain.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::Path;
use std::sync::{Mutex, PoisonError};

use serde::Serialize;

use crate::git::{GitError, git};
use crate::store::{Snapshot, Tips};

/// The refs a snapshot covers.
pub const ORIGIN: &str = "refs/remotes/origin/";

/// What moved on origin since the snapshot, for the rail badge.
#[derive(Debug, Clone, Default, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Unread {
    /// Commits the origin tips reach that the snapshot did not.
    pub commits: u32,
    pub created: Vec<String>,
    pub deleted: Vec<String>,
    pub forced: Vec<String>,
    /// When the snapshot was taken (the repo was last opened), milliseconds since the epoch.
    pub since: i64,
}

/// Branch changes between two sets of tips.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Moves {
    /// (branch, new tip)
    pub created: Vec<(String, String)>,
    /// (branch, old tip)
    pub deleted: Vec<(String, String)>,
    /// (branch, old tip, new tip)
    pub moved: Vec<(String, String, String)>,
}

pub fn moves(before: &Tips, after: &Tips) -> Moves {
    let mut m = Moves::default();
    for (branch, new) in after {
        match before.get(branch) {
            None => m.created.push((branch.clone(), new.clone())),
            Some(old) if old != new => m.moved.push((branch.clone(), old.clone(), new.clone())),
            Some(_) => {}
        }
    }
    for (branch, old) in before {
        if !after.contains_key(branch) {
            m.deleted.push((branch.clone(), old.clone()));
        }
    }
    m
}

/// The `refs/remotes/origin/*` branches and their tips, `origin/HEAD` left out.
pub fn origin_tips(repo: &Path) -> Result<Tips, GitError> {
    let text = git([
        "for-each-ref",
        "--format=%(refname)%00%(objectname)%00%(symref)",
        ORIGIN,
    ])
    .cwd(repo)
    .text()?;
    Ok(text
        .lines()
        .filter_map(|line| {
            let mut parts = line.split('\0');
            let name = parts.next()?.strip_prefix(ORIGIN)?;
            let oid = parts.next()?;
            let symref = parts.next().unwrap_or("");
            (symref.is_empty() && !oid.is_empty()).then(|| (name.to_string(), oid.to_string()))
        })
        .collect())
}

/// `rev-list` input: the tips, then each seen commit negated. Fed through stdin, because a
/// team repo has hundreds of branches and Windows limits a command line to 32 K characters.
fn rev_list_input<'a>(tips: &Tips, seen: impl IntoIterator<Item = &'a str>) -> String {
    let tips: BTreeSet<&str> = tips.values().map(String::as_str).collect();
    let seen: BTreeSet<&str> = seen.into_iter().collect();
    let mut input = String::new();
    for tip in tips {
        input.push_str(tip);
        input.push('\n');
    }
    for oid in seen {
        input.push('^');
        input.push_str(oid);
        input.push('\n');
    }
    input
}

/// How many commits the tips reach that none of `seen` do. Seen commits that are gone (pruned
/// after a force-push) are skipped.
pub fn count_unseen<'a>(
    repo: &Path,
    tips: &Tips,
    seen: impl IntoIterator<Item = &'a str>,
) -> Result<u32, GitError> {
    if tips.is_empty() {
        return Ok(0);
    }
    let command = git(["rev-list", "--count", "--ignore-missing", "--stdin"])
        .cwd(repo)
        .input(rev_list_input(tips, seen));
    let describe = command.describe();
    let text = command.text()?;
    text.trim().parse().map_err(|_| GitError::Output {
        command: describe,
        message: format!("expected a count, got {text:?}"),
    })
}

/// The commits the tips reach that none of `seen` do.
pub fn list_unseen<'a>(
    repo: &Path,
    tips: &Tips,
    seen: impl IntoIterator<Item = &'a str>,
) -> Result<HashSet<String>, GitError> {
    if tips.is_empty() {
        return Ok(HashSet::new());
    }
    let text = git(["rev-list", "--ignore-missing", "--stdin"])
        .cwd(repo)
        .input(rev_list_input(tips, seen))
        .text()?;
    Ok(text.lines().map(str::to_string).collect())
}

/// Whether `old` is an ancestor of `new`. An `old` that is gone from the repo (pruned after a
/// force-push) is not. Answers are kept, since the same moved branch is asked about after
/// every fetch until the repo is opened.
#[derive(Default)]
pub struct Ancestry {
    known: Mutex<HashMap<(String, String), bool>>,
}

/// Answers kept at most; the cache starts over past it.
const ANCESTRY_KEPT: usize = 10_000;

impl Ancestry {
    pub fn is_ancestor(&self, repo: &Path, old: &str, new: &str) -> Result<bool, GitError> {
        let key = (old.to_string(), new.to_string());
        if let Some(&known) = self.lock().get(&key) {
            return Ok(known);
        }
        let answer = is_ancestor(repo, old, new)?;
        let mut known = self.lock();
        if known.len() >= ANCESTRY_KEPT {
            known.clear();
        }
        known.insert(key, answer);
        Ok(answer)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<(String, String), bool>> {
        self.known.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

fn is_ancestor(repo: &Path, old: &str, new: &str) -> Result<bool, GitError> {
    let command = git(["merge-base", "--is-ancestor", old, new]).cwd(repo);
    let describe = command.describe();
    let out = command.output()?;
    match out.status.code() {
        Some(0) => Ok(true),
        Some(1) => Ok(false),
        code => {
            let exists = git(["cat-file", "-e", &format!("{old}^{{commit}}")])
                .cwd(repo)
                .output()?
                .status
                .success();
            if exists {
                Err(GitError::Failed {
                    command: describe,
                    code,
                    stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
                })
            } else {
                Ok(false)
            }
        }
    }
}

/// What moved on origin since the snapshot.
pub fn unread(
    repo: &Path,
    snapshot: &Snapshot,
    tips: &Tips,
    ancestry: &Ancestry,
) -> Result<Unread, GitError> {
    let m = moves(&snapshot.tips, tips);
    let commits = count_unseen(repo, tips, snapshot.tips.values().map(String::as_str))?;
    let mut forced = Vec::new();
    for (branch, old, new) in &m.moved {
        if !ancestry.is_ancestor(repo, old, new)? {
            forced.push(branch.clone());
        }
    }
    Ok(Unread {
        commits,
        created: m.created.into_iter().map(|(b, _)| b).collect(),
        deleted: m.deleted.into_iter().map(|(b, _)| b).collect(),
        forced,
        since: snapshot.taken,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{Sandbox, git_ok};

    fn tips(pairs: &[(&str, &str)]) -> Tips {
        pairs
            .iter()
            .map(|(b, o)| (b.to_string(), o.to_string()))
            .collect()
    }

    #[test]
    fn sorts_tips_into_created_deleted_and_moved() {
        let before = tips(&[("dev", "1"), ("gone", "2"), ("same", "3")]);
        let after = tips(&[("dev", "4"), ("new", "5"), ("same", "3")]);
        let m = moves(&before, &after);
        assert_eq!(m.created, vec![("new".to_string(), "5".to_string())]);
        assert_eq!(m.deleted, vec![("gone".to_string(), "2".to_string())]);
        assert_eq!(
            m.moved,
            vec![("dev".to_string(), "1".to_string(), "4".to_string())]
        );
    }

    #[test]
    fn counts_commits_and_branch_changes_since_the_snapshot() {
        let sb = Sandbox::new();
        let origin = sb.bare("origin.git");
        // "seed" plays the team pushing to origin; "mine" is the user's clone.
        let seed = sb.repo("seed");
        let origin_url = origin.to_string_lossy().into_owned();
        git_ok(&seed, &["remote", "add", "origin", &origin_url]);
        for branch in ["dev", "gone", "rebased"] {
            git_ok(&seed, &["checkout", "-q", "-b", branch, "main"]);
            sb.commit(&seed, &format!("{branch}.txt"), &format!("feat: {branch}"));
        }
        git_ok(
            &seed,
            &["push", "-q", "origin", "main", "dev", "gone", "rebased"],
        );
        git_ok(sb.path(), &["clone", "-q", &origin_url, "mine"]);
        let mine = sb.path().join("mine");

        let before = origin_tips(&mine).unwrap();
        assert_eq!(
            before.keys().collect::<Vec<_>>(),
            ["dev", "gone", "main", "rebased"],
            "origin/HEAD is not a branch"
        );
        let snapshot = Snapshot {
            taken: 100,
            tips: before.clone(),
        };

        // Two commits on dev, a new branch with one, a deleted branch and a rewritten one.
        git_ok(&seed, &["checkout", "-q", "dev"]);
        sb.commit(&seed, "d2.txt", "feat: d2");
        sb.commit(&seed, "d3.txt", "feat: d3");
        git_ok(&seed, &["checkout", "-q", "-b", "feature"]);
        let f1 = sb.commit(&seed, "f1.txt", "feat: f1");
        git_ok(&seed, &["checkout", "-q", "-B", "rebased", "main"]);
        let r2 = sb.commit(&seed, "r2.txt", "feat: r2");
        git_ok(&seed, &["push", "-q", "origin", "dev", "feature", ":gone"]);
        git_ok(&seed, &["push", "-q", "--force", "origin", "rebased"]);
        git_ok(&mine, &["fetch", "-q", "--prune"]);

        let after = origin_tips(&mine).unwrap();
        let ancestry = Ancestry::default();
        let counted = unread(&mine, &snapshot, &after, &ancestry).unwrap();
        assert_eq!(
            counted,
            Unread {
                commits: 4,
                created: vec!["feature".into()],
                deleted: vec!["gone".into()],
                forced: vec!["rebased".into()],
                since: 100,
            }
        );
        let listed = list_unseen(&mine, &after, before.values().map(String::as_str)).unwrap();
        assert_eq!(listed.len(), 4);
        assert!(listed.contains(&f1) && listed.contains(&r2));

        // Nothing is unread against a snapshot of the current tips.
        let now = Snapshot {
            taken: 200,
            tips: after.clone(),
        };
        assert_eq!(unread(&mine, &now, &after, &ancestry).unwrap().commits, 0);
    }

    #[test]
    fn a_tip_that_is_gone_is_no_ancestor() {
        let sb = Sandbox::new();
        let repo = sb.repo("repo");
        let head = git_ok(&repo, &["rev-parse", "HEAD"]).trim().to_string();
        let missing = "0123456789abcdef0123456789abcdef01234567";
        let ancestry = Ancestry::default();
        assert!(!ancestry.is_ancestor(&repo, missing, &head).unwrap());
        assert!(ancestry.is_ancestor(&repo, &head, &head).unwrap());
        // A gone tip is skipped by the count instead of failing it.
        let tips = tips(&[("main", head.as_str())]);
        assert_eq!(count_unseen(&repo, &tips, [missing]).unwrap(), 1);
    }
}
