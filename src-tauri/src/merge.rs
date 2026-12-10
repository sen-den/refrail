//! Whether a branch merges into the trunk without conflicts, and whether commits picked onto a
//! branch apply to it: `git merge-tree --write-tree`, run with its new objects sent to a
//! throwaway folder, so the repo is only read.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex, PoisonError};

use serde::Serialize;

use crate::git::{self, GitError, git};

/// What a merge of the branch into the trunk would give.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MergeCheck {
    pub clean: bool,
    /// The files that conflict, as git names them.
    pub conflicts: Vec<String>,
}

/// (repo, merge base when given, trunk tip, branch tip) -> the answer: no commit can change under
/// its id, so only full commit ids are kept, never names.
type Checked = HashMap<(PathBuf, Option<String>, String, String), MergeCheck>;

static CHECKED: LazyLock<Mutex<Checked>> = LazyLock::new(|| Mutex::new(HashMap::new()));

/// Answers kept; past this many the cache starts again.
const KEPT: usize = 2000;

static FOLDERS: AtomicU64 = AtomicU64::new(0);

/// A folder for merge-tree's objects, removed when dropped. A rebase's dry run (`ops::rewrite`)
/// writes its copies there too.
pub(crate) struct Scratch(pub(crate) PathBuf);

impl Scratch {
    pub(crate) fn new() -> Result<Self, GitError> {
        let n = FOLDERS.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("refrail-merge-{}-{n}", std::process::id()));
        // A folder left by a crashed run of the same process id starts empty.
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).map_err(|e| GitError::Output {
            command: "refrail".into(),
            message: format!("cannot create {}: {e}", dir.display()),
        })?;
        #[cfg(test)]
        tests::MADE.with_borrow_mut(|made| made.push(dir.clone()));
        Ok(Scratch(dir))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// The repo's object folder, absolute (the common one for a linked worktree).
pub(crate) fn objects(repo: &Path) -> Result<PathBuf, GitError> {
    let text = git([
        "rev-parse",
        "--path-format=absolute",
        "--git-path",
        "objects",
    ])
    .cwd(repo)
    .text()?;
    Ok(PathBuf::from(text.trim()))
}

pub(crate) fn is_oid(rev: &str) -> bool {
    matches!(rev.len(), 40 | 64) && rev.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Whether `branch` merges into `trunk` (commit ids, or names git resolves) without conflicts.
/// Asked again for the same two commit ids, the kept answer comes back without running git.
pub fn check(repo: &Path, trunk: &str, branch: &str) -> Result<MergeCheck, GitError> {
    merge_tree(repo, None, trunk, branch)
}

/// Whether the change from `base` to `to` applies to `onto` without conflicts: a cherry-pick of
/// one commit (`base` its parent) or of a run of them taken as one change.
pub fn pick(repo: &Path, onto: &str, base: &str, to: &str) -> Result<MergeCheck, GitError> {
    merge_tree(repo, Some(base), onto, to)
}

fn merge_tree(
    repo: &Path,
    base: Option<&str>,
    trunk: &str,
    branch: &str,
) -> Result<MergeCheck, GitError> {
    for rev in base.into_iter().chain([trunk, branch]) {
        if rev.is_empty() || rev.starts_with('-') {
            return Err(GitError::Output {
                command: "refrail".into(),
                message: format!("not a revision: {rev:?}"),
            });
        }
    }
    let key = (
        repo.to_path_buf(),
        base.map(String::from),
        trunk.to_string(),
        branch.to_string(),
    );
    let kept = |k: &(PathBuf, Option<String>, String, String)| {
        CHECKED
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(k)
            .cloned()
    };
    let cacheable = base.is_none_or(is_oid) && is_oid(trunk) && is_oid(branch);
    if cacheable && let Some(found) = kept(&key) {
        return Ok(found);
    }
    let scratch = Scratch::new()?;
    let mut args = vec![
        "-c".to_string(),
        "core.quotePath=false".into(),
        "merge-tree".into(),
        "--write-tree".into(),
        "--name-only".into(),
        "--no-messages".into(),
        "-z".into(),
    ];
    if let Some(base) = base {
        args.push(format!("--merge-base={base}"));
    }
    args.extend([trunk.to_string(), branch.to_string()]);
    let command = git(args)
        .cwd(repo)
        .env("GIT_OBJECT_DIRECTORY", &scratch.0)
        .env("GIT_ALTERNATE_OBJECT_DIRECTORIES", objects(repo)?);
    let describe = command.describe();
    let out = command.output()?;
    drop(scratch);
    let stdout = String::from_utf8_lossy(&out.stdout);
    let mut tokens = stdout.split('\0');
    // Each answer starts with the merged tree's id; exit 1 without one is git refusing the
    // revisions ("not something we can merge").
    let tree = tokens.next().is_some_and(is_oid);
    let found = match out.status.code() {
        Some(0) if tree => MergeCheck {
            clean: true,
            conflicts: Vec::new(),
        },
        // Then each conflicting file once.
        Some(1) if tree => MergeCheck {
            clean: false,
            conflicts: tokens.filter(|p| !p.is_empty()).map(String::from).collect(),
        },
        code => {
            return Err(GitError::Failed {
                command: describe,
                code,
                stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
            });
        }
    };
    if cacheable {
        let mut all = CHECKED.lock().unwrap_or_else(PoisonError::into_inner);
        if all.len() >= KEPT {
            all.clear();
        }
        all.insert(key, found.clone());
    }
    Ok(found)
}

/// Several branches against one trunk, in parallel within the local git limit; each answer on
/// its own, so one branch git cannot read leaves the others.
pub fn check_all(repo: &Path, trunk: &str, branches: &[String]) -> Vec<Result<MergeCheck, String>> {
    git::parallel_map(branches.iter().collect(), |b| {
        check(repo, trunk, b).map_err(|e| e.to_string())
    })
}

/// "Merges cleanly with origin/dev." or "Conflicts with origin/dev in 2 files: a, b." for a plan.
pub fn describe(trunk_name: &str, found: &MergeCheck) -> String {
    if found.clean {
        return format!("Merges cleanly with origin/{trunk_name}.");
    }
    let n = found.conflicts.len();
    format!(
        "Conflicts with origin/{trunk_name} in {n} {}: {}.",
        if n == 1 { "file" } else { "files" },
        listed(&found.conflicts)
    )
}

/// The first five files, then "and 3 more".
pub fn listed(files: &[String]) -> String {
    let shown: Vec<&str> = files.iter().take(5).map(String::as_str).collect();
    let more = files.len() - shown.len();
    if more > 0 {
        format!("{} and {more} more", shown.join(", "))
    } else {
        shown.join(", ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{Sandbox, git_ok};
    use std::cell::RefCell;

    thread_local! {
        /// The object folders made on this thread. Tests that run next to this one (the ops
        /// plans) make theirs in the same temp dir at the same time, on their own threads.
        pub(super) static MADE: RefCell<Vec<PathBuf>> = const { RefCell::new(Vec::new()) };
    }

    /// What the repo's objects and refs are, to compare before and after.
    fn snapshot(repo: &Path) -> (String, String) {
        (
            git_ok(repo, &["count-objects", "-v"]),
            git_ok(repo, &["for-each-ref"]),
        )
    }

    /// Checks that this thread's merge-tree runs since the last call made `runs` object folders
    /// and that none is left.
    #[track_caller]
    fn assert_made_and_gone(runs: usize) {
        let made = MADE.take();
        assert_eq!(made.len(), runs, "one object folder per merge-tree run");
        let left: Vec<&PathBuf> = made.iter().filter(|d| d.exists()).collect();
        assert!(left.is_empty(), "the object folders are gone: {left:?}");
    }

    #[test]
    fn tells_a_clean_merge_from_a_conflicting_one_and_writes_nothing() {
        let sb = Sandbox::new();
        let repo = sb.repo("repo");
        fs::write(repo.join("a.txt"), "one\ntwo\nthree\n").unwrap();
        fs::write(repo.join("b.txt"), "alpha\nbeta\n").unwrap();
        git_ok(&repo, &["add", "."]);
        sb.git_timed(&repo, &["commit", "-q", "-m", "base"]);
        let base = git_ok(&repo, &["rev-parse", "HEAD"]).trim().to_string();

        git_ok(&repo, &["switch", "-q", "-c", "clean"]);
        sb.commit(&repo, "c.txt", "a file of its own");
        git_ok(&repo, &["switch", "-q", "-c", "clashing", &base]);
        fs::write(repo.join("a.txt"), "one\nTWO on the branch\nthree\n").unwrap();
        fs::write(repo.join("b.txt"), "alpha\nBETA on the branch\n").unwrap();
        sb.git_timed(&repo, &["commit", "-q", "-am", "branch edits"]);
        git_ok(&repo, &["switch", "-q", "main"]);
        fs::write(repo.join("a.txt"), "one\nTWO on main\nthree\n").unwrap();
        fs::write(repo.join("b.txt"), "alpha\nBETA on main\n").unwrap();
        sb.git_timed(&repo, &["commit", "-q", "-am", "main edits"]);
        git_ok(&repo, &["branch", "merged", "HEAD~1"]);

        let before = snapshot(&repo);
        let clean = check(&repo, "main", "clean").unwrap();
        assert!(clean.clean);
        assert!(clean.conflicts.is_empty());
        let clashing = check(&repo, "main", "clashing").unwrap();
        assert!(!clashing.clean);
        assert_eq!(clashing.conflicts, ["a.txt", "b.txt"]);
        let merged = check(&repo, "main", "merged").unwrap();
        assert!(merged.clean, "a branch main already has merges cleanly");
        assert_eq!(snapshot(&repo), before, "no object and no ref written");
        assert_made_and_gone(3);

        assert_eq!(
            describe("main", &clashing),
            "Conflicts with origin/main in 2 files: a.txt, b.txt."
        );
        assert_eq!(describe("main", &clean), "Merges cleanly with origin/main.");
        let all = check_all(
            &repo,
            "main",
            &["clean".into(), "clashing".into(), "nope".into()],
        );
        assert!(all[0].as_ref().unwrap().clean);
        assert!(!all[1].as_ref().unwrap().clean);
        assert!(all[2].is_err(), "an unknown branch fails on its own");
        assert!(check(&repo, "main", "--output=x").is_err());

        // By commit id the answer is kept: asked again, it comes back with no git and no folder.
        let tip = |r: &str| git_ok(&repo, &["rev-parse", r]).trim().to_string();
        let (main, clashing) = (tip("main"), tip("clashing"));
        assert!(!check(&repo, &main, &clashing).unwrap().clean);
        assert!(CHECKED.lock().unwrap().contains_key(&(
            repo.clone(),
            None,
            main.clone(),
            clashing.clone()
        )));
        assert!(!CHECKED.lock().unwrap().contains_key(&(
            repo.clone(),
            None,
            "main".into(),
            "clashing".into()
        )));

        // Picks: the branch's own commit onto main, with its parent as the merge base.
        let before = snapshot(&repo);
        let clean_tip = tip("clean");
        let clean = pick(&repo, &main, &base, &clean_tip).unwrap();
        assert!(clean.clean, "a new file applies");
        let clashing = pick(&repo, &main, &base, &clashing).unwrap();
        assert_eq!(clashing.conflicts, ["a.txt", "b.txt"]);
        // main's own edit picked onto clashing conflicts the other way round.
        let onto_clean = pick(&repo, &tip("clean"), &tip("main~1"), &main).unwrap();
        assert!(
            onto_clean.clean,
            "main's edit applies where a.txt is untouched"
        );
        assert!(pick(&repo, &main, "--output=x", &clean_tip).is_err());
        assert_eq!(snapshot(&repo), before, "no object and no ref written");
        // The check by commit id and the three picks; check_all's runs were on its own threads.
        assert_made_and_gone(4);
        assert!(CHECKED.lock().unwrap().contains_key(&(
            repo.clone(),
            Some(base.clone()),
            main.clone(),
            clean_tip.clone()
        )));
    }
}
