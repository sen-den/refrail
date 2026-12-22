//! Unified diffs for the Diff tabs. Read only: `git show`, `git log --no-walk`, `git diff`,
//! `git hash-object` without `-w`.
//!
//! Three kinds, as PLAN.md asks:
//! - one commit: the commit against its first parent (a root commit against nothing);
//! - several commits: when they form one first-parent chain, a single diff from the oldest one's
//!   parent to the newest (`git diff A^ B`); otherwise each commit's own changes to the file, oldest
//!   first, one section per commit;
//! - a branch against a base from their merge-base (`git diff base...branch`);
//! - any two commits or refs as their trees are (`git diff from to`).
//!
//! External diff tools and textconv filters are switched off: a background diff must never start
//! another program.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

use crate::commit::{self, FileChange};
use crate::git::{GitError, git};
use crate::refs::check_oid;
use std::path::Path;

/// Lines of patch text shown at most per file; the rest is cut and marked.
pub const MAX_LINES: usize = 50_000;

/// What a Diff tab compares.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum DiffSpec {
    /// Commits as the log lists them, newest first.
    Commits { oids: Vec<String> },
    /// `base...head`: the head's changes since it left the base.
    Compare { base: String, head: String },
    /// `from to`: every difference between the two trees, whatever their history.
    Between { from: String, to: String },
    /// A worktree's uncommitted changes against its HEAD, untracked files included. `path`
    /// must be one of the repo's worktrees (see `worktree.rs`).
    Worktree { path: String },
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct FileDiff {
    pub sections: Vec<Section>,
    /// The selection is one first-parent chain diffed as a whole (or a single commit).
    pub combined: bool,
    /// More than [`MAX_LINES`] lines; the rest was left out.
    pub truncated: bool,
}

/// One diff: the whole change, or one commit's part of a non-contiguous selection.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Section {
    /// The commit this section belongs to, for a non-contiguous selection.
    pub oid: Option<String>,
    pub subject: Option<String>,
    pub patches: Vec<Patch>,
}

/// One file's part of a patch. A rename git did not detect shows as two patches.
#[derive(Debug, Clone, Default, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Patch {
    pub old_path: Option<String>,
    pub new_path: Option<String>,
    /// Lines between `diff --git` and the first hunk that say what happened: `new file mode
    /// 100644`, `rename from x`, `similarity index 92%`.
    pub notes: Vec<String>,
    pub binary: bool,
    pub hunks: Vec<Hunk>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Hunk {
    /// The `@@ -a,b +c,d @@ context` line.
    pub header: String,
    pub lines: Vec<DiffLine>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DiffLine {
    /// `' '` context, `'+'` added, `'-'` removed, `'\\'` "No newline at end of file".
    pub kind: char,
    pub old: Option<u32>,
    pub new: Option<u32>,
    pub text: String,
}

/// Options every diff here runs with.
const DIFF_OPTIONS: [&str; 4] = ["--no-color", "--no-ext-diff", "--no-textconv", "-M"];

/// How a file's diff is read: the viewer's choices.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Options {
    /// The whole file as context, rather than three lines around each change.
    #[serde(default)]
    pub whole: bool,
    #[serde(default)]
    pub whitespace: Whitespace,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Whitespace {
    #[default]
    Keep,
    /// `-w`: a line whose only change is whitespace is unchanged.
    Ignore,
    /// `-w --ignore-blank-lines`: added or removed blank lines are unchanged too.
    IgnoreLines,
}

/// Context larger than any file the viewer draws (a patch is cut at [`MAX_LINES`]), so the one
/// hunk holds the whole file.
const WHOLE_FILE: &str = "--unified=1000000";

impl Options {
    fn args(self) -> Vec<&'static str> {
        let mut args = Vec::new();
        if self.whole {
            args.push(WHOLE_FILE);
        }
        match self.whitespace {
            Whitespace::Keep => {}
            Whitespace::Ignore => args.push("-w"),
            Whitespace::IgnoreLines => args.extend(["-w", "--ignore-blank-lines"]),
        }
        args
    }
}

pub(crate) fn check_ref(name: &str) -> Result<(), GitError> {
    let is_oid = (4..=64).contains(&name.len()) && name.bytes().all(|b| b.is_ascii_hexdigit());
    let is_ref = name.starts_with("refs/")
        && !name.contains("..")
        && !name.bytes().any(|b| b.is_ascii_control() || b == b' ');
    if is_oid || is_ref {
        Ok(())
    } else {
        Err(GitError::Output {
            command: "refrail".into(),
            message: format!("not a ref or commit id: {name:?}"),
        })
    }
}

pub(crate) fn check_spec(spec: &DiffSpec) -> Result<(), GitError> {
    match spec {
        DiffSpec::Commits { oids } => {
            if oids.is_empty() || oids.len() > commit::MAX_COMMITS {
                return Err(GitError::Output {
                    command: "refrail".into(),
                    message: format!("diff 1 to {} commits", commit::MAX_COMMITS),
                });
            }
            oids.iter().try_for_each(|o| check_oid(o))
        }
        DiffSpec::Compare { base, head } => {
            check_ref(base)?;
            check_ref(head)
        }
        DiffSpec::Between { from, to } => {
            check_ref(from)?;
            check_ref(to)
        }
        // Checked against the repo's worktrees where it is read.
        DiffSpec::Worktree { path } => {
            if path.is_empty() || path.contains(['\0', '\n']) {
                return Err(GitError::Output {
                    command: "refrail".into(),
                    message: format!("not a worktree: {path:?}"),
                });
            }
            Ok(())
        }
    }
}

/// The files a spec changes.
pub fn files(repo: &Path, spec: &DiffSpec) -> Result<Vec<FileChange>, GitError> {
    check_spec(spec)?;
    match spec {
        DiffSpec::Commits { oids } => commit::changed_files(repo, oids),
        DiffSpec::Compare { base, head } => tree_files(repo, &[&format!("{base}...{head}")]),
        DiffSpec::Between { from, to } => tree_files(repo, &[from, to]),
        DiffSpec::Worktree { path } => crate::worktree::files(repo, path),
    }
}

/// The files `git diff <revs>` changes, by path, each with its blob id.
fn tree_files(repo: &Path, revs: &[&str]) -> Result<Vec<FileChange>, GitError> {
    let mut args = vec![
        "-c",
        "core.quotePath=false",
        "diff",
        "--no-color",
        "--no-ext-diff",
        "-M",
        "-z",
        "--raw",
        "--no-abbrev",
        "--end-of-options",
    ];
    args.extend(revs);
    let out = git(args).cwd(repo).run()?;
    let mut files = commit::parse_change_tokens(&String::from_utf8_lossy(&out));
    files.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(files)
}

/// The diff of one file (and its old name, for a rename) under a spec, read as the viewer asks.
pub fn file_diff(
    repo: &Path,
    spec: &DiffSpec,
    path: &str,
    old_path: Option<&str>,
    options: Options,
) -> Result<FileDiff, GitError> {
    check_spec(spec)?;
    let mut paths = vec![path.to_string()];
    paths.extend(old_path.filter(|p| *p != path).map(String::from));
    match spec {
        DiffSpec::Worktree { path: worktree } => {
            crate::worktree::file_diff(repo, worktree, path, old_path, options)
        }
        DiffSpec::Compare { base, head } => {
            let range = format!("{base}...{head}");
            let text = diff_text(repo, &["diff"], options, &[range.as_str()], &paths)?;
            Ok(whole(parse_patches(&text)))
        }
        DiffSpec::Between { from, to } => {
            let text = diff_text(repo, &["diff"], options, &[from, to], &paths)?;
            Ok(whole(parse_patches(&text)))
        }
        DiffSpec::Commits { oids } if oids.len() == 1 => {
            let text = diff_text(
                repo,
                &["show", "--format=", "--diff-merges=first-parent"],
                options,
                &[oids[0].as_str()],
                &paths,
            )?;
            Ok(whole(parse_patches(&text)))
        }
        DiffSpec::Commits { oids } => {
            let details = commit::details(repo, oids)?;
            if is_chain(&details, oids) {
                let base = chain_base(repo, &details)?;
                let text = diff_text(
                    repo,
                    &["diff"],
                    options,
                    &[base.as_str(), details[0].oid.as_str()],
                    &paths,
                )?;
                return Ok(whole(parse_patches(&text)));
            }
            // Oldest first; --no-walk with a path keeps only the commits that touch it.
            let mut revs: Vec<&str> = details.iter().rev().map(|d| d.oid.as_str()).collect();
            revs.dedup();
            let text = diff_text(
                repo,
                &[
                    "-c",
                    "log.showSignature=false",
                    "log",
                    "--no-walk=unsorted",
                    "--format=%x01%H%x00%s",
                    "--diff-merges=first-parent",
                    "-p",
                ],
                options,
                &revs,
                &paths,
            )?;
            Ok(per_commit(&text))
        }
    }
}

pub(crate) fn whole((patches, truncated): (Vec<Patch>, bool)) -> FileDiff {
    FileDiff {
        sections: vec![Section {
            oid: None,
            subject: None,
            patches,
        }],
        combined: true,
        truncated,
    }
}

/// Runs a diff-printing command with the shared options and the viewer's, revisions after
/// `--end-of-options`, and paths after `--`.
pub(crate) fn diff_text(
    repo: &Path,
    command: &[&str],
    options: Options,
    revs: &[&str],
    paths: &[String],
) -> Result<String, GitError> {
    let mut args: Vec<&str> = command.to_vec();
    args.extend(DIFF_OPTIONS);
    args.extend(options.args());
    args.push("--end-of-options");
    args.extend(revs);
    args.push("--");
    args.extend(paths.iter().map(String::as_str));
    let out = git(args).cwd(repo).timeout(crate::git::SLOW).run()?;
    Ok(String::from_utf8_lossy(&out).into_owned())
}

/// Whether commits (newest first, as `details` read them) are one first-parent chain: each
/// commit's first parent is the next one, so together they read as one change.
fn is_chain(details: &[commit::CommitDetails], oids: &[String]) -> bool {
    !details.is_empty()
        && details.len() == oids.len()
        && details
            .windows(2)
            .all(|w| w[0].parents.first() == Some(&w[1].oid))
}

/// What a chain is diffed from: the oldest commit's first parent, or the empty tree for a root.
fn chain_base(repo: &Path, details: &[commit::CommitDetails]) -> Result<String, GitError> {
    match details.last().and_then(|oldest| oldest.parents.first()) {
        Some(parent) => Ok(parent.clone()),
        None => empty_tree(repo),
    }
}

/// Lines added and removed by commits, per file, counted the way their Diff tab shows them.
#[derive(Debug, Clone, Default, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct LineCounts {
    /// By path (the new one, for a rename): `[added, removed]`, or None for a binary file.
    pub files: BTreeMap<String, Option<[u32; 2]>>,
    /// The commits are not one chain, so each commit's own changes were added up.
    pub summed: bool,
}

/// `git --numstat` of commits (newest first): one commit against its first parent; a
/// first-parent chain as one diff from the oldest one's parent to the newest, as the Diff tab
/// shows it; any other pick as each commit's own changes, added up oldest first and following
/// renames.
pub fn commit_lines(repo: &Path, oids: &[String]) -> Result<LineCounts, GitError> {
    check_spec(&DiffSpec::Commits {
        oids: oids.to_vec(),
    })?;
    if oids.len() > 1 {
        let details = commit::details(repo, oids)?;
        if is_chain(&details, oids) {
            let base = chain_base(repo, &details)?;
            let mut args = vec!["-c", "core.quotePath=false", "diff"];
            args.extend(DIFF_OPTIONS);
            args.extend([
                "-z",
                "--numstat",
                "--end-of-options",
                base.as_str(),
                details[0].oid.as_str(),
            ]);
            let out = git(args).cwd(repo).timeout(crate::git::SLOW).run()?;
            return Ok(LineCounts {
                files: add_up([parse_numstat(&String::from_utf8_lossy(&out))]),
                summed: false,
            });
        }
    }
    let mut args = vec![
        "-c",
        "core.quotePath=false",
        "-c",
        "log.showSignature=false",
        "log",
        "--no-walk=unsorted",
        "--diff-merges=first-parent",
        "--format=%x01%H",
    ];
    args.extend(DIFF_OPTIONS);
    args.extend(["-z", "--numstat", "--end-of-options"]);
    args.extend(oids.iter().map(String::as_str));
    let out = git(args).cwd(repo).timeout(crate::git::SLOW).run()?;
    let text = String::from_utf8_lossy(&out);
    // Printed newest first, as given; added up oldest first so a rename carries the lines before it.
    let per_commit: Vec<_> = text
        .split('\x01')
        .filter(|r| !r.trim().is_empty())
        .map(|record| parse_numstat(record.split_once('\0').map_or("", |(_, rest)| rest)))
        .collect();
    Ok(LineCounts {
        files: add_up(per_commit.into_iter().rev()),
        summed: oids.len() > 1,
    })
}

/// Lines added and removed under any spec, per file, counted the way its Diff tab shows them.
pub fn lines(repo: &Path, spec: &DiffSpec) -> Result<LineCounts, GitError> {
    check_spec(spec)?;
    let revs: Vec<String> = match spec {
        DiffSpec::Commits { oids } => return commit_lines(repo, oids),
        DiffSpec::Worktree { path } => return crate::worktree::lines(repo, path),
        DiffSpec::Compare { base, head } => vec![format!("{base}...{head}")],
        DiffSpec::Between { from, to } => vec![from.clone(), to.clone()],
    };
    let mut args = vec!["-c", "core.quotePath=false", "diff"];
    args.extend(DIFF_OPTIONS);
    args.extend(["-z", "--numstat", "--end-of-options"]);
    args.extend(revs.iter().map(String::as_str));
    let out = git(args).cwd(repo).timeout(crate::git::SLOW).run()?;
    Ok(LineCounts {
        files: add_up([parse_numstat(&String::from_utf8_lossy(&out))]),
        summed: false,
    })
}

/// One `--numstat` entry: `[added, removed]` (None for a binary file), the old path of a rename
/// or copy, and the path.
pub(crate) type Numstat = (Option<[u32; 2]>, Option<String>, String);

/// `--numstat -z` output: `<added>\t<removed>\t<path>\0`, or `<added>\t<removed>\t\0<old>\0<new>\0`
/// for a rename, with `-` for both numbers of a binary file.
pub(crate) fn parse_numstat(text: &str) -> Vec<Numstat> {
    let mut tokens = text.split('\0');
    let mut entries = Vec::new();
    while let Some(token) = tokens.next() {
        let mut parts = token.trim_start_matches('\n').splitn(3, '\t');
        let (Some(added), Some(removed), Some(path)) = (parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        let lines = added
            .parse()
            .ok()
            .zip(removed.parse().ok())
            .map(|(a, r)| [a, r]);
        if path.is_empty() {
            let (Some(old), Some(new)) = (tokens.next(), tokens.next()) else {
                break;
            };
            entries.push((lines, Some(old.to_string()), new.to_string()));
        } else {
            entries.push((lines, None, path.to_string()));
        }
    }
    entries
}

/// Adds up per-commit entries (oldest first) by file, a renamed file taking its old name's lines.
pub(crate) fn add_up(
    commits: impl IntoIterator<Item = Vec<Numstat>>,
) -> BTreeMap<String, Option<[u32; 2]>> {
    let plus = |a: Option<[u32; 2]>, b: Option<[u32; 2]>| {
        a.zip(b)
            .map(|(a, b)| [a[0].saturating_add(b[0]), a[1].saturating_add(b[1])])
    };
    let mut files: BTreeMap<String, Option<[u32; 2]>> = BTreeMap::new();
    for entries in commits {
        for (lines, old, path) in entries {
            let mut total = lines;
            if let Some(before) = old.and_then(|o| files.remove(&o)) {
                total = plus(before, total);
            }
            if let Some(before) = files.remove(&path) {
                total = plus(before, total);
            }
            files.insert(path, total);
        }
    }
    files
}

/// The empty tree's id in this repo's hash (SHA-1 or SHA-256), to diff a root commit against.
pub(crate) fn empty_tree(repo: &Path) -> Result<String, GitError> {
    // Without -w nothing is written; stdin is closed, so git hashes an empty input.
    Ok(git(["hash-object", "-t", "tree", "--stdin"])
        .cwd(repo)
        .text()?
        .trim()
        .to_string())
}

/// Splits `git log --format=%x01%H%x00%s -p` output into one section per commit.
fn per_commit(text: &str) -> FileDiff {
    let mut sections = Vec::new();
    let mut truncated = false;
    for record in text.split('\x01').filter(|r| !r.trim().is_empty()) {
        let (head, patch) = record.split_once('\n').unwrap_or((record, ""));
        let (oid, subject) = head.split_once('\0').unwrap_or((head, ""));
        let (patches, cut) = parse_patches(patch);
        truncated |= cut;
        sections.push(Section {
            oid: Some(oid.trim().to_string()),
            subject: Some(subject.to_string()),
            patches,
        });
    }
    FileDiff {
        sections,
        combined: false,
        truncated,
    }
}

/// Parses unified diff text into patches. Hunk bodies are read by their line counts, so a
/// removed line that starts with `--` is never taken for a header.
pub fn parse_patches(text: &str) -> (Vec<Patch>, bool) {
    let mut patches: Vec<Patch> = Vec::new();
    let mut lines = text
        .lines()
        .map(|l| l.strip_suffix('\r').unwrap_or(l))
        .peekable();
    let mut total = 0usize;
    let mut truncated = false;
    while let Some(line) = lines.next() {
        if let Some(rest) = line.strip_prefix("diff --git ") {
            let (a, b) = split_git_paths(rest);
            patches.push(Patch {
                old_path: a,
                new_path: b,
                ..Default::default()
            });
            continue;
        }
        let Some(patch) = patches.last_mut() else {
            continue;
        };
        if let Some(header) = line.strip_prefix("@@") {
            let Some((old_start, old_len, new_start, new_len)) = parse_hunk_header(header) else {
                continue;
            };
            let mut hunk = Hunk {
                header: line.to_string(),
                lines: Vec::new(),
            };
            let (mut old, mut new) = (old_start, new_start);
            let (mut old_left, mut new_left) = (old_len, new_len);
            while old_left > 0 || new_left > 0 || lines.peek().is_some_and(|l| l.starts_with('\\'))
            {
                let Some(body) = lines.next() else { break };
                let kind = body.chars().next().unwrap_or(' ');
                let text = body.get(1..).unwrap_or("").to_string();
                let (o, n) = match kind {
                    '+' => {
                        new_left = new_left.saturating_sub(1);
                        new += 1;
                        (None, Some(new - 1))
                    }
                    '-' => {
                        old_left = old_left.saturating_sub(1);
                        old += 1;
                        (Some(old - 1), None)
                    }
                    '\\' => (None, None),
                    _ => {
                        old_left = old_left.saturating_sub(1);
                        new_left = new_left.saturating_sub(1);
                        old += 1;
                        new += 1;
                        (Some(old - 1), Some(new - 1))
                    }
                };
                total += 1;
                if total > MAX_LINES {
                    truncated = true;
                    continue;
                }
                hunk.lines.push(DiffLine {
                    kind: if matches!(kind, '+' | '-' | '\\') {
                        kind
                    } else {
                        ' '
                    },
                    old: o,
                    new: n,
                    text,
                });
            }
            patch.hunks.push(hunk);
        } else if line.starts_with("Binary files ") || line == "GIT binary patch" {
            patch.binary = true;
        } else if let Some(path) = line.strip_prefix("--- ") {
            if path == "/dev/null" {
                patch.old_path = None;
            } else if let Some(p) = header_path(path, "a/") {
                patch.old_path = Some(p);
            }
        } else if let Some(path) = line.strip_prefix("+++ ") {
            if path == "/dev/null" {
                patch.new_path = None;
            } else if let Some(p) = header_path(path, "b/") {
                patch.new_path = Some(p);
            }
        } else if patch.hunks.is_empty() && !line.starts_with("index ") && !line.is_empty() {
            patch.notes.push(line.to_string());
        }
    }
    // A new or deleted file names only one side.
    for patch in &mut patches {
        if patch.notes.iter().any(|n| n.starts_with("new file")) {
            patch.old_path = None;
        }
        if patch.notes.iter().any(|n| n.starts_with("deleted file")) {
            patch.new_path = None;
        }
    }
    (patches, truncated)
}

/// `-a,b +c,d @@ ...` into (a, b, c, d); a missing length is 1.
fn parse_hunk_header(header: &str) -> Option<(u32, u32, u32, u32)> {
    let mut parts = header.split_whitespace();
    let old = parts.next()?.strip_prefix('-')?;
    let new = parts.next()?.strip_prefix('+')?;
    let range = |r: &str| -> Option<(u32, u32)> {
        match r.split_once(',') {
            Some((start, len)) => Some((start.parse().ok()?, len.parse().ok()?)),
            None => Some((r.parse().ok()?, 1)),
        }
    };
    let (a, b) = range(old)?;
    let (c, d) = range(new)?;
    Some((a, b, c, d))
}

/// `a/x b/y` from a `diff --git` line, when the paths are plain (unquoted, no ` b/` inside).
fn split_git_paths(rest: &str) -> (Option<String>, Option<String>) {
    match rest.split_once(" b/") {
        Some((a, b)) if a.starts_with("a/") && !rest.starts_with('"') => {
            (Some(a[2..].to_string()), Some(b.to_string()))
        }
        _ => (None, None),
    }
}

/// A `---`/`+++` path without its prefix (or None for /dev/null and quoted paths).
fn header_path(path: &str, prefix: &str) -> Option<String> {
    let path = path.trim_end_matches('\t');
    path.strip_prefix(prefix).map(String::from)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{Sandbox, git_ok};

    fn kinds(diff: &FileDiff) -> Vec<String> {
        diff.sections
            .iter()
            .flat_map(|s| &s.patches)
            .flat_map(|p| &p.hunks)
            .flat_map(|h| &h.lines)
            .map(|l| format!("{}{}", l.kind, l.text))
            .collect()
    }

    #[test]
    fn parses_hunks_with_line_numbers_and_tricky_lines() {
        let text = "diff --git a/f.txt b/g.txt\nsimilarity index 57%\nrename from f.txt\nrename to g.txt\nindex de98044..f8f7a32 100644\n--- a/f.txt\n+++ b/g.txt\n@@ -1,3 +1,4 @@ fn main\n a\n---b\n+B\r\n c\n+d\n\\ No newline at end of file\ndiff --git a/b.bin b/b.bin\nindex 1..2 100644\nBinary files a/b.bin and b/b.bin differ\n";
        let (patches, truncated) = parse_patches(text);
        assert!(!truncated);
        assert_eq!(patches.len(), 2);
        let p = &patches[0];
        assert_eq!(p.old_path.as_deref(), Some("f.txt"));
        assert_eq!(p.new_path.as_deref(), Some("g.txt"));
        assert_eq!(
            p.notes,
            [
                "similarity index 57%",
                "rename from f.txt",
                "rename to g.txt"
            ]
        );
        let h = &p.hunks[0];
        assert_eq!(h.header, "@@ -1,3 +1,4 @@ fn main");
        let lines: Vec<(char, Option<u32>, Option<u32>, &str)> = h
            .lines
            .iter()
            .map(|l| (l.kind, l.old, l.new, l.text.as_str()))
            .collect();
        assert_eq!(
            lines,
            [
                (' ', Some(1), Some(1), "a"),
                ('-', Some(2), None, "--b"),
                ('+', None, Some(2), "B"),
                (' ', Some(3), Some(3), "c"),
                ('+', None, Some(4), "d"),
                ('\\', None, None, " No newline at end of file"),
            ]
        );
        assert!(patches[1].binary);
        assert!(patches[1].hunks.is_empty());
    }

    #[test]
    fn reads_new_and_deleted_files_and_one_line_hunks() {
        let text = "diff --git a/n.txt b/n.txt\nnew file mode 100644\nindex 0000000..1\n--- /dev/null\n+++ b/n.txt\n@@ -0,0 +1 @@\n+only\ndiff --git a/o.txt b/o.txt\ndeleted file mode 100644\n--- a/o.txt\n+++ /dev/null\n@@ -1 +0,0 @@\n-gone\n";
        let (patches, _) = parse_patches(text);
        assert_eq!(patches[0].old_path, None);
        assert_eq!(patches[0].new_path.as_deref(), Some("n.txt"));
        assert_eq!(patches[0].hunks[0].lines[0].new, Some(1));
        assert_eq!(patches[1].new_path, None);
        assert_eq!(patches[1].hunks[0].lines[0].old, Some(1));
    }

    /// main: init - c1 (f: 1→2) - c2 (other file) - c3 (f: 2→3)
    fn history(sb: &Sandbox) -> (std::path::PathBuf, Vec<String>) {
        let repo = sb.repo("repo");
        let root = git_ok(&repo, &["rev-parse", "HEAD"]).trim().to_string();
        std::fs::write(repo.join("f.txt"), "one\n").unwrap();
        git_ok(&repo, &["add", "f.txt"]);
        sb.git_timed(&repo, &["commit", "-q", "-m", "add f"]);
        let c0 = git_ok(&repo, &["rev-parse", "HEAD"]).trim().to_string();
        let c1 = {
            std::fs::write(repo.join("f.txt"), "two\n").unwrap();
            git_ok(&repo, &["add", "f.txt"]);
            sb.git_timed(&repo, &["commit", "-q", "-m", "f two"]);
            git_ok(&repo, &["rev-parse", "HEAD"]).trim().to_string()
        };
        let c2 = sb.commit(&repo, "other.txt", "other");
        let c3 = {
            std::fs::write(repo.join("f.txt"), "three\n").unwrap();
            git_ok(&repo, &["add", "f.txt"]);
            sb.git_timed(&repo, &["commit", "-q", "-m", "f three"]);
            git_ok(&repo, &["rev-parse", "HEAD"]).trim().to_string()
        };
        (repo, vec![root, c0, c1, c2, c3])
    }

    #[test]
    fn counts_lines_as_the_diff_tab_shows_them() {
        let sb = Sandbox::new();
        let (repo, c) = history(&sb);
        let lines = |oids: &[&String]| {
            let oids: Vec<String> = oids.iter().map(|o| o.to_string()).collect();
            commit_lines(&repo, &oids).unwrap()
        };
        let counts = |l: &LineCounts| -> Vec<(String, Option<[u32; 2]>)> {
            l.files.iter().map(|(p, n)| (p.clone(), *n)).collect()
        };
        // One commit: "one" became "two".
        let one = lines(&[&c[2]]);
        assert!(!one.summed);
        assert_eq!(counts(&one), [("f.txt".into(), Some([1, 1]))]);
        // c3, c2, c1 are a chain: one diff from c0 ("one") to c3 ("three").
        let chain = lines(&[&c[4], &c[3], &c[2]]);
        assert!(!chain.summed);
        assert_eq!(
            counts(&chain),
            [
                ("f.txt".into(), Some([1, 1])),
                ("other.txt".into(), Some([1, 0]))
            ]
        );
        // c3 and c1 without c2: each commit's own change, added up.
        let gaps = lines(&[&c[4], &c[2]]);
        assert!(gaps.summed);
        assert_eq!(counts(&gaps), [("f.txt".into(), Some([2, 2]))]);
        // A root commit against nothing.
        let root = lines(&[&c[1]]);
        assert_eq!(counts(&root), [("f.txt".into(), Some([1, 0]))]);
        // Any spec of a Diff tab: two trees, or a head since it left its base, read as the chain.
        let between = super::lines(
            &repo,
            &DiffSpec::Between {
                from: c[1].clone(),
                to: c[4].clone(),
            },
        )
        .unwrap();
        assert_eq!(counts(&between), counts(&chain));
        let compare = super::lines(
            &repo,
            &DiffSpec::Compare {
                base: c[1].clone(),
                head: c[4].clone(),
            },
        )
        .unwrap();
        assert_eq!(counts(&compare), counts(&chain));
        let commits = super::lines(
            &repo,
            &DiffSpec::Commits {
                oids: vec![c[2].clone()],
            },
        )
        .unwrap();
        assert_eq!(counts(&commits), counts(&one));
    }

    #[test]
    fn counted_lines_follow_renames_and_leave_binary_files_uncounted() {
        let sb = Sandbox::new();
        let repo = sb.repo("repo");
        let commit = |files: &[(&str, &[u8])], message: &str| {
            for (path, content) in files {
                std::fs::write(repo.join(path), content).unwrap();
                git_ok(&repo, &["add", path]);
            }
            sb.git_timed(&repo, &["commit", "-q", "-m", message]);
            git_ok(&repo, &["rev-parse", "HEAD"]).trim().to_string()
        };
        let text = "a\nb\nc\nd\ne\nf\ng\nh\n";
        commit(
            &[("old.txt", text.as_bytes()), ("b.bin", b"\0\x01\x02")],
            "add",
        );
        let grow = commit(&[("old.txt", format!("{text}i\n").as_bytes())], "grow");
        commit(&[("x.txt", b"x\n")], "unrelated");
        git_ok(&repo, &["mv", "old.txt", "new.txt"]);
        let moved = commit(
            &[
                ("new.txt", format!("{text}i\nj\n").as_bytes()),
                ("b.bin", b"\0\x03"),
            ],
            "rename and grow",
        );

        // Not a chain (the unrelated commit is left out): the rename carries old.txt's line.
        let l = commit_lines(&repo, &[moved.clone(), grow]).unwrap();
        assert!(l.summed);
        assert_eq!(
            l.files.into_iter().collect::<Vec<_>>(),
            [
                ("b.bin".to_string(), None),
                ("new.txt".to_string(), Some([2, 0]))
            ]
        );
        // The rename alone.
        let l = commit_lines(&repo, &[moved]).unwrap();
        assert_eq!(l.files.get("new.txt"), Some(&Some([1, 0])));
        assert!(!l.files.contains_key("old.txt"));
    }

    #[test]
    fn parses_numstat_with_renames_and_binary_files() {
        let text = "\n-\t-\tb.bin\x001\t0\tn2.txt\x001\t0\t\x00old.txt\x00new.txt\x00";
        assert_eq!(
            parse_numstat(text),
            [
                (None, None, "b.bin".to_string()),
                (Some([1, 0]), None, "n2.txt".to_string()),
                (
                    Some([1, 0]),
                    Some("old.txt".to_string()),
                    "new.txt".to_string()
                ),
            ]
        );
    }

    #[test]
    fn diffs_one_commit_and_a_root_commit() {
        let sb = Sandbox::new();
        let (repo, c) = history(&sb);
        let one = |oid: &str, path: &str| {
            file_diff(
                &repo,
                &DiffSpec::Commits {
                    oids: vec![oid.to_string()],
                },
                path,
                None,
                Options::default(),
            )
            .unwrap()
        };
        assert_eq!(kinds(&one(&c[2], "f.txt")), ["-one", "+two"]);
        assert_eq!(kinds(&one(&c[0], "README.md")), ["+initial"], "root commit");
        let added = one(&c[1], "f.txt");
        assert_eq!(added.sections[0].patches[0].old_path, None);
    }

    #[test]
    fn combines_a_chain_and_splits_a_selection_with_gaps() {
        let sb = Sandbox::new();
        let (repo, c) = history(&sb);
        let commits = |oids: &[&String]| DiffSpec::Commits {
            oids: oids.iter().map(|o| o.to_string()).collect(),
        };
        // c3, c2, c1 form a chain: one diff from c1's parent to c3.
        let chain = file_diff(
            &repo,
            &commits(&[&c[4], &c[3], &c[2]]),
            "f.txt",
            None,
            Options::default(),
        )
        .unwrap();
        assert!(chain.combined);
        assert_eq!(kinds(&chain), ["-one", "+three"]);
        // The chain starting at the root diffs against the empty tree.
        let from_root = file_diff(
            &repo,
            &commits(&[&c[1], &c[0]]),
            "f.txt",
            None,
            Options::default(),
        )
        .unwrap();
        assert_eq!(kinds(&from_root), ["+one"]);
        // c3 and c1 without c2: each commit's own change, oldest first.
        let gaps = file_diff(
            &repo,
            &commits(&[&c[4], &c[2]]),
            "f.txt",
            None,
            Options::default(),
        )
        .unwrap();
        assert!(!gaps.combined);
        let per: Vec<(Option<String>, Option<String>)> = gaps
            .sections
            .iter()
            .map(|s| (s.oid.clone(), s.subject.clone()))
            .collect();
        assert_eq!(
            per,
            [
                (Some(c[2].clone()), Some("f two".into())),
                (Some(c[4].clone()), Some("f three".into()))
            ]
        );
        assert_eq!(kinds(&gaps), ["-one", "+two", "-two", "+three"]);
        // A commit of the selection that misses the file has no section.
        let with_other = file_diff(
            &repo,
            &commits(&[&c[4], &c[3], &c[1]]),
            "f.txt",
            None,
            Options::default(),
        )
        .unwrap();
        assert_eq!(with_other.sections.len(), 2);
    }

    #[test]
    fn compares_a_branch_from_its_merge_base() {
        let sb = Sandbox::new();
        let repo = sb.repo("repo");
        std::fs::write(repo.join("shared.txt"), "base\n").unwrap();
        git_ok(&repo, &["add", "shared.txt"]);
        sb.git_timed(&repo, &["commit", "-q", "-m", "base"]);
        git_ok(&repo, &["switch", "-q", "-c", "feature"]);
        sb.commit(&repo, "feature.txt", "feature work");
        git_ok(&repo, &["mv", "shared.txt", "moved.txt"]);
        sb.git_timed(&repo, &["commit", "-q", "-m", "move"]);
        git_ok(&repo, &["switch", "-q", "main"]);
        sb.commit(&repo, "main-only.txt", "main moved on");

        let spec = DiffSpec::Compare {
            base: "refs/heads/main".into(),
            head: "refs/heads/feature".into(),
        };
        let listed: Vec<(String, char, Option<String>)> = files(&repo, &spec)
            .unwrap()
            .into_iter()
            .map(|f| (f.path, f.status, f.old_path))
            .collect();
        assert_eq!(
            listed,
            [
                ("feature.txt".into(), 'A', None),
                ("moved.txt".into(), 'R', Some("shared.txt".into()))
            ],
            "main's own commit after the fork is not part of the comparison"
        );
        let diff = file_diff(&repo, &spec, "feature.txt", None, Options::default()).unwrap();
        assert_eq!(kinds(&diff), ["+feature work"]);
        let moved = file_diff(
            &repo,
            &spec,
            "moved.txt",
            Some("shared.txt"),
            Options::default(),
        )
        .unwrap();
        let patch = &moved.sections[0].patches[0];
        assert_eq!(patch.old_path.as_deref(), Some("shared.txt"));
        assert_eq!(patch.new_path.as_deref(), Some("moved.txt"));
        assert!(patch.notes.iter().any(|n| n == "rename from shared.txt"));

        // All differences: main's own file shows too, as removed on the way to the branch.
        let between = DiffSpec::Between {
            from: "refs/heads/main".into(),
            to: "refs/heads/feature".into(),
        };
        let listed: Vec<(String, char)> = files(&repo, &between)
            .unwrap()
            .into_iter()
            .map(|f| (f.path, f.status))
            .collect();
        assert_eq!(
            listed,
            [
                ("feature.txt".into(), 'A'),
                ("main-only.txt".into(), 'D'),
                ("moved.txt".into(), 'R')
            ]
        );
        let gone = file_diff(&repo, &between, "main-only.txt", None, Options::default()).unwrap();
        assert_eq!(kinds(&gone), ["-main moved on"]);
        // And the other way round.
        let back = DiffSpec::Between {
            from: "refs/heads/feature".into(),
            to: "refs/heads/main".into(),
        };
        let added = file_diff(&repo, &back, "main-only.txt", None, Options::default()).unwrap();
        assert_eq!(kinds(&added), ["+main moved on"]);
    }

    #[test]
    fn lists_each_file_with_its_blob() {
        let sb = Sandbox::new();
        let repo = sb.repo("repo");
        for (file, text) in [
            ("keep.txt", "kept\n"),
            ("gone.txt", "to be removed\n"),
            ("shared.txt", "one\ntwo\nthree\nfour\nfive\nsix\n"),
        ] {
            std::fs::write(repo.join(file), text).unwrap();
        }
        git_ok(&repo, &["add", "."]);
        sb.git_timed(&repo, &["commit", "-q", "-m", "base"]);
        git_ok(&repo, &["switch", "-q", "-c", "feature"]);
        let first = sb.commit(&repo, "keep.txt", "keep changed");
        git_ok(&repo, &["rm", "-q", "gone.txt"]);
        git_ok(&repo, &["mv", "shared.txt", "moved.txt"]);
        sb.git_timed(&repo, &["commit", "-q", "-m", "remove and move"]);
        // A line added, so the file is still seen as the renamed one.
        std::fs::write(
            repo.join("moved.txt"),
            "one\ntwo\nthree\nfour\nfive\nsix\nseven\n",
        )
        .unwrap();
        git_ok(&repo, &["add", "moved.txt"]);
        sb.git_timed(&repo, &["commit", "-q", "-m", "moved, then changed"]);
        let last = git_ok(&repo, &["rev-parse", "HEAD"]).trim().to_string();
        git_ok(&repo, &["switch", "-q", "main"]);
        sb.commit(&repo, "main-only.txt", "main moved on");

        let blob = |rev: &str, path: &str| {
            git_ok(&repo, &["rev-parse", &format!("{rev}:{path}")])
                .trim()
                .to_string()
        };
        // Each file's blob id at `now`, or at `then` for a deletion.
        let check = |spec: DiffSpec, now: &str, then: &str, want: &[(&str, char)]| {
            let listed = files(&repo, &spec).unwrap();
            let got: Vec<(&str, char)> =
                listed.iter().map(|f| (f.path.as_str(), f.status)).collect();
            assert_eq!(got, want, "{spec:?}");
            for f in &listed {
                let at = if f.status == 'D' { then } else { now };
                assert_eq!(
                    f.version.as_deref(),
                    Some(blob(at, &f.path).as_str()),
                    "{spec:?} {}",
                    f.path
                );
            }
        };
        check(
            DiffSpec::Compare {
                base: "refs/heads/main".into(),
                head: "refs/heads/feature".into(),
            },
            "feature",
            "main~1",
            &[("gone.txt", 'D'), ("keep.txt", 'M'), ("moved.txt", 'R')],
        );
        check(
            DiffSpec::Between {
                from: "refs/heads/main".into(),
                to: "refs/heads/feature".into(),
            },
            "feature",
            "main",
            &[
                ("gone.txt", 'D'),
                ("keep.txt", 'M'),
                ("main-only.txt", 'D'),
                ("moved.txt", 'R'),
            ],
        );
        // Three commits as one change: the rename then the change keeps the rename, with the
        // file as the newest commit has it.
        let middle = git_ok(&repo, &["rev-parse", "feature~1"])
            .trim()
            .to_string();
        check(
            DiffSpec::Commits {
                oids: vec![last.clone(), middle, first.clone()],
            },
            &last,
            &format!("{first}~1"),
            &[("gone.txt", 'D'), ("keep.txt", 'M'), ("moved.txt", 'R')],
        );
    }

    #[test]
    fn reads_the_whole_file_and_leaves_whitespace_out_when_asked() {
        let sb = Sandbox::new();
        let repo = sb.repo("repo");
        let before: String = (1..=40).map(|i| format!("line {i}\n")).collect();
        std::fs::write(repo.join("f.txt"), &before).unwrap();
        git_ok(&repo, &["add", "f.txt"]);
        sb.git_timed(&repo, &["commit", "-q", "-m", "forty"]);
        let after = before
            .replace("line 3\n", "line 3\n\n")
            .replace("line 20\n", "line twenty\n")
            .replace("line 35\n", "line  35\n");
        std::fs::write(repo.join("f.txt"), &after).unwrap();
        git_ok(&repo, &["add", "f.txt"]);
        sb.git_timed(&repo, &["commit", "-q", "-m", "edits"]);
        let head = git_ok(&repo, &["rev-parse", "HEAD"]).trim().to_string();
        let spec = DiffSpec::Commits { oids: vec![head] };
        let read = |whole: bool, whitespace: Whitespace| {
            let d = file_diff(&repo, &spec, "f.txt", None, Options { whole, whitespace }).unwrap();
            let hunks = d.sections[0].patches[0].hunks.len();
            let changed: Vec<String> = kinds(&d)
                .into_iter()
                .filter(|k| !k.starts_with(' '))
                .collect();
            (hunks, kinds(&d).len(), changed)
        };
        let (hunks, lines, changed) = read(false, Whitespace::Keep);
        assert_eq!(
            changed,
            ["+", "-line 20", "+line twenty", "-line 35", "+line  35"]
        );
        assert!(hunks == 3 && lines < 41, "three lines around each change");
        let (hunks, lines, _) = read(true, Whitespace::Keep);
        assert_eq!(
            (hunks, lines),
            (1, 43),
            "38 unchanged lines and 5 changed, in one hunk"
        );
        let (_, _, changed) = read(false, Whitespace::Ignore);
        assert_eq!(changed, ["+", "-line 20", "+line twenty"]);
        // git still prints a blank line's change inside a hunk, so only apart from the others.
        let (_, _, changed) = read(false, Whitespace::IgnoreLines);
        assert_eq!(changed, ["-line 20", "+line twenty"]);
    }

    #[test]
    fn refuses_options_in_place_of_revisions() {
        let sb = Sandbox::new();
        let repo = sb.repo("repo");
        let bad = DiffSpec::Compare {
            base: "--output=x".into(),
            head: "refs/heads/main".into(),
        };
        assert!(files(&repo, &bad).is_err());
        let bad = DiffSpec::Between {
            from: "refs/heads/main".into(),
            to: "-p".into(),
        };
        assert!(files(&repo, &bad).is_err());
        assert!(file_diff(&repo, &bad, "README.md", None, Options::default()).is_err());
        assert!(
            file_diff(
                &repo,
                &DiffSpec::Commits {
                    oids: vec!["HEAD".into()]
                },
                "README.md",
                None,
                Options::default()
            )
            .is_err()
        );
    }
}
