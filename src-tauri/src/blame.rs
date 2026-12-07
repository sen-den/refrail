//! Who wrote each line of a file at a commit, for the blame column of the diff viewers. Read
//! only: `git blame --incremental`, `git log --no-walk`, `git rev-parse`, `git merge-base`.
//!
//! Each side of a diff is blamed at its own revision, so the lines a change removed say who
//! wrote them and when:
//! - one commit or a first-parent chain: the left side at the oldest commit's first parent (a
//!   root commit has none), the right side at the newest commit;
//! - a commit's own section of a selection with gaps: its first parent and itself;
//! - a branch against a base: their merge-base and the branch tip.
//!
//! A blame at a commit never changes, so the last [`CACHED`] files are kept in memory as read.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};

use serde::{Deserialize, Serialize};

use crate::commit;
use crate::diff::{self, DiffSpec, Whitespace};
use crate::git::{self, GitError, git};
use crate::refs::check_oid;

/// Most sections of a selection with gaps that are blamed; past it the viewer turns blame off.
pub const MAX_SECTIONS: usize = 10;

/// Files whose blame is kept in memory.
const CACHED: usize = 64;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BlameCommit {
    pub oid: String,
    /// The author as committed, after `.mailmap`.
    pub author: String,
    /// Without the angle brackets git writes around it.
    pub email: String,
    /// Author time in seconds; None when blame gave no headers for the commit.
    pub time: Option<i64>,
    pub summary: String,
    /// The file's path in that commit, which differs from today's after a rename.
    pub path: String,
}

/// A file's lines by the commit that wrote them.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct FileBlame {
    pub commits: Vec<BlameCommit>,
    /// Runs of lines from one commit, in line order: (first line counted from 1, lines, index
    /// into `commits`).
    pub runs: Vec<(u32, u32, u32)>,
}

/// Reads `git blame --incremental`: a group line (`<oid> <orig> <final> <lines>`), the commit's
/// headers the first time the commit appears, and `filename` closing the group.
pub fn parse(text: &str) -> FileBlame {
    let mut blame = FileBlame::default();
    let mut index: HashMap<String, u32> = HashMap::new();
    // The group being read: its commit, first line and number of lines.
    let mut group: Option<(String, u32, u32)> = None;
    let mut head = BlameCommit::default();
    for line in text.lines() {
        let mut words = line.split(' ');
        let first = words.next().unwrap_or_default();
        if first.len() >= 40 && first.bytes().all(|b| b.is_ascii_hexdigit()) {
            let mut number = || words.next().and_then(|n| n.parse::<u32>().ok());
            let (_orig, at, count) = (number(), number(), number());
            group = Some((first.to_string(), at.unwrap_or(0), count.unwrap_or(0)));
            head = BlameCommit {
                oid: first.to_string(),
                ..Default::default()
            };
            continue;
        }
        if group.is_none() {
            continue;
        }
        if let Some(v) = line.strip_prefix("author-mail ") {
            head.email = v.trim_start_matches('<').trim_end_matches('>').to_string();
        } else if let Some(v) = line.strip_prefix("author-time ") {
            head.time = v.parse().ok();
        } else if let Some(v) = line.strip_prefix("author ") {
            head.author = v.to_string();
        } else if let Some(v) = line.strip_prefix("summary ") {
            head.summary = v.to_string();
        } else if let Some(v) = line.strip_prefix("filename ") {
            let Some((oid, at, count)) = group.take() else {
                continue;
            };
            let commit = match index.get(&oid) {
                Some(&i) => i,
                None => {
                    let i = u32::try_from(blame.commits.len()).unwrap_or(u32::MAX);
                    head.path = v.to_string();
                    blame.commits.push(std::mem::take(&mut head));
                    index.insert(oid, i);
                    i
                }
            };
            if count > 0 {
                blame.runs.push((at, count, commit));
            }
        }
    }
    blame.runs.sort_unstable();
    // git splits a commit's lines into several groups when they came from different places.
    let mut runs: Vec<(u32, u32, u32)> = Vec::with_capacity(blame.runs.len());
    for run in blame.runs {
        match runs.last_mut() {
            Some(last) if last.2 == run.2 && last.0 + last.1 == run.0 => last.1 += run.1,
            _ => runs.push(run),
        }
    }
    blame.runs = runs;
    blame
}

/// (repo, commit, path, whitespace ignored)
type Key = (PathBuf, String, String, bool);

/// The blames read, the least recently used first.
type Kept = VecDeque<(Key, Arc<FileBlame>)>;

static CACHE: LazyLock<Mutex<Kept>> = LazyLock::new(|| Mutex::new(VecDeque::new()));

fn cache() -> MutexGuard<'static, Kept> {
    CACHE.lock().unwrap_or_else(|e| e.into_inner())
}

/// `path` as `oid` has it, line by line, with `-w` when whitespace is ignored. Read once per
/// (repo, commit, path, whitespace) while it stays among the last [`CACHED`].
pub fn at(repo: &Path, oid: &str, path: &str, ignore_ws: bool) -> Result<Arc<FileBlame>, GitError> {
    check_oid(oid)?;
    let key: Key = (
        repo.to_path_buf(),
        oid.to_string(),
        path.to_string(),
        ignore_ws,
    );
    {
        let mut kept = cache();
        if let Some(i) = kept.iter().position(|(k, _)| *k == key) {
            let hit = kept.remove(i).expect("found above");
            let blame = Arc::clone(&hit.1);
            kept.push_back(hit);
            return Ok(blame);
        }
    }
    let mut args = vec!["-c", "core.quotePath=false", "blame", "--incremental"];
    if ignore_ws {
        args.push("-w");
    }
    args.extend([oid, "--", path]);
    let out = git(args).cwd(repo).timeout(git::SLOW).run()?;
    let blame = Arc::new(parse(&String::from_utf8_lossy(&out)));
    let mut kept = cache();
    if !kept.iter().any(|(k, _)| *k == key) {
        kept.push_back((key, Arc::clone(&blame)));
        while kept.len() > CACHED {
            kept.pop_front();
        }
    }
    Ok(blame)
}

/// One section of a file's diff, as the viewer shows it: the commit it belongs to (a selection
/// with gaps) and the file's path on each side (None where the file is not there).
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SectionFile {
    pub oid: Option<String>,
    pub old_path: Option<String>,
    pub new_path: Option<String>,
}

/// The blame of each side of a section.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct SideBlame {
    pub left: Option<FileBlame>,
    pub right: Option<FileBlame>,
}

fn refused(message: String) -> GitError {
    GitError::Output {
        command: "refrail".into(),
        message,
    }
}

/// The commits a section's sides are blamed at: (left, right), either missing.
pub(crate) type Sides = (Option<String>, Option<String>);

/// The revisions each section's sides are blamed at.
fn revisions(
    repo: &Path,
    spec: &DiffSpec,
    sections: &[SectionFile],
) -> Result<Vec<Sides>, GitError> {
    let own: Vec<String> = sections.iter().filter_map(|s| s.oid.clone()).collect();
    if !own.is_empty() {
        // Each section is one of the selected commits, against its first parent.
        let DiffSpec::Commits { oids } = spec else {
            return Err(refused("a comparison has no per-commit sections".into()));
        };
        let selected: HashSet<&String> = oids.iter().collect();
        if let Some(stray) = own.iter().find(|o| !selected.contains(o)) {
            return Err(refused(format!("{stray} is not in the selection")));
        }
        let parents: HashMap<String, Option<String>> = commit::details(repo, &own)?
            .into_iter()
            .map(|d| (d.oid, d.parents.into_iter().next()))
            .collect();
        return sections
            .iter()
            .map(|s| {
                let oid = s
                    .oid
                    .clone()
                    .ok_or_else(|| refused("a section without its commit".into()))?;
                let parent = parents.get(&oid).cloned().flatten();
                Ok((parent, Some(oid)))
            })
            .collect();
    }
    let sides = match spec {
        DiffSpec::Commits { oids } => {
            // Newest first: the newest is the right side, the oldest one's parent the left.
            let oldest = oids.last().expect("checked: at least one commit");
            let parent = commit::details(repo, std::slice::from_ref(oldest))?
                .into_iter()
                .next()
                .and_then(|d| d.parents.into_iter().next());
            (parent, Some(oids[0].clone()))
        }
        DiffSpec::Between { from, to } => {
            (Some(commit_of(repo, from)?), Some(commit_of(repo, to)?))
        }
        DiffSpec::Worktree { .. } => {
            return Err(refused("a worktree's sides are read in worktree.rs".into()));
        }
        DiffSpec::Compare { base, head } => {
            let tip = commit_of(repo, head)?;
            // No common history leaves the left side unblamed.
            let fork = git(["merge-base", base.as_str(), head.as_str()])
                .cwd(repo)
                .text()
                .ok()
                .map(|t| t.trim().to_string())
                .filter(|t| !t.is_empty());
            (fork, Some(tip))
        }
    };
    Ok(vec![sides; sections.len()])
}

/// The commit a ref or commit id names.
fn commit_of(repo: &Path, rev: &str) -> Result<String, GitError> {
    Ok(git([
        "rev-parse",
        "--verify",
        "--end-of-options",
        &format!("{rev}^{{commit}}"),
    ])
    .cwd(repo)
    .text()?
    .trim()
    .to_string())
}

/// The commit each side of each section of a file's diff is read at (None: that side has no
/// commit, as a root commit's left side), the same commits blame reads, for a link to a line.
pub fn diff_sides(
    repo: &Path,
    spec: &DiffSpec,
    sections: &[SectionFile],
) -> Result<Vec<Sides>, GitError> {
    diff::check_spec(spec)?;
    if let DiffSpec::Worktree { path } = spec {
        return crate::worktree::diff_sides(repo, path, sections);
    }
    revisions(repo, spec, sections)
}

/// Whether a commit is on any of origin's branches as last fetched, so a link to it on GitHub
/// opens.
pub fn on_origin(repo: &Path, oid: &str) -> Result<bool, GitError> {
    check_oid(oid)?;
    let out = git([
        "for-each-ref",
        "--count=1",
        "--format=%(refname)",
        "--contains",
        oid,
        "refs/remotes/origin/",
    ])
    .cwd(repo)
    .text()?;
    Ok(!out.trim().is_empty())
}

/// The blame of both sides of each section of a file's diff under `spec`, with `-w` when the
/// viewer ignores whitespace (git has no blame option for blank lines). The blames run at once,
/// as many as `git.rs` lets run.
pub fn diff_blame(
    repo: &Path,
    spec: &DiffSpec,
    sections: &[SectionFile],
    whitespace: Whitespace,
) -> Result<Vec<SideBlame>, GitError> {
    diff::check_spec(spec)?;
    if sections.len() > MAX_SECTIONS {
        return Err(refused(format!(
            "blame covers at most {MAX_SECTIONS} commits of a selection with gaps"
        )));
    }
    if let DiffSpec::Worktree { path } = spec {
        return crate::worktree::diff_blame(repo, path, sections, whitespace);
    }
    let ignore_ws = whitespace != Whitespace::Keep;
    let revs = revisions(repo, spec, sections)?;
    // (section, right side, revision, path)
    let mut jobs: Vec<(usize, bool, String, String)> = Vec::new();
    for (i, (section, (left, right))) in sections.iter().zip(revs).enumerate() {
        let path = |p: &Option<String>| p.clone().filter(|p| !p.is_empty());
        if let (Some(rev), Some(path)) = (left, path(&section.old_path)) {
            jobs.push((i, false, rev, path));
        }
        if let (Some(rev), Some(path)) = (right, path(&section.new_path)) {
            jobs.push((i, true, rev, path));
        }
    }
    let results: Vec<Result<Arc<FileBlame>, GitError>> = std::thread::scope(|scope| {
        let running: Vec<_> = jobs
            .iter()
            .map(|(_, _, rev, path)| scope.spawn(move || at(repo, rev, path, ignore_ws)))
            .collect();
        running
            .into_iter()
            .map(|h| {
                h.join()
                    .unwrap_or_else(|_| Err(refused("a blame thread failed".into())))
            })
            .collect()
    });
    let mut out = vec![SideBlame::default(); sections.len()];
    for ((i, right, _, _), result) in jobs.iter().zip(results) {
        let blame = Some(FileBlame::clone(result?.as_ref()));
        if *right {
            out[*i].right = blame;
        } else {
            out[*i].left = blame;
        }
    }
    Ok(out)
}

/// Where a line's last change started from, for "Blame before this change": the commit blame
/// went on to (the parent of the one that wrote the line), the file's path there, and the line's
/// number in the commit that wrote it, which is near where it stood before.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Previous {
    pub commit: String,
    pub path: String,
    pub line: u32,
}

/// Line `line` of `path` at `commit`, followed back past the commit that wrote it. None when
/// that commit added the file, or is a root commit: there is nothing before it.
pub fn previous(
    repo: &Path,
    commit: &str,
    path: &str,
    line: u32,
) -> Result<Option<Previous>, GitError> {
    check_oid(commit)?;
    let range = format!("{line},{line}");
    let out = git([
        "-c",
        "core.quotePath=false",
        "blame",
        "--porcelain",
        "-L",
        &range,
        commit,
        "--",
        path,
    ])
    .cwd(repo)
    .timeout(git::SLOW)
    .run()?;
    Ok(parse_previous(&String::from_utf8_lossy(&out)))
}

/// `blame --porcelain` of one line: `<oid> <line there> <line here> <n>`, the commit's headers
/// with `previous <oid> <path>` unless it added the file, then the line itself after a tab.
fn parse_previous(text: &str) -> Option<Previous> {
    let mut lines = text.lines();
    let line = lines.next()?.split(' ').nth(1)?.parse().ok()?;
    for l in lines {
        if l.starts_with('\t') {
            break;
        }
        if let Some(rest) = l.strip_prefix("previous ") {
            let (commit, path) = rest.split_once(' ')?;
            return Some(Previous {
                commit: commit.to_string(),
                path: path.to_string(),
                line,
            });
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{Sandbox, git_ok};

    #[test]
    fn follows_a_line_back_past_the_commit_that_wrote_it_and_its_rename() {
        let sb = Sandbox::new();
        let repo = sb.repo("theta");
        let a = sb.commit_at(
            &repo,
            &[("a.txt", "one\ntwo\nthree\n")],
            "feat: a",
            (1_700_000_100, "+0000"),
            None,
        );
        // Renamed and changed in one commit, then two lines added on top.
        git_ok(&repo, &["mv", "a.txt", "b.txt"]);
        let b = sb.commit_at(
            &repo,
            &[("b.txt", "zero\none\nTWO\nthree\n")],
            "fix: b",
            (1_700_000_200, "+0000"),
            None,
        );
        let c = sb.commit_at(
            &repo,
            &[("b.txt", "new1\nnew2\nzero\none\nTWO\nthree\n")],
            "feat: c",
            (1_700_000_300, "+0000"),
            None,
        );
        // "TWO", line 5 now, was line 3 of b's version; before b the file was a.txt.
        assert_eq!(
            previous(&repo, &c, "b.txt", 5).unwrap(),
            Some(Previous {
                commit: a.clone(),
                path: "a.txt".into(),
                line: 3
            })
        );
        // "new1" was written by c itself: before it, b's b.txt.
        assert_eq!(
            previous(&repo, &c, "b.txt", 1).unwrap(),
            Some(Previous {
                commit: b.clone(),
                path: "b.txt".into(),
                line: 1
            })
        );
        // "one" came with a, which added the file: nothing before it.
        assert_eq!(previous(&repo, &c, "b.txt", 4).unwrap(), None);
        assert!(previous(&repo, "main", "b.txt", 1).is_err());
        assert!(previous(&repo, &c, "b.txt", 99).is_err());
    }

    const OLGA: (&str, &str) = ("Olga", "olga@example.com");
    const IVAN: (&str, &str) = ("Ivan", "ivan@example.com");

    /// Each line's commit, by its index in `oids`; '?' for a commit not among them.
    fn owners(blame: &FileBlame, oids: &[&String]) -> String {
        let mut out = String::new();
        for &(_, count, commit) in &blame.runs {
            let oid = &blame.commits[commit as usize].oid;
            let mark = oids
                .iter()
                .position(|o| *o == oid)
                .map_or('?', |i| char::from_digit(i as u32, 10).unwrap());
            out.extend(std::iter::repeat_n(mark, count as usize));
        }
        out
    }

    fn section(oid: Option<&String>, old: Option<&str>, new: Option<&str>) -> SectionFile {
        SectionFile {
            oid: oid.cloned(),
            old_path: old.map(String::from),
            new_path: new.map(String::from),
        }
    }

    fn commits(oids: &[&String]) -> DiffSpec {
        DiffSpec::Commits {
            oids: oids.iter().map(|o| o.to_string()).collect(),
        }
    }

    #[test]
    fn parses_runs_and_commits() {
        let a = "a".repeat(40);
        let b = "b".repeat(40);
        let text = format!(
            "{b} 2 3 1\nauthor Ivan\nauthor-mail <ivan@x>\nauthor-time 1600000000\nauthor-tz +0200\nsummary fix: the third line\nprevious {a} old.txt\nfilename f.txt\n\
             {a} 1 1 2\nauthor Olga\nauthor-mail <olga@x>\nauthor-time 1700000000\nsummary feat: start\nboundary\nfilename old.txt\n\
             {a} 4 4 1\nfilename old.txt\n{a} 3 5 2\nfilename old.txt\n"
        );
        let blame = parse(&text);
        assert_eq!(
            blame.runs,
            [(1, 2, 1), (3, 1, 0), (4, 3, 1)],
            "in line order, the two groups of lines 4 to 6 joined"
        );
        assert_eq!(
            blame.commits[0],
            BlameCommit {
                oid: b.clone(),
                author: "Ivan".into(),
                email: "ivan@x".into(),
                time: Some(1_600_000_000),
                summary: "fix: the third line".into(),
                path: "f.txt".into(),
            }
        );
        assert_eq!(blame.commits[1].path, "old.txt");
        assert_eq!(blame.commits.len(), 2);
    }

    #[test]
    fn blames_each_side_of_a_commit_at_its_own_revision() {
        let sb = Sandbox::new();
        let repo = sb.repo("r");
        let a = sb.commit_at(
            &repo,
            &[("f.txt", "one\ntwo\nthree\n")],
            "feat: f",
            (1_700_000_100, "+0000"),
            Some(OLGA),
        );
        let b = sb.commit_at(
            &repo,
            &[("f.txt", "one\nTWO\nthree\nfour\n")],
            "fix: two",
            (1_700_000_200, "+0000"),
            Some(IVAN),
        );
        let sides = diff_blame(
            &repo,
            &commits(&[&b]),
            &[section(None, Some("f.txt"), Some("f.txt"))],
            Whitespace::Keep,
        )
        .unwrap();
        let left = sides[0].left.as_ref().unwrap();
        let right = sides[0].right.as_ref().unwrap();
        assert_eq!(owners(left, &[&a, &b]), "000", "the removed line is Olga's");
        assert_eq!(owners(right, &[&a, &b]), "0101");
        let ivan = &right.commits[right.runs[1].2 as usize];
        assert_eq!(
            (ivan.author.as_str(), ivan.email.as_str()),
            ("Ivan", "ivan@example.com")
        );
        assert_eq!(
            (ivan.time, ivan.summary.as_str()),
            (Some(1_700_000_200), "fix: two")
        );

        // An added file has nothing on the left.
        let added = diff_blame(
            &repo,
            &commits(&[&a]),
            &[section(None, None, Some("f.txt"))],
            Whitespace::Keep,
        )
        .unwrap();
        assert!(added[0].left.is_none() && added[0].right.is_some());

        // A root commit has no parent to blame the left side at.
        let root = git_ok(&repo, &["rev-list", "--max-parents=0", "HEAD"])
            .trim()
            .to_string();
        let first = diff_blame(
            &repo,
            &commits(&[&root]),
            &[section(None, Some("README.md"), Some("README.md"))],
            Whitespace::Keep,
        )
        .unwrap();
        assert!(first[0].left.is_none());
        assert_eq!(owners(first[0].right.as_ref().unwrap(), &[&root]), "0");
    }

    #[test]
    fn blames_a_chain_whole_and_a_selection_with_gaps_per_commit() {
        let sb = Sandbox::new();
        let repo = sb.repo("r");
        let a = sb.commit_at(
            &repo,
            &[("f.txt", "1\n2\n3\n")],
            "a",
            (1_700_000_100, "+0000"),
            Some(OLGA),
        );
        let b = sb.commit_at(
            &repo,
            &[("f.txt", "1\nb\n3\n")],
            "b",
            (1_700_000_200, "+0000"),
            Some(IVAN),
        );
        let c = sb.commit_at(
            &repo,
            &[("f.txt", "1\nb\nc\n")],
            "c",
            (1_700_000_300, "+0000"),
            Some(OLGA),
        );
        let file = || section(None, Some("f.txt"), Some("f.txt"));
        let chain = diff_blame(&repo, &commits(&[&c, &b]), &[file()], Whitespace::Keep).unwrap();
        assert_eq!(
            owners(chain[0].left.as_ref().unwrap(), &[&a, &b, &c]),
            "000",
            "at b's parent"
        );
        assert_eq!(
            owners(chain[0].right.as_ref().unwrap(), &[&a, &b, &c]),
            "012"
        );

        let gaps = diff_blame(
            &repo,
            &commits(&[&c, &a]),
            &[
                section(Some(&a), None, Some("f.txt")),
                section(Some(&c), Some("f.txt"), Some("f.txt")),
            ],
            Whitespace::Keep,
        )
        .unwrap();
        assert!(gaps[0].left.is_none(), "a added the file");
        assert_eq!(
            owners(gaps[0].right.as_ref().unwrap(), &[&a, &b, &c]),
            "000"
        );
        assert_eq!(
            owners(gaps[1].left.as_ref().unwrap(), &[&a, &b, &c]),
            "010",
            "at c's parent, b"
        );
        assert_eq!(
            owners(gaps[1].right.as_ref().unwrap(), &[&a, &b, &c]),
            "012"
        );

        let stray = diff_blame(
            &repo,
            &commits(&[&c]),
            &[section(Some(&a), None, Some("f.txt"))],
            Whitespace::Keep,
        );
        assert!(
            stray.is_err(),
            "a section's commit must be one of the selection"
        );
        let many: Vec<SectionFile> = (0..=MAX_SECTIONS).map(|_| file()).collect();
        assert!(diff_blame(&repo, &commits(&[&c]), &many, Whitespace::Keep).is_err());
    }

    #[test]
    fn blames_a_branch_from_its_merge_base_and_a_rename_under_its_old_name() {
        let sb = Sandbox::new();
        let repo = sb.repo("r");
        let a = sb.commit_at(
            &repo,
            &[("old.txt", "x\ny\n")],
            "a",
            (1_700_000_100, "+0000"),
            Some(OLGA),
        );
        git_ok(&repo, &["switch", "-q", "-c", "feature"]);
        git_ok(&repo, &["mv", "old.txt", "new.txt"]);
        let b = sb.commit_at(
            &repo,
            &[("new.txt", "x\ny\nz\n")],
            "b",
            (1_700_000_200, "+0000"),
            Some(IVAN),
        );
        git_ok(&repo, &["switch", "-q", "main"]);
        // main changes the file after the fork; the comparison must not see it.
        let m = sb.commit_at(
            &repo,
            &[("old.txt", "X\ny\n")],
            "m",
            (1_700_000_300, "+0000"),
            Some(IVAN),
        );
        let spec = DiffSpec::Compare {
            base: "refs/heads/main".into(),
            head: "refs/heads/feature".into(),
        };
        let sides = diff_blame(
            &repo,
            &spec,
            &[section(None, Some("old.txt"), Some("new.txt"))],
            Whitespace::Keep,
        )
        .unwrap();
        let left = sides[0].left.as_ref().unwrap();
        let right = sides[0].right.as_ref().unwrap();
        assert_eq!(
            owners(left, &[&a, &b, &m]),
            "00",
            "at the merge-base, not main's tip"
        );
        assert_eq!(owners(right, &[&a, &b, &m]), "001");
        let olga = &right.commits[right.runs[0].2 as usize];
        assert_eq!(
            olga.path, "old.txt",
            "the path in the commit that wrote the lines"
        );

        // All differences: the left side is main as it is now, the right the branch.
        let between = DiffSpec::Between {
            from: "refs/heads/main".into(),
            to: "refs/heads/feature".into(),
        };
        let sides = diff_blame(
            &repo,
            &between,
            &[section(None, Some("old.txt"), Some("new.txt"))],
            Whitespace::Keep,
        )
        .unwrap();
        let left = sides[0].left.as_ref().unwrap();
        assert_eq!(owners(left, &[&a, &b, &m]), "20", "main's tip, its X");
        assert_eq!(
            owners(sides[0].right.as_ref().unwrap(), &[&a, &b, &m]),
            "001"
        );
        let missing = DiffSpec::Between {
            from: "refs/heads/nowhere".into(),
            to: "refs/heads/feature".into(),
        };
        let file = [section(None, Some("old.txt"), Some("new.txt"))];
        assert!(diff_blame(&repo, &missing, &file, Whitespace::Keep).is_err());
    }

    #[test]
    fn ignores_whitespace_when_the_viewer_does_and_keeps_what_it_read() {
        let sb = Sandbox::new();
        let repo = sb.repo("r");
        let a = sb.commit_at(
            &repo,
            &[("f.py", "def f():\n  return 1\n")],
            "a",
            (1_700_000_100, "+0000"),
            Some(OLGA),
        );
        let b = sb.commit_at(
            &repo,
            &[("f.py", "def f():\n    return 1\n")],
            "b",
            (1_700_000_200, "+0000"),
            Some(IVAN),
        );
        let file = [section(None, Some("f.py"), Some("f.py"))];
        let kept = diff_blame(&repo, &commits(&[&b]), &file, Whitespace::Keep).unwrap();
        assert_eq!(owners(kept[0].right.as_ref().unwrap(), &[&a, &b]), "01");
        let ignored = diff_blame(&repo, &commits(&[&b]), &file, Whitespace::Ignore).unwrap();
        assert_eq!(
            owners(ignored[0].right.as_ref().unwrap(), &[&a, &b]),
            "00",
            "the reindent is not Ivan's"
        );

        let first = at(&repo, &b, "f.py", true).unwrap();
        let again = at(&repo, &b, "f.py", true).unwrap();
        assert!(Arc::ptr_eq(&first, &again), "read once");
        assert!(
            at(&repo, "HEAD", "f.py", false).is_err(),
            "only a commit id"
        );
    }

    #[test]
    fn names_each_sides_commit_and_whether_origin_has_it() {
        let sb = Sandbox::new();
        let repo = sb.repo("r");
        let origin = sb.bare("origin.git");
        git_ok(
            &repo,
            &["remote", "add", "origin", origin.to_str().unwrap()],
        );
        let a = sb.commit(&repo, "f.txt", "a");
        let b = sb.commit(&repo, "f.txt", "b");
        git_ok(&repo, &["push", "-q", "origin", "main"]);
        git_ok(&repo, &["fetch", "-q", "origin"]);
        let c = sb.commit(&repo, "f.txt", "c");
        let file = [section(None, Some("f.txt"), Some("f.txt"))];

        let one = diff_sides(&repo, &commits(&[&c]), &file).unwrap();
        assert_eq!(one, [(Some(b.clone()), Some(c.clone()))]);
        let chain = diff_sides(&repo, &commits(&[&c, &b]), &file).unwrap();
        assert_eq!(chain, [(Some(a.clone()), Some(c.clone()))]);
        let gaps = [
            section(Some(&c), Some("f.txt"), Some("f.txt")),
            section(Some(&a), Some("f.txt"), Some("f.txt")),
        ];
        let sides = diff_sides(&repo, &commits(&[&c, &a]), &gaps).unwrap();
        assert_eq!(sides[0], (Some(b.clone()), Some(c.clone())));
        assert_eq!(sides[1].1, Some(a.clone()));
        let between = DiffSpec::Between {
            from: a.clone(),
            to: "refs/heads/main".into(),
        };
        assert_eq!(
            diff_sides(&repo, &between, &file).unwrap(),
            [(Some(a.clone()), Some(c.clone()))]
        );
        let bad = DiffSpec::Between {
            from: "-p".into(),
            to: "refs/heads/main".into(),
        };
        assert!(diff_sides(&repo, &bad, &file).is_err());

        assert!(on_origin(&repo, &b).unwrap(), "pushed");
        assert!(on_origin(&repo, &a).unwrap(), "under a pushed commit");
        assert!(!on_origin(&repo, &c).unwrap(), "only local");
        assert!(on_origin(&repo, "--all").is_err());
    }
}
