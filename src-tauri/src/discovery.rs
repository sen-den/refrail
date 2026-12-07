//! Finds the repositories under the root folders and groups their worktrees.
//!
//! A `.git` directory marks a main repo. A `.git` file marks a linked worktree or a
//! submodule; `git rev-parse --git-common-dir` says which repo it belongs to. Worktrees that
//! live outside the roots (Claude's, for example) come from `git worktree list --porcelain`.
//! Everything here only reads: `git status` runs with optional locks off (see `git.rs`).

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::git::{self, GitError, git};

/// How deep below a root folder the scan looks for `.git` (a root's children are depth 1).
pub const DEFAULT_DEPTH: usize = 3;

/// Folders never entered: dependency and build trees that hold no repos worth showing.
pub const SKIP_DIRS: [&str; 4] = ["node_modules", ".venv", "target", "vendor"];

#[derive(Debug, Clone)]
pub struct ScanOptions {
    pub depth: usize,
    pub skip: Vec<String>,
}

impl Default for ScanOptions {
    fn default() -> Self {
        ScanOptions {
            depth: DEFAULT_DEPTH,
            skip: SKIP_DIRS.iter().map(|s| s.to_string()).collect(),
        }
    }
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Repo {
    /// The shared git directory (`--git-common-dir`). It names the repo in watch events.
    pub id: String,
    pub name: String,
    /// The main worktree, or the git directory itself for a bare repo.
    pub path: String,
    pub bare: bool,
    /// For a submodule: the superproject's work tree.
    pub submodule_of: Option<String>,
    /// The main worktree first, then linked worktrees by path.
    pub worktrees: Vec<Worktree>,
    /// Set when the repo was found but git could not read it.
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Worktree {
    pub path: String,
    pub name: String,
    pub main: bool,
    /// The checked-out branch (short name), or None when HEAD is detached.
    pub branch: Option<String>,
    /// The commit HEAD points at (None in a repo with no commits yet).
    pub head: Option<String>,
    /// Uncommitted changes, untracked files included. None when status could not run.
    pub dirty: Option<bool>,
    /// How many entries `git status` lists (an untracked folder counts once). None with
    /// `dirty`.
    pub changes: Option<u32>,
    pub locked: bool,
    /// git would prune it: its folder is gone.
    pub prunable: bool,
    /// Lives outside every root folder (found only through `git worktree list`).
    pub external: bool,
}

/// What the folder walk found: a folder with a `.git` directory or a `.git` file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Found {
    GitDir(PathBuf),
    GitFile(PathBuf),
}

/// Scans the roots and returns every repo found, with worktrees and dirty flags.
pub fn discover(roots: &[PathBuf], options: &ScanOptions) -> Vec<Repo> {
    let mut repos = discover_quick(roots, options);
    fill_dirty(&mut repos);
    repos
}

/// Like [`discover`] but without running `git status`: every `dirty` is None. Takes a
/// fraction of the time, so the rail can show the repos first and fill the markers in later
/// with [`discover_one`].
pub fn discover_quick(roots: &[PathBuf], options: &ScanOptions) -> Vec<Repo> {
    let roots: Vec<PathBuf> = roots.iter().map(|r| normalize(r)).collect();
    let found = scan(&roots, options);

    let mut seeds: BTreeMap<PathBuf, Seed> = BTreeMap::new();
    let mut files = Vec::new();
    for item in found {
        match item {
            Found::GitDir(work_tree) => {
                let common = normalize(&work_tree.join(".git"));
                seeds.entry(common.clone()).or_insert(Seed {
                    common,
                    probe: work_tree,
                    submodule_of: None,
                });
            }
            Found::GitFile(work_tree) => files.push(work_tree),
        }
    }

    let mut broken = Vec::new();
    for (work_tree, probed) in git::parallel_map(files, |w| {
        let result = probe(&w);
        (w, result)
    }) {
        match probed {
            Ok(p) => {
                let own_git_dir = p.git_dir == p.common;
                let seed = seeds.entry(p.common.clone()).or_insert_with(|| Seed {
                    common: p.common.clone(),
                    probe: work_tree.clone(),
                    submodule_of: None,
                });
                if own_git_dir {
                    // A submodule, or a repo made with --separate-git-dir: a repo of its own.
                    seed.probe = work_tree;
                    seed.submodule_of = p.superproject;
                }
            }
            Err(e) => broken.push(Repo::unreadable(&work_tree, &work_tree, None, &e)),
        }
    }

    let mut repos = git::parallel_map(seeds.into_values().collect(), |seed| load(&seed, &roots));
    repos.extend(broken);
    sort_repos(&mut repos);
    repos
}

/// Re-reads one repo (its worktrees and their state) from any folder inside it.
pub fn discover_one(path: &Path, roots: &[PathBuf]) -> Result<Repo, GitError> {
    let roots: Vec<PathBuf> = roots.iter().map(|r| normalize(r)).collect();
    let path = normalize(path);
    let p = probe(&path)?;
    let submodule_of = if p.git_dir == p.common {
        p.superproject
    } else {
        None
    };
    let mut repos = vec![load(
        &Seed {
            common: p.common,
            probe: path,
            submodule_of,
        },
        &roots,
    )];
    fill_dirty(&mut repos);
    Ok(repos.remove(0))
}

/// Walks the roots down to `options.depth` and reports every `.git` it sees. Symlinks and
/// junctions are not followed, and the skip list is never entered.
pub fn scan(roots: &[PathBuf], options: &ScanOptions) -> Vec<Found> {
    let mut found = Vec::new();
    let mut stack: Vec<(PathBuf, usize)> = roots.iter().map(|r| (r.clone(), 0)).collect();
    while let Some((dir, depth)) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let name = entry.file_name();
            if name == ".git" {
                if kind.is_dir() {
                    found.push(Found::GitDir(dir.clone()));
                } else if kind.is_file() {
                    found.push(Found::GitFile(dir.clone()));
                }
                continue;
            }
            if depth < options.depth
                && kind.is_dir()
                && !kind.is_symlink()
                && !options.skip.iter().any(|s| name == s.as_str())
            {
                stack.push((entry.path(), depth + 1));
            }
        }
    }
    found.sort_by(|a, b| found_path(a).cmp(found_path(b)));
    found
}

fn found_path(found: &Found) -> &Path {
    match found {
        Found::GitDir(p) | Found::GitFile(p) => p,
    }
}

/// A repo to load: its common git dir and a work tree to run git in.
struct Seed {
    common: PathBuf,
    probe: PathBuf,
    submodule_of: Option<PathBuf>,
}

struct Probe {
    git_dir: PathBuf,
    common: PathBuf,
    superproject: Option<PathBuf>,
}

fn probe(work_tree: &Path) -> Result<Probe, GitError> {
    let text = git([
        "rev-parse",
        "--path-format=absolute",
        "--git-dir",
        "--git-common-dir",
        "--show-superproject-working-tree",
    ])
    .cwd(work_tree)
    .text()?;
    let mut lines = text.lines().map(str::trim).filter(|l| !l.is_empty());
    let (Some(git_dir), Some(common)) = (lines.next(), lines.next()) else {
        return Err(GitError::Output {
            command: "git rev-parse".into(),
            message: format!("unexpected output: {text}"),
        });
    };
    Ok(Probe {
        git_dir: normalize(Path::new(git_dir)),
        common: normalize(Path::new(common)),
        superproject: lines.next().map(|s| normalize(Path::new(s))),
    })
}

fn load(seed: &Seed, roots: &[PathBuf]) -> Repo {
    let listed = git(["worktree", "list", "--porcelain"])
        .cwd(&seed.probe)
        .text();
    let entries = match listed {
        Ok(text) => parse_worktree_list(&text),
        Err(e) => {
            return Repo::unreadable(&seed.probe, &seed.common, seed.submodule_of.as_deref(), &e);
        }
    };

    let bare = entries.first().is_some_and(|e| e.bare);
    let repo_path = match entries.first() {
        Some(main) if !main.bare => normalize(Path::new(&main.path)),
        _ => seed.common.clone(),
    };
    let worktrees = entries
        .iter()
        .enumerate()
        .filter(|(_, e)| !e.bare)
        .map(|(index, e)| {
            let path = normalize(Path::new(&e.path));
            Worktree {
                name: file_name(&path),
                main: index == 0,
                branch: e
                    .branch
                    .as_deref()
                    .map(|b| b.strip_prefix("refs/heads/").unwrap_or(b).to_string()),
                head: e.head.clone(),
                dirty: None,
                changes: None,
                locked: e.locked,
                prunable: e.prunable,
                external: !roots.iter().any(|r| path.starts_with(r)),
                path: display(&path),
            }
        })
        .collect::<Vec<_>>();
    let mut worktrees = worktrees;
    if worktrees.len() > 1 {
        let start = usize::from(worktrees[0].main);
        worktrees[start..].sort_by_key(|w| w.path.to_lowercase());
    }

    Repo {
        id: display(&seed.common),
        name: file_name(&repo_path),
        path: display(&repo_path),
        bare,
        submodule_of: seed.submodule_of.as_deref().map(display),
        worktrees,
        error: None,
    }
}

impl Repo {
    fn unreadable(
        path: &Path,
        common: &Path,
        submodule_of: Option<&Path>,
        error: &GitError,
    ) -> Repo {
        Repo {
            id: display(common),
            name: file_name(path),
            path: display(path),
            bare: false,
            submodule_of: submodule_of.map(display),
            worktrees: Vec::new(),
            error: Some(error.to_string()),
        }
    }
}

fn fill_dirty(repos: &mut [Repo]) {
    let jobs: Vec<(usize, usize, String)> = repos
        .iter()
        .enumerate()
        .flat_map(|(r, repo)| {
            repo.worktrees
                .iter()
                .enumerate()
                .filter(|(_, w)| !w.prunable && Path::new(&w.path).is_dir())
                .map(move |(w, wt)| (r, w, wt.path.clone()))
        })
        .collect();
    for (r, w, count) in git::parallel_map(jobs, |(r, w, path)| (r, w, changes(Path::new(&path)))) {
        repos[r].worktrees[w].dirty = count.map(|n| n > 0);
        repos[r].worktrees[w].changes = count;
    }
}

/// Whether a worktree has uncommitted changes, untracked files included.
pub fn is_dirty(work_tree: &Path) -> Option<bool> {
    changes(work_tree).map(|n| n > 0)
}

/// How many entries `git status` lists for a worktree: changed files, and untracked files
/// or folders.
pub fn changes(work_tree: &Path) -> Option<u32> {
    git([
        "status",
        "--porcelain=v1",
        "-z",
        "--untracked-files=normal",
        "--no-renames",
    ])
    .cwd(work_tree)
    .run()
    .ok()
    .map(|out| out.split(|b| *b == 0).filter(|e| !e.is_empty()).count() as u32)
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct WorktreeEntry {
    pub path: String,
    pub head: Option<String>,
    pub branch: Option<String>,
    pub bare: bool,
    pub detached: bool,
    pub locked: bool,
    pub prunable: bool,
}

/// Parses `git worktree list --porcelain`: blank-line separated blocks of `key value` lines.
pub fn parse_worktree_list(text: &str) -> Vec<WorktreeEntry> {
    let mut entries = Vec::new();
    let mut current: Option<WorktreeEntry> = None;
    for line in text.lines() {
        let line = line.trim_end_matches('\r');
        if line.is_empty() {
            entries.extend(current.take());
            continue;
        }
        let (key, value) = line.split_once(' ').unwrap_or((line, ""));
        if key == "worktree" {
            entries.extend(current.take());
            current = Some(WorktreeEntry {
                path: value.to_string(),
                ..Default::default()
            });
            continue;
        }
        let Some(entry) = current.as_mut() else {
            continue;
        };
        match key {
            "HEAD" => entry.head = Some(value.to_string()).filter(|h| h.bytes().any(|b| b != b'0')),
            "branch" => entry.branch = Some(value.to_string()),
            "bare" => entry.bare = true,
            "detached" => entry.detached = true,
            "locked" => entry.locked = true,
            "prunable" => entry.prunable = true,
            _ => {}
        }
    }
    entries.extend(current);
    entries
}

fn sort_repos(repos: &mut Vec<Repo>) {
    // Alphabetical, with each submodule right after its superproject.
    repos.sort_by_key(|r| r.name.to_lowercase());
    let (subs, mut top): (Vec<Repo>, Vec<Repo>) =
        repos.drain(..).partition(|r| r.submodule_of.is_some());
    let mut pending = subs;
    let mut ordered = Vec::with_capacity(top.len() + pending.len());
    for repo in top.drain(..) {
        let path = repo.path.clone();
        ordered.push(repo);
        insert_submodules(&path, &mut pending, &mut ordered);
    }
    ordered.extend(pending); // superproject outside the roots
    *repos = ordered;
}

fn insert_submodules(parent: &str, pending: &mut Vec<Repo>, ordered: &mut Vec<Repo>) {
    let (mine, rest): (Vec<Repo>, Vec<Repo>) = pending
        .drain(..)
        .partition(|r| r.submodule_of.as_deref() == Some(parent));
    *pending = rest;
    for sub in mine {
        let path = sub.path.clone();
        ordered.push(sub);
        insert_submodules(&path, pending, ordered);
    }
}

/// An absolute path in one canonical spelling, so paths from the folder walk and from git
/// compare equal: symlinks resolved, on-disk case, native separators, and no `\\?\` prefix.
/// A path that does not exist (a pruned worktree) keeps its spelling.
pub fn normalize(path: &Path) -> PathBuf {
    match fs::canonicalize(path) {
        Ok(canonical) => strip_verbatim(canonical),
        Err(_) => native_separators(path),
    }
}

#[cfg(windows)]
fn strip_verbatim(path: PathBuf) -> PathBuf {
    let text = path.to_string_lossy();
    if let Some(rest) = text.strip_prefix(r"\\?\") {
        if let Some(unc) = rest.strip_prefix(r"UNC\") {
            return PathBuf::from(format!(r"\\{unc}"));
        }
        if rest.as_bytes().get(1) == Some(&b':') {
            return PathBuf::from(rest);
        }
    }
    path
}

#[cfg(not(windows))]
fn strip_verbatim(path: PathBuf) -> PathBuf {
    path
}

#[cfg(windows)]
fn native_separators(path: &Path) -> PathBuf {
    PathBuf::from(path.to_string_lossy().replace('/', "\\"))
}

#[cfg(not(windows))]
fn native_separators(path: &Path) -> PathBuf {
    path.to_path_buf()
}

fn display(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map_or_else(|| display(path), |n| n.to_string_lossy().into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{Sandbox, git_ok};

    #[test]
    fn parses_worktree_list_porcelain() {
        let text = "worktree C:/dev/app\nHEAD 1111111111111111111111111111111111111111\nbranch refs/heads/dev\n\n\
                    worktree C:/dev/_awt\nHEAD 2222222222222222222222222222222222222222\ndetached\n\n\
                    worktree C:/gone\nHEAD 3333333333333333333333333333333333333333\nbranch refs/heads/x\nlocked\nprunable gitdir file points to non-existent location\n\n";
        let entries = parse_worktree_list(text);
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0].branch.as_deref(), Some("refs/heads/dev"));
        assert!(entries[1].detached && entries[1].branch.is_none());
        assert!(entries[2].locked && entries[2].prunable);
        assert!(parse_worktree_list("worktree /srv/x.git\nbare\n")[0].bare);
    }

    /// root/
    ///   alpha/                main repo on main, clean
    ///   alpha-wt/             worktree of alpha on `feature`, dirty
    ///   group/beta/           main repo at depth 2 with submodule `lib`
    ///   group/node_modules/gamma/   skipped folder
    ///   a/b/epsilon/          depth 3: found
    ///   a/b/c/delta/          depth 4: too deep
    /// outside/
    ///   alpha-ext/            detached worktree of alpha outside the root
    ///   libsrc/               where the submodule was cloned from
    #[test]
    fn finds_repos_and_nests_worktrees() {
        let sb = Sandbox::new();
        let root = sb.dir("root");
        let outside = sb.dir("outside");

        let alpha = sb.repo("root/alpha");
        git_ok(&alpha, &["branch", "feature"]);
        git_ok(&alpha, &["worktree", "add", "../alpha-wt", "feature"]);
        git_ok(
            &alpha,
            &[
                "worktree",
                "add",
                "--detach",
                outside.join("alpha-ext").to_str().unwrap(),
            ],
        );
        fs::write(root.join("alpha-wt").join("README.md"), "changed\n").unwrap();

        let libsrc = sb.repo("outside/libsrc");
        let beta = sb.repo("root/group/beta");
        git_ok(
            &beta,
            &["submodule", "add", libsrc.to_str().unwrap(), "lib"],
        );
        git_ok(&beta, &["commit", "-m", "add lib"]);

        sb.repo("root/group/node_modules/gamma");
        sb.repo("root/a/b/epsilon");
        sb.repo("root/a/b/c/delta");

        let repos = discover(std::slice::from_ref(&root), &ScanOptions::default());
        let names: Vec<&str> = repos.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(names, ["alpha", "beta", "lib", "epsilon"], "{repos:#?}");
        assert!(repos.iter().all(|r| r.error.is_none()), "{repos:#?}");

        let alpha_repo = &repos[0];
        assert_eq!(alpha_repo.path, display(&normalize(&alpha)));
        assert_eq!(alpha_repo.id, display(&normalize(&alpha.join(".git"))));
        let wts: Vec<(&str, Option<&str>, Option<bool>, bool)> = alpha_repo
            .worktrees
            .iter()
            .map(|w| (w.name.as_str(), w.branch.as_deref(), w.dirty, w.external))
            .collect();
        let mut expected_linked = vec![
            ("alpha-wt", Some("feature"), Some(true), false),
            ("alpha-ext", None, Some(false), true),
        ];
        expected_linked.sort_by_key(|(name, ..)| {
            let parent = if *name == "alpha-ext" {
                &outside
            } else {
                &root
            };
            display(&normalize(&parent.join(name))).to_lowercase()
        });
        assert_eq!(wts[0], ("alpha", Some("main"), Some(false), false));
        assert_eq!(&wts[1..], expected_linked.as_slice());
        assert!(alpha_repo.worktrees[0].main && !alpha_repo.worktrees[1].main);
        assert!(
            alpha_repo
                .worktrees
                .iter()
                .all(|w| w.head.as_ref().is_some_and(|h| h.len() >= 40))
        );

        let lib = &repos[2];
        assert_eq!(
            lib.submodule_of.as_deref(),
            Some(display(&normalize(&beta)).as_str())
        );
        assert_eq!(lib.worktrees.len(), 1);
        assert!(lib.id.contains("modules"), "{}", lib.id);
    }

    #[test]
    fn finds_the_main_repo_of_a_worktree_whose_repo_is_outside_the_roots() {
        let sb = Sandbox::new();
        let root = sb.dir("root");
        let main = sb.repo("elsewhere/main-repo");
        git_ok(
            &main,
            &[
                "worktree",
                "add",
                "-b",
                "topic",
                root.join("topic-wt").to_str().unwrap(),
            ],
        );

        let repos = discover(&[root], &ScanOptions::default());
        assert_eq!(repos.len(), 1, "{repos:#?}");
        assert_eq!(repos[0].name, "main-repo");
        assert_eq!(repos[0].worktrees.len(), 2);
        assert!(repos[0].worktrees[0].external);
        assert_eq!(repos[0].worktrees[1].branch.as_deref(), Some("topic"));
        assert!(!repos[0].worktrees[1].external);
    }

    #[test]
    fn rereads_one_repo_and_respects_depth() {
        let sb = Sandbox::new();
        let root = sb.dir("root");
        let repo = sb.repo("root/one");
        let found = discover_one(&repo, std::slice::from_ref(&root)).unwrap();
        assert_eq!(found.name, "one");
        assert_eq!(found.worktrees[0].dirty, Some(false));
        fs::write(repo.join("new.txt"), "untracked\n").unwrap();
        assert_eq!(
            discover_one(&repo, std::slice::from_ref(&root))
                .unwrap()
                .worktrees[0]
                .dirty,
            Some(true)
        );
        let quick = discover_quick(std::slice::from_ref(&root), &ScanOptions::default());
        assert_eq!(
            quick[0].worktrees[0].dirty, None,
            "the quick scan skips git status"
        );
        assert_eq!(quick[0].worktrees[0].branch.as_deref(), Some("main"));

        let shallow = ScanOptions {
            depth: 0,
            ..Default::default()
        };
        assert!(discover(std::slice::from_ref(&root), &shallow).is_empty());
        let one = ScanOptions {
            depth: 1,
            ..Default::default()
        };
        assert_eq!(discover(&[root], &one).len(), 1);
    }
}
