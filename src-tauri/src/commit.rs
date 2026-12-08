//! What the details pane shows for selected commits: their messages and dates, and the files
//! they change. Read only: `git log --no-walk`.

use std::collections::HashMap;
use std::path::Path;

use serde::Serialize;

use crate::git::{GitError, git};
use crate::refs::check_oid;

/// Most commits the details pane asks about at once.
pub const MAX_COMMITS: usize = 100;

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct CommitDetails {
    pub oid: String,
    pub parents: Vec<String>,
    /// Author and committer after `.mailmap`.
    pub author: String,
    pub email: String,
    /// Seconds since the epoch.
    pub author_time: i64,
    pub committer: String,
    pub committer_email: String,
    pub commit_time: i64,
    /// The whole message, subject first.
    pub message: String,
}

const DETAILS_FORMAT: &str = "--format=%H%x00%P%x00%aN%x00%aE%x00%at%x00%cN%x00%cE%x00%ct%x00%B";
const DETAILS_FIELDS: usize = 9;

fn check(oids: &[String]) -> Result<(), GitError> {
    if oids.len() > MAX_COMMITS {
        return Err(GitError::Output {
            command: "refrail".into(),
            message: format!("at most {MAX_COMMITS} commits at once"),
        });
    }
    oids.iter().try_for_each(|o| check_oid(o))
}

/// Most bytes a copied patch holds; past it the text is cut, and says so.
pub const MAX_PATCH: usize = 5 * 1024 * 1024;
/// Most commit ids of one message looked up at once.
pub const MAX_IDS: usize = 50;

/// Commits as one patch, for the clipboard (the JetBrains log's "Copy as Patch").
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PatchText {
    /// Each commit's patch, in the order given, as `git format-patch --stdout` writes it.
    pub text: String,
    /// Commits in the text.
    pub commits: usize,
    /// Merge commits left out, as format-patch leaves them out.
    pub merges: usize,
    /// The text was cut at [`MAX_PATCH`].
    pub cut: bool,
}

/// The commits' patches, in the order given (the UI gives oldest first): their messages,
/// authors and dates and their diffs, which `git am` applies. Merges have no patch of their own
/// and are counted instead.
pub fn patch(repo: &Path, oids: &[String]) -> Result<PatchText, GitError> {
    check(oids)?;
    let mut args = vec![
        "log",
        "--no-walk=unsorted",
        "--format=%H %P",
        "--end-of-options",
    ];
    args.extend(oids.iter().map(String::as_str));
    let listed = String::from_utf8_lossy(&git(args).cwd(repo).run()?).into_owned();
    let merges: Vec<&str> = listed
        .lines()
        .filter(|l| l.split_ascii_whitespace().count() > 2)
        .filter_map(|l| l.split_ascii_whitespace().next())
        .collect();
    let mut out = PatchText {
        text: String::new(),
        commits: 0,
        merges: merges.len(),
        cut: false,
    };
    for oid in oids {
        if merges.iter().any(|m| m.starts_with(oid.as_str())) {
            continue;
        }
        let one = git([
            "format-patch",
            "--stdout",
            "--no-ext-diff",
            "--no-textconv",
            "-1",
            "--end-of-options",
            oid,
        ])
        .cwd(repo)
        .run()?;
        let text = String::from_utf8_lossy(&one);
        if out.text.len() + text.len() > MAX_PATCH {
            let room = MAX_PATCH.saturating_sub(out.text.len());
            let end = (0..=room.min(text.len()))
                .rev()
                .find(|&i| text.is_char_boundary(i))
                .unwrap_or(0);
            out.text.push_str(&text[..end]);
            out.cut = true;
            out.commits += 1;
            break;
        }
        out.text.push_str(&text);
        out.commits += 1;
    }
    Ok(out)
}

/// Which of the hex strings found in a message name commits of this repo: each one's full id,
/// or None (another object, unknown, or a prefix several objects share). One
/// `git cat-file --batch-check`.
pub fn resolve(repo: &Path, ids: &[String]) -> Result<Vec<Option<String>>, GitError> {
    if ids.len() > MAX_IDS {
        return Err(GitError::Output {
            command: "refrail".into(),
            message: format!("at most {MAX_IDS} ids at once"),
        });
    }
    ids.iter().try_for_each(|o| check_oid(o))?;
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let input: String = ids.iter().map(|id| format!("{id}\n")).collect();
    let out = git(["cat-file", "--batch-check=%(objectname) %(objecttype)"])
        .cwd(repo)
        .input(input)
        .run()?;
    let text = String::from_utf8_lossy(&out);
    Ok(text
        .lines()
        .take(ids.len())
        .map(|line| match line.split_once(' ') {
            Some((oid, "commit")) => Some(oid.to_string()),
            _ => None,
        })
        .collect())
}

/// Details of the commits, in the order given.
pub fn details(repo: &Path, oids: &[String]) -> Result<Vec<CommitDetails>, GitError> {
    check(oids)?;
    if oids.is_empty() {
        return Ok(Vec::new());
    }
    let mut args: Vec<&str> = vec![
        "-c",
        "log.showSignature=false",
        "log",
        "--no-walk=unsorted",
        "-z",
        "--use-mailmap",
        "--encoding=UTF-8",
        DETAILS_FORMAT,
        "--end-of-options",
    ];
    args.extend(oids.iter().map(String::as_str));
    let out = git(args).cwd(repo).run()?;
    Ok(parse_details(&String::from_utf8_lossy(&out)))
}

fn parse_details(text: &str) -> Vec<CommitDetails> {
    let fields: Vec<&str> = text.split('\0').collect();
    let (records, _) = fields.as_chunks::<DETAILS_FIELDS>();
    records
        .iter()
        .map(|f| CommitDetails {
            oid: f[0].trim_start_matches('\n').to_string(),
            parents: f[1].split_ascii_whitespace().map(String::from).collect(),
            author: f[2].to_string(),
            email: f[3].to_string(),
            author_time: f[4].parse().unwrap_or(0),
            committer: f[5].to_string(),
            committer_email: f[6].to_string(),
            commit_time: f[7].parse().unwrap_or(0),
            message: f[8].trim_end().to_string(),
        })
        .collect()
}

#[derive(Debug, Clone, Default, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct FileChange {
    pub path: String,
    /// The path before a rename or copy.
    pub old_path: Option<String>,
    /// `A`dded, `M`odified, `D`eleted, `R`enamed, `C`opied, `T`ype changed.
    pub status: char,
    /// What the file's content is now, so a "Viewed" tick can tell it changed: the blob id on
    /// the right side (the left side's for a deletion), or for a worktree file its size and
    /// modified time. None where nobody asks.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
}

/// Files changed by the commits, merged into one list as if they were one change: each
/// commit against its first parent (a root commit against nothing). `oids` come newest first,
/// as the log lists them.
pub fn changed_files(repo: &Path, oids: &[String]) -> Result<Vec<FileChange>, GitError> {
    check(oids)?;
    if oids.is_empty() {
        return Ok(Vec::new());
    }
    let mut args: Vec<&str> = vec![
        "-c",
        "core.quotePath=false",
        "log",
        "--no-walk=unsorted",
        "-z",
        "--format=%x01%H",
        "--raw",
        "--no-abbrev",
        "-M",
        "--diff-merges=first-parent",
        "--end-of-options",
    ];
    args.extend(oids.iter().map(String::as_str));
    let out = git(args).cwd(repo).run()?;
    let per_commit = parse_name_status(&String::from_utf8_lossy(&out));
    // Oldest first, so later commits refine what earlier ones did.
    let mut ordered: Vec<&Vec<FileChange>> = Vec::with_capacity(per_commit.len());
    for oid in oids.iter().rev() {
        if let Some((_, changes)) = per_commit
            .iter()
            .find(|(o, _)| o.starts_with(&oid.to_ascii_lowercase()))
        {
            ordered.push(changes);
        }
    }
    Ok(combine(ordered))
}

/// `\x01<oid>\0` then `<status>\0<path>\0` (`R100\0<old>\0<new>\0` for renames) per commit.
fn parse_name_status(text: &str) -> Vec<(String, Vec<FileChange>)> {
    let mut commits = Vec::new();
    for record in text.split('\x01').filter(|r| !r.is_empty()) {
        let (oid, rest) = record.split_once('\0').unwrap_or((record, ""));
        commits.push((oid.trim().to_string(), parse_change_tokens(rest)));
    }
    commits
}

/// `<status>\0<path>\0` tokens (`R100\0<old>\0<new>\0` for renames and copies), as
/// `--name-status -z` prints them, or `:<mode> <mode> <blob> <blob> <status>\0<path>\0` as
/// `--raw -z` does, which gives each file its blob id.
pub(crate) fn parse_change_tokens(text: &str) -> Vec<FileChange> {
    let mut tokens = text.split('\0');
    let mut changes = Vec::new();
    while let Some(status) = tokens.next() {
        let status = status.trim_start_matches('\n');
        let (status, version) = match status.strip_prefix(':') {
            Some(raw) => {
                let fields: Vec<&str> = raw.split(' ').collect();
                let [_, _, old, new, status] = fields[..] else {
                    continue;
                };
                let version = if status.starts_with('D') { old } else { new };
                (status, Some(version.to_string()))
            }
            None => (status, None),
        };
        let Some(kind) = status.chars().next() else {
            continue;
        };
        let Some(first) = tokens.next() else { break };
        let change = if matches!(kind, 'R' | 'C') {
            let Some(second) = tokens.next() else { break };
            FileChange {
                path: second.to_string(),
                old_path: Some(first.to_string()),
                status: kind,
                version,
            }
        } else {
            FileChange {
                path: first.to_string(),
                old_path: None,
                status: kind,
                version,
            }
        };
        changes.push(change);
    }
    changes
}

/// Folds per-commit changes (oldest first) into the net change per path.
fn combine(commits: Vec<&Vec<FileChange>>) -> Vec<FileChange> {
    let mut order: Vec<String> = Vec::new();
    let mut net: HashMap<String, FileChange> = HashMap::new();
    for changes in commits {
        for change in changes {
            let mut change = change.clone();
            if change.status == 'R'
                && let Some(old) = &change.old_path
                && let Some(before) = net.remove(old)
            {
                // A file added and then renamed is simply added under its new name.
                if before.status == 'A' {
                    change.status = 'A';
                    change.old_path = None;
                } else if let Some(origin) = before.old_path {
                    change.old_path = Some(origin);
                }
            }
            let merged = match net.remove(&change.path) {
                None => Some(change),
                Some(before) => match (before.status, change.status) {
                    ('A', 'D') => None,
                    ('A', _) => Some(FileChange {
                        status: 'A',
                        ..change
                    }),
                    ('D', 'A') => Some(FileChange {
                        status: 'M',
                        ..change
                    }),
                    // Still the rename, with what the file is now.
                    ('R', 'M') => Some(FileChange {
                        version: change.version,
                        ..before
                    }),
                    _ => Some(change),
                },
            };
            if let Some(merged) = merged {
                if !order.contains(&merged.path) {
                    order.push(merged.path.clone());
                }
                net.insert(merged.path.clone(), merged);
            }
        }
    }
    let mut files: Vec<FileChange> = order.into_iter().filter_map(|p| net.remove(&p)).collect();
    files.sort_by(|a, b| a.path.cmp(&b.path));
    files
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{Sandbox, git_ok};

    #[test]
    fn a_patch_of_two_commits_applies_and_leaves_merges_out() {
        let sb = Sandbox::new();
        let repo = sb.repo("repo");
        let base = git_ok(&repo, &["rev-parse", "HEAD"]).trim().to_string();
        let a = sb.commit(&repo, "a.txt", "add a");
        let b = sb.commit(&repo, "b.txt", "add b");
        git_ok(&repo, &["checkout", "-q", "-b", "side", &base]);
        sb.commit(&repo, "c.txt", "add c");
        git_ok(&repo, &["checkout", "-q", "-"]);
        sb.git_timed(
            &repo,
            &["merge", "-q", "--no-ff", "side", "-m", "merge side"],
        );
        let merge = git_ok(&repo, &["rev-parse", "HEAD"]).trim().to_string();

        let p = patch(&repo, &[a.clone(), b.clone(), merge]).unwrap();
        assert_eq!((p.commits, p.merges, p.cut), (2, 1, false));
        assert!(
            p.text.starts_with(&format!("From {a} ")),
            "oldest first, as given"
        );
        assert!(p.text.contains("Subject: [PATCH] add b"));

        // It applies with git am in a fresh clone at the base.
        let clone = sb.dir("clone");
        git_ok(
            sb.path(),
            &[
                "clone",
                "-q",
                repo.to_str().unwrap(),
                clone.to_str().unwrap(),
            ],
        );
        git_ok(&clone, &["checkout", "-q", &base]);
        let patch_file = sb.path().join("two.patch");
        std::fs::write(&patch_file, &p.text).unwrap();
        git_ok(
            &clone,
            &[
                "-c",
                "user.name=T",
                "-c",
                "user.email=t@example.com",
                "am",
                "-q",
                patch_file.to_str().unwrap(),
            ],
        );
        assert_eq!(
            git_ok(&clone, &["log", "--format=%s", "-2"]).trim(),
            "add b\nadd a"
        );
    }

    #[test]
    fn resolves_commit_ids_of_a_message() {
        let sb = Sandbox::new();
        let repo = sb.repo("repo");
        let a = sb.commit(&repo, "a.txt", "add a");
        let tree = git_ok(&repo, &["rev-parse", "HEAD^{tree}"])
            .trim()
            .to_string();
        let found = resolve(
            &repo,
            &[
                a[..10].to_string(),
                a.clone(),
                tree[..12].to_string(),
                "deadbeefdeadbeef".to_string(),
            ],
        )
        .unwrap();
        assert_eq!(found, [Some(a.clone()), Some(a), None, None]);
        assert!(resolve(&repo, &["--all".to_string()]).is_err());
    }

    fn statuses(files: &[FileChange]) -> Vec<(String, char)> {
        files.iter().map(|f| (f.path.clone(), f.status)).collect()
    }

    #[test]
    fn lists_files_of_one_commit_and_the_union_of_several() {
        let sb = Sandbox::new();
        let repo = sb.repo("repo");
        let root = git_ok(&repo, &["rev-parse", "HEAD"]).trim().to_string();
        std::fs::create_dir_all(repo.join("src/deep")).unwrap();
        let a = sb.commit(&repo, "src/deep/a.txt", "add a");
        let b = sb.commit(&repo, "src/b.txt", "add b");
        std::fs::write(repo.join("README.md"), "changed\n").unwrap();
        git_ok(&repo, &["rm", "-q", "src/b.txt"]);
        git_ok(&repo, &["add", "README.md"]);
        sb.git_timed(&repo, &["commit", "-q", "-m", "edit readme, drop b"]);
        let c = git_ok(&repo, &["rev-parse", "HEAD"]).trim().to_string();

        assert_eq!(
            statuses(&changed_files(&repo, std::slice::from_ref(&root)).unwrap()),
            [("README.md".into(), 'A')]
        );
        assert_eq!(
            statuses(&changed_files(&repo, std::slice::from_ref(&c)).unwrap()),
            [("README.md".into(), 'M'), ("src/b.txt".into(), 'D')]
        );
        // b added then deleted is no change; a stays added.
        assert_eq!(
            statuses(&changed_files(&repo, &[c.clone(), b.clone(), a.clone()]).unwrap()),
            [("README.md".into(), 'M'), ("src/deep/a.txt".into(), 'A')]
        );

        let details = details(&repo, &[c.clone(), root.clone()]).unwrap();
        assert_eq!(details.len(), 2);
        assert_eq!(details[0].oid, c);
        assert_eq!(details[0].message, "edit readme, drop b");
        assert_eq!(details[0].parents.len(), 1);
        assert_eq!(details[0].author, "Test");
        assert_eq!(details[1].oid, root);
        assert!(details[1].parents.is_empty());
        assert!(details[0].commit_time >= details[1].commit_time);
    }

    #[test]
    fn follows_renames_and_merges_against_the_first_parent() {
        let sb = Sandbox::new();
        let repo = sb.repo("repo");
        sb.commit(
            &repo,
            "old.txt",
            "a file with enough text to be recognised as renamed",
        );
        git_ok(&repo, &["switch", "-q", "-c", "side"]);
        git_ok(&repo, &["mv", "old.txt", "new.txt"]);
        sb.git_timed(&repo, &["commit", "-q", "-m", "rename"]);
        let renamed = git_ok(&repo, &["rev-parse", "HEAD"]).trim().to_string();
        git_ok(&repo, &["switch", "-q", "main"]);
        sb.commit(&repo, "other.txt", "other");
        sb.git_timed(
            &repo,
            &["merge", "-q", "--no-ff", "-m", "merge side", "side"],
        );
        let merge = git_ok(&repo, &["rev-parse", "HEAD"]).trim().to_string();

        let files = changed_files(&repo, &[renamed]).unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].status, 'R');
        assert_eq!(files[0].path, "new.txt");
        assert_eq!(files[0].old_path.as_deref(), Some("old.txt"));
        let files = changed_files(&repo, &[merge]).unwrap();
        assert_eq!(statuses(&files), [("new.txt".into(), 'R')]);
    }

    #[test]
    fn rejects_anything_but_commit_ids() {
        let sb = Sandbox::new();
        let repo = sb.repo("repo");
        assert!(changed_files(&repo, &["--output=x".into()]).is_err());
        assert!(details(&repo, &["HEAD".into()]).is_err());
    }

    #[test]
    fn combines_statuses_in_order() {
        let ch = |p: &str, s: char, old: Option<&str>| FileChange {
            version: None,
            path: p.into(),
            old_path: old.map(String::from),
            status: s,
        };
        let first = vec![ch("a", 'A', None), ch("b", 'M', None), ch("c", 'D', None)];
        let second = vec![
            ch("a2", 'R', Some("a")),
            ch("b", 'D', None),
            ch("c", 'A', None),
        ];
        let net = combine(vec![&first, &second]);
        assert_eq!(
            statuses(&net),
            [("a2".into(), 'A'), ("b".into(), 'D'), ("c".into(), 'M')]
        );
    }
}
