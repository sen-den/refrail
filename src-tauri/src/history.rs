//! A file's history: the commits that changed it up to a revision, following renames
//! (`git log --follow`), each with the path the file had in that commit. And a few lines'
//! history (`git log -L`): the commits that changed those lines, each with only that part of its
//! diff. Read only.

use std::path::Path;

use serde::Serialize;

use crate::diff::{FileDiff, Section, parse_patches};
use crate::git::{GitError, SLOW, git};

/// Entries read at most; past them the history says there are more.
pub const MAX_ENTRIES: usize = 5000;

/// Commits a lines' history reads at most, each with its diff of the lines: 1,113 commits of
/// ksu24.back's busiest file read in 0.3 s as 716 KB of patches.
pub const MAX_LINE_ENTRIES: usize = 1000;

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

/// A commit that changed the lines, with only the part of its diff that touched them.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LineEntry {
    #[serde(flatten)]
    pub entry: HistoryEntry,
    pub diff: FileDiff,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LineHistory {
    pub entries: Vec<LineEntry>,
    /// More commits changed the lines than [`MAX_LINE_ENTRIES`].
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

/// The commits that changed lines `start` to `end` of `path` as they are at `rev`, newest first,
/// following the lines through edits, moves and renames as `git log -L` does.
pub fn line_history(
    repo: &Path,
    rev: &str,
    path: &str,
    start: u32,
    end: u32,
) -> Result<LineHistory, GitError> {
    check_rev(rev)?;
    if path.is_empty() || path.contains(['\0', '\n']) {
        return Err(refused(format!("not a path: {path:?}")));
    }
    if start == 0 || end < start {
        return Err(refused(format!("not a range of lines: {start}–{end}")));
    }
    let range = format!("-L{start},{end}:{path}");
    let limit = format!("-n{}", MAX_LINE_ENTRIES + 1);
    let out = git([
        "log",
        &range,
        "--no-color",
        "--no-ext-diff",
        "--no-textconv",
        &limit,
        "--format=%x1e%H%x1f%an%x1f%ae%x1f%at%x1f%s",
        rev,
    ])
    .cwd(repo)
    .timeout(SLOW)
    .text()?;
    let mut entries = parse_lines(&out, path);
    let more = entries.len() > MAX_LINE_ENTRIES;
    entries.truncate(MAX_LINE_ENTRIES);
    Ok(LineHistory { entries, more })
}

/// Reads `git log -L` records: `\x1e`, the fields split by `\x1f`, a newline, then the commit's
/// patch of the lines.
fn parse_lines(out: &str, path: &str) -> Vec<LineEntry> {
    let mut entries = Vec::new();
    for record in out.split('\x1e').skip(1) {
        let (head, patch) = record.split_once('\n').unwrap_or((record, ""));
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
        let (patches, truncated) = parse_patches(patch);
        let first = patches.first();
        let status = match first {
            None => "",
            Some(p) if p.old_path.is_none() => "A",
            Some(p) if p.new_path.is_none() => "D",
            Some(p) if p.old_path != p.new_path => "R",
            Some(_) => "M",
        };
        let entry_path = first
            .and_then(|p| p.new_path.clone().or_else(|| p.old_path.clone()))
            .unwrap_or_else(|| path.to_string());
        let old_path = first
            .filter(|_| status == "R")
            .and_then(|p| p.old_path.clone());
        entries.push(LineEntry {
            entry: HistoryEntry {
                oid: oid.to_string(),
                author: author.to_string(),
                email: email.to_string(),
                time: time.trim().parse().unwrap_or(0),
                subject: subject.trim_end().to_string(),
                path: entry_path,
                old_path,
                status: status.to_string(),
            },
            diff: FileDiff {
                sections: vec![Section {
                    oid: None,
                    subject: None,
                    patches,
                }],
                combined: true,
                truncated,
            },
        });
    }
    entries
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

    /// A function of four lines, under `above` lines of header, with `exam` as its last word.
    fn grades(above: usize, exam: &str) -> String {
        let mut text: String = (0..above).map(|i| format!("# header {i}\n")).collect();
        text.push_str(&format!(
            "def final_grade(marks, exam):\n    mean = average(marks)\n    if mean is None:\n        return {exam}\n"
        ));
        text.push_str("\ndef other():\n    return 1\n");
        text
    }

    #[test]
    fn follows_lines_through_edits_but_not_through_moves() {
        let sb = Sandbox::new();
        let repo = sb.repo("r");
        let day = 1_700_100_000;
        let first = sb.commit_at(
            &repo,
            &[("grades.py", &grades(2, "exam"))],
            "write it",
            (day, "+0000"),
            None,
        );
        sb.commit_at(
            &repo,
            &[("grades.py", &grades(2, "exam or 0"))],
            "an empty exam is zero",
            (day + 10, "+0000"),
            None,
        );
        sb.commit_at(
            &repo,
            &[("grades.py", &grades(2, "exam or 1"))],
            "an empty exam is one",
            (day + 20, "+0000"),
            None,
        );
        // Three more lines of header push the function down without changing it.
        sb.commit_at(
            &repo,
            &[("grades.py", &grades(5, "exam or 1"))],
            "a longer header",
            (day + 30, "+0000"),
            None,
        );

        // The function is lines 6–9 now.
        let h = line_history(&repo, "HEAD", "grades.py", 6, 9).unwrap();
        let subjects: Vec<_> = h.entries.iter().map(|e| e.entry.subject.as_str()).collect();
        assert_eq!(
            subjects,
            ["an empty exam is one", "an empty exam is zero", "write it"]
        );
        assert!(!h.more);
        assert_eq!(h.entries[2].entry.oid, first);
        assert_eq!(h.entries[2].entry.status, "A");
        assert_eq!(h.entries[0].entry.status, "M");
        assert_eq!(h.entries[0].entry.path, "grades.py");
        // Each entry has only its part of the diff, at the lines as they were then.
        let hunks = &h.entries[0].diff.sections[0].patches[0].hunks;
        assert_eq!(hunks.len(), 1);
        let changed: Vec<_> = hunks[0]
            .lines
            .iter()
            .filter(|l| l.kind != ' ')
            .map(|l| (l.kind, l.text.as_str()))
            .collect();
        assert_eq!(
            changed,
            [
                ('-', "        return exam or 0"),
                ('+', "        return exam or 1")
            ]
        );
        assert_eq!(hunks[0].lines[0].new, Some(3));

        // Ranges are checked, and lines past the end are git's error, not a panic.
        assert!(line_history(&repo, "HEAD", "grades.py", 0, 3).is_err());
        assert!(line_history(&repo, "HEAD", "grades.py", 5, 4).is_err());
        assert!(line_history(&repo, "--all", "grades.py", 1, 2).is_err());
        assert!(line_history(&repo, "HEAD", "grades.py", 400, 410).is_err());
    }

    #[test]
    fn follows_lines_across_a_rename() {
        let sb = Sandbox::new();
        let repo = sb.repo("r");
        let day = 1_700_100_000;
        sb.commit_at(
            &repo,
            &[("grades.py", &grades(0, "exam"))],
            "write it",
            (day, "+0000"),
            None,
        );
        git_ok(&repo, &["mv", "grades.py", "marks.py"]);
        sb.git_timed(&repo, &["commit", "-q", "-m", "grades.py becomes marks.py"]);
        sb.commit_at(
            &repo,
            &[("marks.py", &grades(0, "exam or 0"))],
            "an empty exam is zero",
            (day + 10_000_000, "+0000"),
            None,
        );

        let h = line_history(&repo, "HEAD", "marks.py", 1, 4).unwrap();
        let rows: Vec<_> = h
            .entries
            .iter()
            .map(|e| (e.entry.subject.as_str(), e.entry.path.as_str()))
            .collect();
        assert_eq!(
            rows,
            [
                ("an empty exam is zero", "marks.py"),
                ("write it", "grades.py")
            ]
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
