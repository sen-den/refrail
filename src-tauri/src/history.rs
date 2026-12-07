//! A file's history: the commits that changed it up to a revision, following renames
//! (`git log --follow`), each with the path the file had in that commit. Read only.

use std::path::Path;

use serde::Serialize;

use crate::git::{GitError, git};

/// Entries read at most; past them the history says there are more.
pub const MAX_ENTRIES: usize = 5000;

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryEntry {
    pub oid: String,
    pub author: String,
    pub email: String,
    /// Author time in seconds.
    pub time: i64,
    pub subject: String,
    /// The file's path in this commit; for a deletion, the path it had before.
    pub path: String,
    /// The path before this commit renamed or copied the file.
    pub old_path: Option<String>,
    /// git's status letter (A, M, D, R, C or T); empty for a merge git shows without a diff.
    pub status: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FileHistory {
    pub entries: Vec<HistoryEntry>,
    /// More commits changed the file than [`MAX_ENTRIES`].
    pub more: bool,
}

fn refused(message: String) -> GitError {
    GitError::Output {
        command: "refrail".into(),
        message,
    }
}

/// `HEAD`, a commit id or a full ref name: never an option or a range.
fn check_rev(rev: &str) -> Result<(), GitError> {
    if rev == "HEAD" {
        return Ok(());
    }
    crate::diff::check_ref(rev)
}

/// The commits that changed `path`, newest first, from `rev` back, following renames.
pub fn file_history(repo: &Path, rev: &str, path: &str) -> Result<FileHistory, GitError> {
    check_rev(rev)?;
    if path.is_empty() || path.contains(['\0', '\n']) {
        return Err(refused(format!("not a path: {path:?}")));
    }
    let limit = format!("-n{}", MAX_ENTRIES + 1);
    let out = git([
        "log",
        "--follow",
        "-M",
        "--name-status",
        "-z",
        "--no-relative",
        &limit,
        "--format=%x1e%H%x1f%an%x1f%ae%x1f%at%x1f%s",
        rev,
        "--",
        path,
    ])
    .cwd(repo)
    .text()?;
    let mut entries = parse(&out, path);
    let more = entries.len() > MAX_ENTRIES;
    entries.truncate(MAX_ENTRIES);
    Ok(FileHistory { entries, more })
}

/// Reads `git log -z --name-status` records: `\x1e` and the fields split by `\x1f`, a NUL, then
/// a newline, the status and the path (two paths for a rename), each ended by a NUL.
fn parse(out: &str, path: &str) -> Vec<HistoryEntry> {
    // The file's name at the commit being read, going back in time.
    let mut current = path.to_string();
    let mut entries = Vec::new();
    for record in out.split('\x1e').skip(1) {
        let (head, files) = record.split_once('\0').unwrap_or((record, ""));
        let mut fields = head.splitn(5, '\x1f');
        let (Some(oid), Some(author), Some(email), Some(time), Some(subject)) = (
            fields.next(),
            fields.next(),
            fields.next(),
            fields.next(),
            fields.next(),
        ) else {
            continue;
        };
        let mut names = files
            .trim_start_matches('\n')
            .split('\0')
            .filter(|s| !s.is_empty());
        let (status, entry_path, old_path) = match names.next() {
            Some(s) if s.starts_with(['R', 'C']) => {
                let old = names.next().unwrap_or(&current).to_string();
                let new = names.next().unwrap_or(&current).to_string();
                (s[..1].to_string(), new, Some(old))
            }
            Some(s) => {
                let name = names.next().unwrap_or(&current).to_string();
                (s.chars().take(1).collect(), name, None)
            }
            None => (String::new(), current.clone(), None),
        };
        current = match (&old_path, status.as_str()) {
            (Some(old), "R") => old.clone(),
            _ => entry_path.clone(),
        };
        entries.push(HistoryEntry {
            oid: oid.to_string(),
            author: author.to_string(),
            email: email.to_string(),
            time: time.trim().parse().unwrap_or(0),
            subject: subject.to_string(),
            path: entry_path,
            old_path,
            status,
        });
    }
    entries
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{Sandbox, git_ok};

    fn statuses(h: &FileHistory) -> Vec<(String, String, Option<String>)> {
        h.entries
            .iter()
            .map(|e| (e.status.clone(), e.path.clone(), e.old_path.clone()))
            .collect()
    }

    #[test]
    fn follows_a_file_across_a_rename() {
        let sb = Sandbox::new();
        let repo = sb.repo("r");
        std::fs::create_dir_all(repo.join("app")).unwrap();
        let first = sb.commit(&repo, "app/grades.py", "grades: the first version");
        sb.commit(&repo, "other.txt", "an unrelated change");
        sb.commit(&repo, "app/grades.py", "grades: the second version");
        git_ok(&repo, &["mv", "app/grades.py", "app/marks.py"]);
        sb.git_timed(&repo, &["commit", "-q", "-m", "grades.py becomes marks.py"]);
        let last = sb.commit(&repo, "app/marks.py", "marks: a change after the rename");

        let h = file_history(&repo, "HEAD", "app/marks.py").unwrap();
        assert!(!h.more);
        assert_eq!(
            statuses(&h),
            [
                ("M".into(), "app/marks.py".into(), None),
                (
                    "R".into(),
                    "app/marks.py".into(),
                    Some("app/grades.py".into())
                ),
                ("M".into(), "app/grades.py".into(), None),
                ("A".into(), "app/grades.py".into(), None),
            ]
        );
        assert_eq!(h.entries[0].oid, last);
        assert_eq!(h.entries[3].oid, first);
        assert_eq!(h.entries[3].subject, "grades: the first version");
        assert!(h.entries[0].time > h.entries[3].time);
        assert!(!h.entries[0].author.is_empty() && h.entries[0].email.contains('@'));

        // From an older revision, the history ends there, under the name the file had then.
        let h = file_history(&repo, &first, "app/grades.py").unwrap();
        assert_eq!(statuses(&h), [("A".into(), "app/grades.py".into(), None)]);
    }

    #[test]
    fn lists_a_file_deleted_and_added_again() {
        let sb = Sandbox::new();
        let repo = sb.repo("r");
        sb.commit(&repo, "notes.md", "notes: the first life");
        git_ok(&repo, &["rm", "-q", "notes.md"]);
        sb.git_timed(&repo, &["commit", "-q", "-m", "notes go"]);
        sb.commit(&repo, "notes.md", "notes: back again");

        let h = file_history(&repo, "HEAD", "notes.md").unwrap();
        let kinds: Vec<_> = h.entries.iter().map(|e| e.status.as_str()).collect();
        assert_eq!(kinds, ["A", "D", "A"]);
        assert!(h.entries.iter().all(|e| e.path == "notes.md"));
        assert_eq!(h.entries[1].subject, "notes go");
    }

    #[test]
    fn a_path_that_never_existed_has_no_history() {
        let sb = Sandbox::new();
        let repo = sb.repo("r");
        let h = file_history(&repo, "HEAD", "nowhere/never.txt").unwrap();
        assert!(h.entries.is_empty() && !h.more);
    }

    #[test]
    fn refuses_options_and_ranges() {
        let sb = Sandbox::new();
        let repo = sb.repo("r");
        assert!(file_history(&repo, "--all", "README.md").is_err());
        assert!(file_history(&repo, "HEAD~1..HEAD", "README.md").is_err());
        assert!(file_history(&repo, "HEAD", "").is_err());
        let head = git_ok(&repo, &["rev-parse", "HEAD"]).trim().to_string();
        assert_eq!(
            file_history(&repo, &head, "README.md")
                .unwrap()
                .entries
                .len(),
            1
        );
        assert_eq!(
            file_history(&repo, "refs/heads/main", "README.md")
                .unwrap()
                .entries
                .len(),
            1
        );
    }

    #[test]
    fn reads_merges_shown_without_a_diff() {
        let out =
            "\x1eaaa\x1fA\x1fa@x\x1f10\x1fmerge\0\x1ebbb\x1fB\x1fb@x\x1f5\x1fadd\0\nA\0f.txt\0";
        let entries = parse(out, "f.txt");
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].status, "");
        assert_eq!(entries[0].path, "f.txt");
        assert_eq!(entries[1].time, 5);
    }
}
