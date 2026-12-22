//! A worktree's uncommitted changes against its HEAD, for the Changes tab: staged and unstaged
//! together, plus untracked files. Read only, and the index is never written:
//! - the list is `git status --porcelain=v2`, which refreshes the index only in memory when
//!   optional locks are off (`git.rs` sets `GIT_OPTIONAL_LOCKS=0`);
//! - a tracked file's diff is plumbing `git diff-index -p HEAD -- <path>`. Porcelain
//!   `git diff HEAD` would do, but it rewrites the index quietly after a file was only
//!   touched, optional locks or not (measured with git 2.56);
//! - an untracked file is `git diff --no-index -- /dev/null <path>`, which never reads the
//!   index, after a check that git lists the path as untracked;
//! - the right side's blame is `git blame -- <path>` of the file on disk.

use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::fs;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex, PoisonError};
use std::time::UNIX_EPOCH;

use serde::Serialize;

use crate::blame::{self, BlameCommit, FileBlame, SectionFile, SideBlame};
use crate::commit::FileChange;
use crate::diff::{self, FileDiff, Options, Patch, Whitespace};
use crate::discovery;
use crate::git::{GitError, git};
use crate::ops::plans;

/// Biggest untracked file whose text is shown, and whose lines are blamed as uncommitted.
pub const MAX_UNTRACKED: u64 = 2 * 1024 * 1024;

/// The note an untracked file's patch carries, after git's own.
pub const UNTRACKED: &str = "untracked: not added to git yet";

/// How a worktree stands, asked every 2 seconds while its Changes tab is in view.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct WorktreeStatus {
    /// Changes when anything the tab shows changes: the status, or a listed file's size or
    /// modified time.
    pub fingerprint: String,
    /// Files listed: changed, staged or not, and untracked.
    pub files: usize,
    /// The checked-out branch, None when HEAD is detached.
    pub branch: Option<String>,
    /// HEAD, None before the first commit.
    pub head: Option<String>,
    /// origin's trunk (dev, main or master) and HEAD's distance from it.
    pub trunk: Option<String>,
    pub ahead: Option<u32>,
    pub behind: Option<u32>,
    /// The newest modified time among the listed files that exist, in ms since the epoch.
    pub newest: Option<i64>,
}

/// What `git status --porcelain=v2 --branch` says.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Listed {
    pub head: Option<String>,
    pub branch: Option<String>,
    pub files: Vec<FileChange>,
}

fn refused(message: String) -> GitError {
    GitError::Output {
        command: "refrail".into(),
        message,
    }
}

/// The folder of `worktree` when it is one of the repo's worktrees (`git worktree list`).
pub fn dir(repo: &Path, worktree: &str) -> Result<PathBuf, GitError> {
    if worktree.is_empty() || worktree.contains(['\0', '\n']) {
        return Err(refused(format!("not a worktree: {worktree:?}")));
    }
    let listed = git(["worktree", "list", "--porcelain"]).cwd(repo).text()?;
    let wanted = discovery::normalize(Path::new(worktree));
    discovery::parse_worktree_list(&listed)
        .into_iter()
        .filter(|e| !e.bare && !e.prunable)
        .map(|e| discovery::normalize(Path::new(&e.path)))
        .find(|p| *p == wanted)
        .ok_or_else(|| refused(format!("not a worktree of this repo: {worktree}")))
}

/// Reads `git status --porcelain=v2 -z`: the branch headers, then one entry per changed or
/// untracked file, each as HEAD to the working tree.
pub fn parse_status(text: &str) -> Listed {
    let mut listed = Listed::default();
    let mut tokens = text.split('\0');
    while let Some(token) = tokens.next() {
        if let Some(oid) = token.strip_prefix("# branch.oid ") {
            listed.head = (oid != "(initial)").then(|| oid.to_string());
        } else if let Some(name) = token.strip_prefix("# branch.head ") {
            listed.branch = (name != "(detached)").then(|| name.to_string());
        } else if let Some(rest) = token.strip_prefix("1 ") {
            // XY sub mH mI mW hH hI path
            let fields: Vec<&str> = rest.splitn(8, ' ').collect();
            let [xy, .., path] = fields.as_slice() else {
                continue;
            };
            let mut xy = xy.chars();
            let (x, y) = (xy.next().unwrap_or('.'), xy.next().unwrap_or('.'));
            let status = match (x, y) {
                // Added, then removed from the working tree: nothing against HEAD.
                ('A', 'D') => continue,
                ('A', _) => 'A',
                ('D', _) | (_, 'D') => 'D',
                ('T', _) | (_, 'T') => 'T',
                _ => 'M',
            };
            listed.files.push(FileChange {
                path: path.to_string(),
                old_path: None,
                status,
                ..Default::default()
            });
        } else if let Some(rest) = token.strip_prefix("2 ") {
            // XY sub mH mI mW hH hI Xscore path, then the original path as its own token.
            let fields: Vec<&str> = rest.splitn(9, ' ').collect();
            let original = tokens.next().unwrap_or_default().to_string();
            let [xy, .., score, path] = fields.as_slice() else {
                continue;
            };
            if xy.ends_with('D') {
                // Renamed in the index, then deleted: the old file is gone.
                listed.files.push(FileChange {
                    path: original,
                    old_path: None,
                    status: 'D',
                    ..Default::default()
                });
                continue;
            }
            listed.files.push(FileChange {
                path: path.to_string(),
                old_path: Some(original),
                status: if score.starts_with('C') { 'C' } else { 'R' },
                ..Default::default()
            });
        } else if let Some(rest) = token.strip_prefix("u ") {
            // An unmerged file: XY sub m1 m2 m3 mW h1 h2 h3 path.
            if let Some(path) = rest.splitn(10, ' ').nth(9) {
                listed.files.push(FileChange {
                    path: path.to_string(),
                    old_path: None,
                    status: 'M',
                    ..Default::default()
                });
            }
        } else if let Some(path) = token.strip_prefix("? ") {
            listed.files.push(FileChange {
                path: path.to_string(),
                old_path: None,
                status: '?',
                ..Default::default()
            });
        }
    }
    listed.files.sort_by(|a, b| a.path.cmp(&b.path));
    listed
}

/// The status as git prints it, and as read.
fn read_status(dir: &Path) -> Result<(Vec<u8>, Listed), GitError> {
    let out = git([
        "status",
        "--porcelain=v2",
        "-z",
        "--branch",
        "--untracked-files=all",
    ])
    .cwd(dir)
    .run()?;
    let listed = parse_status(&String::from_utf8_lossy(&out));
    Ok((out, listed))
}

/// The files the Changes tab lists: changed against HEAD, staged or not, and untracked.
pub fn files(repo: &Path, worktree: &str) -> Result<Vec<FileChange>, GitError> {
    let dir = dir(repo, worktree)?;
    let mut files = read_status(&dir)?.1.files;
    for file in &mut files {
        file.version = Some(disk_version(&dir.join(&file.path)));
    }
    Ok(files)
}

/// What a worktree file is now, for a "Viewed" tick: its size and modified time (ms), or
/// "deleted". A file rewritten with the same bytes counts as changed.
pub(crate) fn disk_version(path: &Path) -> String {
    match fs::metadata(path) {
        Ok(meta) => {
            let ms = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_millis());
            format!("{}:{ms}", meta.len())
        }
        Err(_) => "deleted".into(),
    }
}

/// (trunk oid, HEAD) -> (ahead, behind): HEAD moves far less often than the tab asks.
type Distances = HashMap<(String, String), (u32, u32)>;

static DISTANCES: LazyLock<Mutex<Distances>> = LazyLock::new(|| Mutex::new(HashMap::new()));

/// HEAD's commits not on the trunk, and the trunk's not on HEAD.
fn distance(dir: &Path, trunk: &str, head: &str) -> Result<(u32, u32), GitError> {
    let key = (trunk.to_string(), head.to_string());
    if let Some(found) = DISTANCES
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(&key)
    {
        return Ok(*found);
    }
    let text = git([
        "rev-list",
        "--left-right",
        "--count",
        &format!("{trunk}...{head}"),
    ])
    .cwd(dir)
    .text()?;
    let mut counts = text
        .split_whitespace()
        .map(|n| n.parse::<u32>().unwrap_or(0));
    let behind = counts.next().unwrap_or(0);
    let ahead = counts.next().unwrap_or(0);
    let mut kept = DISTANCES.lock().unwrap_or_else(PoisonError::into_inner);
    if kept.len() > 256 {
        kept.clear();
    }
    kept.insert(key, (ahead, behind));
    Ok((ahead, behind))
}

/// How the worktree stands now: one `git status`, the size and time of each listed file, and
/// HEAD's distance from origin's trunk.
pub fn status(repo: &Path, worktree: &str) -> Result<WorktreeStatus, GitError> {
    let dir = dir(repo, worktree)?;
    let (raw, listed) = read_status(&dir)?;
    let mut hasher = DefaultHasher::new();
    raw.hash(&mut hasher);
    let mut newest: Option<i64> = None;
    for file in &listed.files {
        let Ok(meta) = fs::metadata(dir.join(&file.path)) else {
            continue;
        };
        let modified = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_millis() as i64);
        (meta.len(), modified).hash(&mut hasher);
        newest = newest.max(Some(modified));
    }
    let trunk = plans::trunk(repo)?;
    let (ahead, behind) = match (&trunk, &listed.head) {
        (Some((_, trunk)), Some(head)) => match distance(&dir, trunk, head) {
            Ok((a, b)) => (Some(a), Some(b)),
            Err(_) => (None, None),
        },
        _ => (None, None),
    };
    Ok(WorktreeStatus {
        fingerprint: format!("{:016x}", hasher.finish()),
        files: listed.files.len(),
        branch: listed.branch,
        head: listed.head,
        trunk: trunk.map(|(name, _)| name),
        ahead,
        behind,
        newest,
    })
}

/// A path as the status lists it: relative, inside the worktree.
fn check_path(path: &str) -> Result<(), GitError> {
    let bad = path.is_empty()
        || path.contains(['\0', '\n'])
        || Path::new(path).is_absolute()
        || path.starts_with(['/', '\\'])
        || path.split(['/', '\\']).any(|part| part == "..");
    if bad {
        return Err(refused(format!("not a path in the worktree: {path:?}")));
    }
    Ok(())
}

/// Whether git lists `path` as an untracked file of the worktree (ignored files are not).
fn untracked(dir: &Path, path: &str) -> Result<bool, GitError> {
    let out = git([
        "ls-files",
        "--others",
        "--exclude-standard",
        "-z",
        "--",
        &format!(":(literal){path}"),
    ])
    .cwd(dir)
    .text()?;
    Ok(out.split('\0').any(|p| p == path))
}

/// HEAD's commit, None before the first commit.
fn head(dir: &Path) -> Result<Option<String>, GitError> {
    let out = git(["rev-parse", "--verify", "--quiet", "HEAD^{commit}"])
        .cwd(dir)
        .output()?;
    let oid = String::from_utf8_lossy(&out.stdout).trim().to_string();
    Ok((out.status.success() && !oid.is_empty()).then_some(oid))
}

/// One file's diff against HEAD as it is on disk, read as the viewer asks.
pub fn file_diff(
    repo: &Path,
    worktree: &str,
    path: &str,
    old_path: Option<&str>,
    options: Options,
) -> Result<FileDiff, GitError> {
    let dir = dir(repo, worktree)?;
    check_path(path)?;
    if let Some(old) = old_path {
        check_path(old)?;
    }
    if untracked(&dir, path)? {
        return untracked_diff(&dir, path, options);
    }
    let base = match head(&dir)? {
        Some(oid) => oid,
        None => diff::empty_tree(&dir)?,
    };
    let mut paths = vec![path.to_string()];
    paths.extend(old_path.filter(|p| *p != path).map(String::from));
    let text = diff::diff_text(
        &dir,
        &["diff-index", "-p"],
        options,
        &[base.as_str()],
        &paths,
    )?;
    Ok(diff::whole(diff::parse_patches(&text)))
}

/// Lines added and removed against HEAD per listed file: tracked files from plumbing
/// `git diff-index --numstat HEAD` (which never writes the index), untracked ones counted on
/// disk as all added. A binary file, or an untracked one too big to show, has no count.
pub fn lines(repo: &Path, worktree: &str) -> Result<diff::LineCounts, GitError> {
    let dir = dir(repo, worktree)?;
    let base = match head(&dir)? {
        Some(oid) => oid,
        None => diff::empty_tree(&dir)?,
    };
    let out = git([
        "-c",
        "core.quotePath=false",
        "diff-index",
        "--no-color",
        "--no-ext-diff",
        "--no-textconv",
        "-M",
        "-z",
        "--numstat",
        "--end-of-options",
        base.as_str(),
    ])
    .cwd(&dir)
    .timeout(crate::git::SLOW)
    .run()?;
    let mut files = diff::add_up([diff::parse_numstat(&String::from_utf8_lossy(&out))]);
    for file in read_status(&dir)?.1.files {
        if file.status == '?' {
            let n = untracked_lines(&dir.join(&file.path));
            files.insert(file.path, n);
        }
    }
    Ok(diff::LineCounts {
        files,
        summed: false,
    })
}

/// An untracked file's lines, all added, as `git diff --no-index` counts them: None for a
/// binary file (a NUL byte in the first 8000, git's test) or one too big to show.
fn untracked_lines(path: &Path) -> Option<[u32; 2]> {
    let meta = fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > MAX_UNTRACKED {
        return None;
    }
    let bytes = fs::read(path).ok()?;
    if bytes[..bytes.len().min(8000)].contains(&0) {
        return None;
    }
    let newlines = bytes.iter().filter(|&&b| b == b'\n').count();
    let unended = usize::from(bytes.last().is_some_and(|&b| b != b'\n'));
    Some([u32::try_from(newlines + unended).unwrap_or(u32::MAX), 0])
}

/// An untracked file as added: git's patch of it against nothing, or a note when it is too
/// big to read.
fn untracked_diff(dir: &Path, path: &str, options: Options) -> Result<FileDiff, GitError> {
    let size = fs::metadata(dir.join(path))
        .map_err(|e| refused(format!("cannot read {path}: {e}")))?
        .len();
    if size > MAX_UNTRACKED {
        return Ok(diff::whole((
            vec![Patch {
                old_path: None,
                new_path: Some(path.to_string()),
                notes: vec![
                    UNTRACKED.to_string(),
                    format!("Too big to show ({:.1} MB)", size as f64 / 1_048_576.0),
                ],
                binary: false,
                hunks: Vec::new(),
            }],
            false,
        )));
    }
    let mut args = vec![
        "diff",
        "--no-index",
        "--no-color",
        "--no-ext-diff",
        "--no-textconv",
    ];
    match options.whitespace {
        Whitespace::Keep => {}
        Whitespace::Ignore => args.push("-w"),
        Whitespace::IgnoreLines => args.extend(["-w", "--ignore-blank-lines"]),
    }
    args.extend(["--", "/dev/null", path]);
    let out = git(args).cwd(dir).timeout(crate::git::SLOW).output()?;
    // 1 means the files differ, which they always do here.
    if !matches!(out.status.code(), Some(0 | 1)) {
        return Err(GitError::Failed {
            command: format!("git diff --no-index -- /dev/null {path}"),
            code: out.status.code(),
            stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        });
    }
    let (mut patches, truncated) = diff::parse_patches(&String::from_utf8_lossy(&out.stdout));
    for patch in &mut patches {
        patch.notes.insert(0, UNTRACKED.to_string());
    }
    Ok(diff::whole((patches, truncated)))
}

/// The commit blame gives lines that are not committed, as the viewer names it.
fn uncommitted(commit: &mut BlameCommit) {
    commit.author = "Not committed yet".into();
    commit.email.clear();
    commit.summary = "Not committed yet".into();
}

fn is_uncommitted(oid: &str) -> bool {
    !oid.is_empty() && oid.bytes().all(|b| b == b'0')
}

/// Who wrote each line of the file as it is on disk: committed lines by their commits, the
/// rest "Not committed yet". An untracked file is all uncommitted.
fn blame_on_disk(dir: &Path, path: &str, ignore_ws: bool) -> Result<FileBlame, GitError> {
    check_path(path)?;
    if untracked(dir, path)? {
        let meta = fs::metadata(dir.join(path)).ok();
        let size = meta.as_ref().map(|m| m.len()).unwrap_or(0);
        if size > MAX_UNTRACKED {
            return Ok(FileBlame::default());
        }
        let bytes =
            fs::read(dir.join(path)).map_err(|e| refused(format!("cannot read {path}: {e}")))?;
        let mut lines = bytes.split(|b| *b == b'\n').count() as u32;
        if bytes.ends_with(b"\n") || bytes.is_empty() {
            lines -= 1;
        }
        let mut commit = BlameCommit {
            oid: "0".repeat(40),
            path: path.to_string(),
            // The file's modified time, as git gives the lines it has not committed.
            time: meta
                .and_then(|m| m.modified().ok())
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_secs() as i64),
            ..Default::default()
        };
        uncommitted(&mut commit);
        return Ok(FileBlame {
            commits: vec![commit],
            runs: if lines > 0 {
                vec![(1, lines, 0)]
            } else {
                Vec::new()
            },
        });
    }
    let mut args = vec!["-c", "core.quotePath=false", "blame", "--incremental"];
    if ignore_ws {
        args.push("-w");
    }
    args.extend(["--", path]);
    let out = git(args).cwd(dir).timeout(crate::git::SLOW).run()?;
    let mut blame = blame::parse(&String::from_utf8_lossy(&out));
    for commit in &mut blame.commits {
        if is_uncommitted(&commit.oid) {
            uncommitted(commit);
        }
    }
    Ok(blame)
}

/// Both sides of the file's diff: the left at HEAD, the right as the file is on disk.
pub fn diff_blame(
    repo: &Path,
    worktree: &str,
    sections: &[SectionFile],
    whitespace: Whitespace,
) -> Result<Vec<SideBlame>, GitError> {
    let dir = dir(repo, worktree)?;
    let head = head(&dir)?;
    let ignore_ws = whitespace != Whitespace::Keep;
    sections
        .iter()
        .map(|section| {
            let path = |p: &Option<String>| p.clone().filter(|p| !p.is_empty());
            let left = match (&head, path(&section.old_path)) {
                (Some(oid), Some(old)) => Some(FileBlame::clone(
                    blame::at(&dir, oid, &old, ignore_ws)?.as_ref(),
                )),
                _ => None,
            };
            let right = match path(&section.new_path) {
                Some(new) => Some(blame_on_disk(&dir, &new, ignore_ws)?),
                None => None,
            };
            Ok(SideBlame { left, right })
        })
        .collect()
}

/// The commit each side is read at: HEAD on the left, nothing on the right (the disk).
pub fn diff_sides(
    repo: &Path,
    worktree: &str,
    sections: &[SectionFile],
) -> Result<Vec<crate::blame::Sides>, GitError> {
    let dir = dir(repo, worktree)?;
    let head = head(&dir)?;
    Ok(vec![(head, None); sections.len()])
}

/// A file of the worktree as it is on disk, for the picture viewer's right side: its bytes,
/// or its size when it is over `max`.
pub fn read_on_disk(
    repo: &Path,
    worktree: &str,
    path: &str,
    max: u64,
) -> Result<Result<Vec<u8>, u64>, GitError> {
    let dir = dir(repo, worktree)?;
    check_path(path)?;
    let full = dir.join(path);
    let size = fs::metadata(&full)
        .map_err(|e| refused(format!("cannot read {path}: {e}")))?
        .len();
    if size > max {
        return Ok(Err(size));
    }
    fs::read(&full)
        .map(Ok)
        .map_err(|e| refused(format!("cannot read {path}: {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{Sandbox, git_ok};

    #[test]
    fn reads_porcelain_v2() {
        let text = "# branch.oid 1111111111111111111111111111111111111111\0\
                    # branch.head feature\0\
                    1 M. N... 100644 100644 100644 aaaa bbbb a.txt\0\
                    1 .M N... 100644 100644 100644 aaaa aaaa b c.txt\0\
                    2 R. N... 100644 100644 100644 aaaa aaaa R100 new name.txt\0old name.txt\0\
                    1 .D N... 100644 100644 000000 aaaa aaaa d.txt\0\
                    1 AD N... 000000 100644 000000 0000 bbbb gone.txt\0\
                    ? new.txt\0";
        let listed = parse_status(text);
        assert_eq!(listed.branch.as_deref(), Some("feature"));
        assert_eq!(listed.head.as_deref(), Some("1".repeat(40).as_str()));
        let got: Vec<(&str, Option<&str>, char)> = listed
            .files
            .iter()
            .map(|f| (f.path.as_str(), f.old_path.as_deref(), f.status))
            .collect();
        assert_eq!(
            got,
            [
                ("a.txt", None, 'M'),
                ("b c.txt", None, 'M'),
                ("d.txt", None, 'D'),
                ("new name.txt", Some("old name.txt"), 'R'),
                ("new.txt", None, '?'),
            ]
        );
        let initial = parse_status("# branch.oid (initial)\0# branch.head (detached)\0");
        assert_eq!((initial.head, initial.branch), (None, None));
    }

    /// The index file of a worktree and whether a lock is left beside it.
    fn index_state(dir: &Path) -> (Vec<u8>, std::time::SystemTime, bool) {
        let index = PathBuf::from(
            git_ok(
                dir,
                &["rev-parse", "--path-format=absolute", "--git-path", "index"],
            )
            .trim(),
        );
        let lock = index.with_extension("lock");
        (
            fs::read(&index).unwrap(),
            fs::metadata(&index).unwrap().modified().unwrap(),
            lock.exists(),
        )
    }

    /// A repo pushed to a bare origin, and a worktree on `feature` one commit ahead of it,
    /// with a staged change, an unstaged one, a staged rename, a deletion, an untracked file,
    /// an ignored one and a file only touched.
    fn changed_worktree(sb: &Sandbox) -> (PathBuf, PathBuf) {
        let origin = sb.bare("origin.git");
        let repo = sb.repo("repo");
        for (name, text) in [
            ("a.txt", "one\ntwo\n"),
            ("b.txt", "alpha\nbeta\n"),
            ("c.txt", "kept\nwhole\n"),
            ("d.txt", "going\n"),
            (".gitignore", "*.log\n"),
        ] {
            fs::write(repo.join(name), text).unwrap();
        }
        git_ok(&repo, &["add", "-A"]);
        sb.git_timed(&repo, &["commit", "-q", "-m", "files"]);
        git_ok(
            &repo,
            &["remote", "add", "origin", origin.to_str().unwrap()],
        );
        git_ok(&repo, &["push", "-q", "-u", "origin", "main"]);
        let wt = sb.path().join("wt");
        git_ok(
            &repo,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "feature",
                wt.to_str().unwrap(),
            ],
        );
        sb.commit(&wt, "e.txt", "feat: e");

        fs::write(wt.join("a.txt"), "one\nTWO\n").unwrap();
        git_ok(&wt, &["add", "a.txt"]);
        fs::write(wt.join("b.txt"), "alpha\nBETA\n").unwrap();
        git_ok(&wt, &["mv", "c.txt", "c2.txt"]);
        fs::remove_file(wt.join("d.txt")).unwrap();
        fs::write(wt.join("new.txt"), "fresh\nlines\n").unwrap();
        fs::write(wt.join("debug.log"), "noise\n").unwrap();
        // Same content, newer time: git sees it stat-dirty, and a refresh would rewrite the
        // index for it.
        let readme = fs::read(wt.join("README.md")).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(1100));
        fs::write(wt.join("README.md"), readme).unwrap();
        (repo, wt)
    }

    #[test]
    fn lists_diffs_and_blames_without_touching_the_index() {
        let sb = Sandbox::new();
        let (repo, wt) = changed_worktree(&sb);
        let worktree = wt.to_string_lossy().into_owned();
        let before = index_state(&wt);

        let listed = files(&repo, &worktree).unwrap();
        let got: Vec<(&str, Option<&str>, char)> = listed
            .iter()
            .map(|f| (f.path.as_str(), f.old_path.as_deref(), f.status))
            .collect();
        assert_eq!(
            got,
            [
                ("a.txt", None, 'M'),
                ("b.txt", None, 'M'),
                ("c2.txt", Some("c.txt"), 'R'),
                ("d.txt", None, 'D'),
                ("new.txt", None, '?'),
            ],
            "the ignored and the only touched files are left out"
        );
        // Each with what it is on disk, for a "Viewed" tick.
        for f in &listed {
            let on_disk = disk_version(&wt.join(&f.path));
            assert_eq!(f.version.as_deref(), Some(on_disk.as_str()), "{}", f.path);
        }
        assert_eq!(listed[3].version.as_deref(), Some("deleted"));
        assert!(
            listed[0].version.as_deref().unwrap().starts_with("8:"),
            "one\nTWO\n is 8 bytes"
        );

        let diff_of = |path: &str, old: Option<&str>| {
            let d = file_diff(&repo, &worktree, path, old, Options::default()).unwrap();
            d.sections[0].patches.clone()
        };
        let changed = |patches: &[Patch]| -> Vec<String> {
            patches
                .iter()
                .flat_map(|p| &p.hunks)
                .flat_map(|h| &h.lines)
                .filter(|l| l.kind != ' ')
                .map(|l| format!("{}{}", l.kind, l.text.trim_end_matches('\r')))
                .collect()
        };
        assert_eq!(changed(&diff_of("a.txt", None)), ["-two", "+TWO"], "staged");
        assert_eq!(
            changed(&diff_of("b.txt", None)),
            ["-beta", "+BETA"],
            "unstaged"
        );
        let renamed = diff_of("c2.txt", Some("c.txt"));
        assert_eq!(renamed.len(), 1);
        assert_eq!(
            (
                renamed[0].old_path.as_deref(),
                renamed[0].new_path.as_deref()
            ),
            (Some("c.txt"), Some("c2.txt"))
        );
        assert!(renamed[0].hunks.is_empty(), "a pure rename");
        let deleted = diff_of("d.txt", None);
        assert_eq!(deleted[0].new_path, None);
        assert_eq!(changed(&deleted), ["-going"]);
        let new = diff_of("new.txt", None);
        assert_eq!(new[0].notes[0], UNTRACKED);
        assert_eq!(new[0].new_path.as_deref(), Some("new.txt"));
        assert_eq!(changed(&new), ["+fresh", "+lines"]);
        // The only touched file has no diff at all.
        assert!(diff_of("README.md", None).is_empty());

        let sides = |new: &str, old: &str| {
            diff_blame(
                &repo,
                &worktree,
                &[SectionFile {
                    oid: None,
                    old_path: Some(old.into()),
                    new_path: Some(new.into()),
                }],
                Whitespace::Keep,
            )
            .unwrap()
            .remove(0)
        };
        let b = sides("b.txt", "b.txt");
        let right = b.right.unwrap();
        let who = |blame: &FileBlame, line: u32| {
            let (_, _, c) = blame
                .runs
                .iter()
                .find(|(at, n, _)| (*at..at + n).contains(&line))
                .unwrap();
            blame.commits[*c as usize].author.clone()
        };
        assert_eq!(who(&right, 1), "Test");
        assert_eq!(who(&right, 2), "Not committed yet");
        let left = b.left.unwrap();
        assert_eq!(who(&left, 2), "Test");
        let n = sides("new.txt", "");
        assert!(n.left.is_none());
        let n = n.right.unwrap();
        assert_eq!(n.runs, [(1, 2, 0)]);
        // Dated like the uncommitted lines git blames: by the file's modified time.
        assert!(n.commits[0].time.is_some_and(|t| t > 1_700_000_000));
        let (head_side, disk_side) = diff_sides(
            &repo,
            &worktree,
            &[SectionFile {
                oid: None,
                old_path: None,
                new_path: None,
            }],
        )
        .unwrap()[0]
            .clone();
        assert!(head_side.is_some() && disk_side.is_none());

        let st = status(&repo, &worktree).unwrap();
        assert_eq!(st.files, 5);
        assert_eq!(st.branch.as_deref(), Some("feature"));
        assert_eq!(st.trunk.as_deref(), Some("main"));
        assert_eq!((st.ahead, st.behind), (Some(1), Some(0)));
        assert!(st.newest.is_some());

        // Line counts for the tree: the touched README has none, the untracked file is all
        // added, and the rename carries its (unchanged) lines.
        let counted = lines(&repo, &worktree).unwrap();
        let got: Vec<(&str, Option<[u32; 2]>)> = counted
            .files
            .iter()
            .map(|(p, n)| (p.as_str(), *n))
            .collect();
        assert_eq!(
            got,
            [
                ("a.txt", Some([1, 1])),
                ("b.txt", Some([1, 1])),
                ("c2.txt", Some([0, 0])),
                ("d.txt", Some([0, 1])),
                ("new.txt", Some([2, 0])),
            ]
        );
        assert_eq!(untracked_lines(&wt.join("new.txt")), Some([2, 0]));
        fs::write(wt.join("bin.dat"), b"a\0b\n").unwrap();
        fs::write(wt.join("open.txt"), "no end").unwrap();
        assert_eq!(untracked_lines(&wt.join("bin.dat")), None);
        assert_eq!(untracked_lines(&wt.join("open.txt")), Some([1, 0]));
        fs::remove_file(wt.join("bin.dat")).unwrap();
        fs::remove_file(wt.join("open.txt")).unwrap();

        let after = index_state(&wt);
        assert!(before.0 == after.0, "the index bytes changed");
        assert_eq!(before.1, after.1, "the index was rewritten");
        assert!(!after.2, "an index.lock was left");

        // Why plumbing: porcelain `git diff HEAD` rewrites the index for the touched file,
        // although git.rs turns optional locks off.
        git(["diff", "HEAD", "--stat"]).cwd(&wt).run().unwrap();
        assert!(
            index_state(&wt).0 != after.0,
            "git diff HEAD left the index alone; the plumbing may no longer be needed"
        );
    }

    #[test]
    fn the_fingerprint_follows_the_files() {
        let sb = Sandbox::new();
        let (repo, wt) = changed_worktree(&sb);
        let worktree = wt.to_string_lossy().into_owned();
        let first = status(&repo, &worktree).unwrap().fingerprint;
        assert_eq!(status(&repo, &worktree).unwrap().fingerprint, first);
        // Still "modified", with other content.
        fs::write(wt.join("b.txt"), "alpha\nBETA\ngamma\n").unwrap();
        let second = status(&repo, &worktree).unwrap().fingerprint;
        assert_ne!(second, first);
        fs::write(wt.join("other.txt"), "x\n").unwrap();
        assert_ne!(status(&repo, &worktree).unwrap().fingerprint, second);
    }

    #[test]
    fn refuses_other_folders_and_paths_outside() {
        let sb = Sandbox::new();
        let (repo, wt) = changed_worktree(&sb);
        let worktree = wt.to_string_lossy().into_owned();
        let elsewhere = sb.dir("elsewhere").to_string_lossy().into_owned();
        assert!(files(&repo, &elsewhere).is_err());
        assert!(files(&repo, "").is_err());
        // The main checkout is a worktree too.
        assert!(files(&repo, &repo.to_string_lossy()).is_ok());
        fs::write(sb.path().join("secret.txt"), "no\n").unwrap();
        for bad in ["../secret.txt", "..\\secret.txt", "/etc/passwd", "a\0b"] {
            assert!(
                file_diff(&repo, &worktree, bad, None, Options::default()).is_err(),
                "{bad}"
            );
        }
        assert!(read_on_disk(&repo, &worktree, "../secret.txt", 1000).is_err());
        assert_eq!(
            read_on_disk(&repo, &worktree, "new.txt", 1000).unwrap(),
            Ok(b"fresh\nlines\n".to_vec())
        );
        assert_eq!(
            read_on_disk(&repo, &worktree, "new.txt", 3).unwrap(),
            Err(12)
        );
    }
}
