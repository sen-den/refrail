//! Patterns in a period's history (phase 15), all from the stats cache (each commit's subject,
//! files, author time and time zone):
//!
//! - **Types and scopes.** Shares of `feat`, `fix` and the rest by week or month, and per scope
//!   its commits, its fix ratio and the hours of its `time:` lines.
//! - **Change coupling.** Pairs of files (and of folders) changed in the same commits; in a
//!   project also files in different repos changed by the same person on the same day.
//! - **Reverts and quick fixes.** Reverted commits, and fix commits that change, within a week,
//!   files a feature commit had just changed.
//! - **Tests alongside code.** The share of commits changing code that change tests too.
//! - **Rhythm.** Commits by weekday and hour, in each author's own time zone.
//!
//! Churn needs the lines themselves, so it is read on its own ([`super::churn`]).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::Instant;

use serde::Serialize;

use super::{Buckets, DAY, Period, PeriodCommit, PeriodInfo, StatsRepo, period};
use crate::code::blame::skipped;
use crate::git::GitError;
use crate::store::Store;

/// Commits changing more files than this are left out of the coupling: a rename across the
/// tree or a reformat says nothing about which files belong together.
const CHANGESET_MAX: usize = 30;
/// Pairs changed together fewer times than this are not listed.
const SHARED_MIN: u32 = 3;
const PAIRS_MAX: usize = 60;
/// Folders paired by the coupling, deeper than the hotspots' two levels: two levels are often
/// one `src/modules` that holds everything.
const COUPLING_DEPTH: usize = 3;
/// A fix this many days after a feature commit, changing one of its files, is a quick fix.
pub const QUICK_DAYS: u32 = 7;
const LISTED_MAX: usize = 60;
const SCOPES_MAX: usize = 40;
const PEOPLE_MAX: usize = 30;
/// The commit types named in the charts, in this order (each keeps its color); the rest are
/// "other", and a subject with no type is "no type".
const KINDS: [&str; 6] = ["feat", "fix", "docs", "refactor", "test", "chore"];
pub const OTHER_KIND: &str = "other";
pub const NO_KIND: &str = "no type";

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Patterns {
    pub period: PeriodInfo,
    pub types: Types,
    pub coupling: Coupling,
    pub fixes: Fixes,
    pub tests: Tests,
    pub rhythm: Rhythm,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Types {
    /// [`KINDS`], then "other" and "no type", each with its commits per group of
    /// [`PeriodInfo::buckets`].
    pub kinds: Vec<KindSeries>,
    /// The types counted as "other", the most used first.
    pub others: Vec<Named>,
    /// The scopes with the most commits.
    pub scopes: Vec<ScopeStats>,
    /// Commits with a scope, and how many scopes are not listed.
    pub scoped: u32,
    pub other_scopes: u32,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KindSeries {
    pub name: String,
    pub commits: u32,
    pub per_bucket: Vec<u32>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Named {
    pub name: String,
    pub count: u32,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScopeStats {
    pub name: String,
    pub commits: u32,
    pub feats: u32,
    pub fixes: u32,
    /// Hours of the scope's `time:` lines; a commit with two scopes gives each half.
    pub hours: f64,
    /// Commits with a readable `time:` line.
    pub timed: u32,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Coupling {
    pub files: Vec<Pair>,
    pub folders: Vec<Pair>,
    /// Commits changing more files than `max_files` are left out, and how many were.
    pub max_files: u32,
    pub broad: u32,
    pub min_shared: u32,
}

/// Two paths changed together `shared` times.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Pair {
    pub a: Side,
    pub b: Side,
    pub shared: u32,
    /// The two are in different repos, so `shared` counts days the same person changed both
    /// (and each side's `changes` the days that person or anyone changed it).
    pub by_day: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Side {
    /// Which repo of [`PeriodInfo::repos`].
    pub repo: u32,
    pub path: String,
    /// Commits that changed it (days, for a pair across repos).
    pub changes: u32,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Fixes {
    pub window_days: u32,
    /// Feature commits, fix commits, and the feature commits a quick fix followed.
    pub feats: u32,
    pub fixes: u32,
    pub feats_fixed: u32,
    /// The newest first, at most [`LISTED_MAX`].
    pub quick: Vec<QuickFix>,
    pub quick_count: u32,
    pub reverts: Vec<Revert>,
    pub revert_count: u32,
    /// By feature commits.
    pub authors: Vec<FixAuthor>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CommitRef {
    pub repo: u32,
    pub oid: String,
    pub subject: String,
    pub author: String,
    pub me: bool,
    /// Author time, milliseconds since the epoch.
    pub time: i64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QuickFix {
    pub fix: CommitRef,
    /// The newest feature commit before it that changed one of its files.
    pub feat: CommitRef,
    /// Files both changed: how many, and the first few.
    pub overlap: u32,
    pub files: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Revert {
    pub revert: CommitRef,
    /// The commit reverted, when it is one of the period's.
    pub reverted: Option<CommitRef>,
    /// What was reverted, as the revert names it (`Revert "<subject>"`).
    pub subject: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FixAuthor {
    pub name: String,
    pub email: String,
    pub me: bool,
    pub feats: u32,
    /// Their feature commits a quick fix followed.
    pub fixed: u32,
    /// Fix commits they wrote.
    pub fixes: u32,
    /// Their commits that were reverted.
    pub reverted: u32,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Tests {
    /// Commits changing code, and of them the ones changing tests too.
    pub code_commits: u32,
    pub with_tests: u32,
    /// Commits changing tests and no code.
    pub tests_only: u32,
    /// Lines added to code and to tests.
    pub code_lines: u64,
    pub test_lines: u64,
    /// Per group of [`PeriodInfo::buckets`].
    pub per_bucket_code: Vec<u32>,
    pub per_bucket_with: Vec<u32>,
    pub authors: Vec<TestShare>,
    pub scopes: Vec<TestShare>,
    pub repos: Vec<TestShare>,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TestShare {
    pub name: String,
    pub email: String,
    pub me: bool,
    pub code_commits: u32,
    pub with_tests: u32,
    pub code_lines: u64,
    pub test_lines: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Rhythm {
    /// Commits per weekday (Monday first) and hour, 7 × 24 row by row, in your time zone (with
    /// its daylight saving time as your clock knows it).
    pub team: Vec<u32>,
    /// The same in each author's own time zone, as the commit records it.
    pub team_own: Vec<u32>,
    /// The people with the most commits, and you.
    pub people: Vec<PersonRhythm>,
    /// Commits per time zone of their authors (minutes east of UTC), the most first.
    pub zones: Vec<Zone>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PersonRhythm {
    pub name: String,
    pub email: String,
    pub me: bool,
    pub commits: u32,
    pub grid: Vec<u32>,
    pub grid_own: Vec<u32>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Zone {
    pub minutes: i32,
    pub commits: u32,
}

/// `type(scope, scope)!: subject` → the type (lowercased, with common spellings joined) and
/// the scopes. None for a subject that does not start with a type.
pub fn conventional(subject: &str) -> Option<(String, Vec<String>)> {
    let colon = subject.find(':')?;
    let head = subject[..colon].trim_end();
    let head = head.strip_suffix('!').unwrap_or(head);
    let (kind, scope) = match head.find('(') {
        Some(i) => (&head[..i], Some(head[i + 1..].strip_suffix(')')?)),
        None => (head, None),
    };
    if kind.is_empty() || kind.len() > 12 || !kind.chars().all(|c| c.is_ascii_alphabetic()) {
        return None;
    }
    let kind = match kind.to_ascii_lowercase().as_str() {
        "feature" => "feat".to_string(),
        "bugfix" | "hotfix" => "fix".to_string(),
        "doc" => "docs".to_string(),
        "tests" => "test".to_string(),
        k => k.to_string(),
    };
    let scopes = scope
        .map(|s| {
            s.split(',')
                .map(|x| x.trim().to_lowercase())
                .filter(|x| !x.is_empty())
                .collect()
        })
        .unwrap_or_default();
    Some((kind, scopes))
}

/// A file of tests: under a `test`, `tests`, `__tests__` or `spec` folder, or named like one
/// (`test_x.py`, `x_test.go`, `x.test.ts`, `x.spec.js`, `XTest.java`, `conftest.py`).
pub fn is_test(path: &str) -> bool {
    const DIRS: [&str; 7] = [
        "test",
        "tests",
        "__tests__",
        "spec",
        "specs",
        "e2e",
        "testing",
    ];
    let lower = path.to_lowercase();
    let mut parts = lower.rsplit('/');
    let name = parts.next().unwrap_or("");
    if parts.any(|d| DIRS.contains(&d)) {
        return true;
    }
    let stem = name.split('.').next().unwrap_or(name);
    let original = path.rsplit('/').next().unwrap_or(path);
    let original_stem = original.split('.').next().unwrap_or(original);
    stem.starts_with("test_")
        || stem.ends_with("_test")
        || stem.ends_with("_tests")
        || stem.ends_with("_spec")
        || stem == "tests"
        || stem == "conftest"
        || name.contains(".test.")
        || name.contains(".spec.")
        || ((original_stem.ends_with("Test") || original_stem.ends_with("Tests"))
            && original_stem.len() > 5)
}

/// A file of code (by its extension), not a test, not generated (`migrations`) and not left out
/// of the stats.
pub fn is_code(path: &str) -> bool {
    const EXTS: [&str; 34] = [
        "py", "js", "jsx", "ts", "tsx", "mjs", "cjs", "vue", "svelte", "rs", "go", "java", "kt",
        "kts", "scala", "cs", "fs", "rb", "php", "swift", "m", "mm", "c", "h", "cc", "cpp", "hpp",
        "cxx", "dart", "ex", "exs", "lua", "r", "jl",
    ];
    let lower = path.to_lowercase();
    let Some((_, ext)) = lower.rsplit_once('.') else {
        return false;
    };
    EXTS.contains(&ext)
        && !is_test(path)
        && !skipped(path)
        && !lower.split('/').any(|d| d == "migrations")
}

/// Writing about the code rather than the code: Markdown and other text, diagrams, and
/// anything under a `docs` folder.
pub fn is_doc(path: &str) -> bool {
    const EXTS: [&str; 7] = ["md", "markdown", "rst", "txt", "adoc", "puml", "plantuml"];
    let lower = path.to_lowercase();
    lower
        .rsplit_once('.')
        .is_some_and(|(_, ext)| EXTS.contains(&ext))
        || lower
            .split('/')
            .rev()
            .skip(1)
            .any(|d| d == "docs" || d == "doc")
}

/// The folder (at most `depth` deep) a path counts toward; None at the top.
fn folder(path: &str, depth: usize) -> Option<String> {
    let parts: Vec<&str> = path.split('/').collect();
    (parts.len() > 1).then(|| parts[..(parts.len() - 1).min(depth)].join("/"))
}

/// The patterns of the last `days` days (all time when 0) over one repo or a project's repos.
/// `zone` says when the viewer's time zone changes its offset ([`local_offset`]).
pub fn patterns(
    store: &Store,
    repos: &[StatsRepo],
    days: u32,
    offset_minutes: i32,
    zone: &[(i64, i32)],
    now: i64,
) -> Result<Patterns, GitError> {
    let started = Instant::now();
    let p = period(store, repos, days, offset_minutes, now)?;
    let (unit, buckets) = p.weeks_or_months();
    let mut info = p.info(repos, &buckets, unit);
    let kinds: Vec<Option<(String, Vec<String>)>> = p
        .commits
        .iter()
        .map(|c| conventional(&c.commit.subject))
        .collect();
    let types = types(&p, &kinds, &buckets);
    let coupling = coupling(&p, repos.len());
    let fixes = fixes(&p, &kinds);
    let tests = tests(&p, &kinds, &buckets, repos);
    let rhythm = rhythm(&p, |time| local_offset(zone, offset_minutes, time));
    info.elapsed_ms = started.elapsed().as_millis() as u64;
    Ok(Patterns {
        period: info,
        types,
        coupling,
        fixes,
        tests,
        rhythm,
    })
}

type Kinds = [Option<(String, Vec<String>)>];

fn kind_of(kinds: &Kinds, i: usize) -> Option<&str> {
    kinds[i].as_ref().map(|(k, _)| k.as_str())
}

fn types(p: &Period, kinds: &Kinds, buckets: &Buckets) -> Types {
    let names: Vec<&str> = KINDS.iter().copied().chain([OTHER_KIND, NO_KIND]).collect();
    let mut series: Vec<KindSeries> = names
        .iter()
        .map(|n| KindSeries {
            name: n.to_string(),
            commits: 0,
            per_bucket: vec![0; buckets.0.len()],
        })
        .collect();
    let mut others: BTreeMap<String, u32> = BTreeMap::new();
    let mut scopes: HashMap<String, ScopeStats> = HashMap::new();
    let mut scoped = 0;
    for (i, c) in p.commits.iter().enumerate() {
        let slot = match &kinds[i] {
            Some((k, _)) => match KINDS.iter().position(|n| n == k) {
                Some(slot) => slot,
                None => {
                    *others.entry(k.clone()).or_default() += 1;
                    KINDS.len()
                }
            },
            None => KINDS.len() + 1,
        };
        let s = &mut series[slot];
        s.commits += 1;
        s.per_bucket[buckets.index(c.day)] += 1;
        let Some((kind, names)) = &kinds[i] else {
            continue;
        };
        if names.is_empty() {
            continue;
        }
        scoped += 1;
        let (hours, timed) = hours_of(&c.commit);
        let share = hours / names.len() as f64;
        for name in names {
            let s = scopes.entry(name.clone()).or_insert_with(|| ScopeStats {
                name: name.clone(),
                ..ScopeStats::default()
            });
            s.commits += 1;
            s.feats += u32::from(kind == "feat");
            s.fixes += u32::from(kind == "fix");
            if timed {
                s.hours += share;
                s.timed += 1;
            }
        }
    }
    let mut others: Vec<Named> = others
        .into_iter()
        .map(|(name, count)| Named { name, count })
        .collect();
    others.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.name.cmp(&b.name)));
    let mut scopes: Vec<ScopeStats> = scopes.into_values().collect();
    scopes.sort_by(|a, b| b.commits.cmp(&a.commits).then_with(|| a.name.cmp(&b.name)));
    let other_scopes = scopes.len().saturating_sub(SCOPES_MAX) as u32;
    scopes.truncate(SCOPES_MAX);
    Types {
        kinds: series,
        others,
        scopes,
        scoped,
        other_scopes,
    }
}

/// The hours of a commit's readable `time:` lines, and whether it has one.
fn hours_of(c: &crate::store::StatCommit) -> (f64, bool) {
    let Some(spent) = &c.spent else {
        return (0.0, false);
    };
    let (hours, unread) = super::spent::total(spent);
    (hours, unread.len() < spent.lines().count())
}

/// Paths interned to small ids, so the pair counts stay cheap.
#[derive(Default)]
struct Paths {
    ids: HashMap<(usize, String), u32>,
    paths: Vec<(usize, String)>,
}

impl Paths {
    fn id(&mut self, repo: usize, path: &str) -> u32 {
        if let Some(&id) = self.ids.get(&(repo, path.to_string())) {
            return id;
        }
        let id = self.paths.len() as u32;
        self.ids.insert((repo, path.to_string()), id);
        self.paths.push((repo, path.to_string()));
        id
    }
}

/// Changes per path and changes together per pair, gathered for one kind of pair.
#[derive(Default)]
struct Together {
    changes: HashMap<u32, u32>,
    pairs: HashMap<(u32, u32), u32>,
}

impl Together {
    /// One change set: each path changed once, each pair together once.
    fn add(&mut self, ids: &[u32]) {
        for &id in ids {
            *self.changes.entry(id).or_default() += 1;
        }
        for (i, &a) in ids.iter().enumerate() {
            for &b in &ids[i + 1..] {
                *self.pairs.entry((a.min(b), a.max(b))).or_default() += 1;
            }
        }
    }

    /// Pairs whose two sides come from two change sets: `left` and `right` are each side's
    /// paths, changed in that set once.
    fn add_across(&mut self, left: &[u32], right: &[u32]) {
        for &a in left {
            for &b in right {
                *self.pairs.entry((a.min(b), a.max(b))).or_default() += 1;
            }
        }
    }

    fn count(&mut self, ids: &[u32]) {
        for &id in ids {
            *self.changes.entry(id).or_default() += 1;
        }
    }
}

/// The pairs changed together at least [`SHARED_MIN`] times, the strongest first: by the times
/// together, weighted by how much of the two paths' changes that is.
fn ranked(paths: &Paths, together: &Together, by_day: bool) -> Vec<Pair> {
    let mut pairs: Vec<(f64, Pair)> = together
        .pairs
        .iter()
        .filter(|(_, n)| **n >= SHARED_MIN)
        .map(|(&(a, b), &shared)| {
            let side = |id: u32| {
                let (repo, path) = &paths.paths[id as usize];
                Side {
                    repo: *repo as u32,
                    path: path.clone(),
                    changes: together.changes.get(&id).copied().unwrap_or(shared),
                }
            };
            let (a, b) = (side(a), side(b));
            let mean = f64::from(a.changes + b.changes) / 2.0;
            let rank = f64::from(shared) * f64::from(shared) / mean.max(1.0);
            (
                rank,
                Pair {
                    a,
                    b,
                    shared,
                    by_day,
                },
            )
        })
        .collect();
    pairs.sort_by(|(ra, a), (rb, b)| {
        rb.total_cmp(ra)
            .then_with(|| b.shared.cmp(&a.shared))
            .then_with(|| (a.a.repo, &a.a.path, &a.b.path).cmp(&(b.a.repo, &b.a.path, &b.b.path)))
    });
    pairs.truncate(PAIRS_MAX);
    pairs.into_iter().map(|(_, p)| p).collect()
}

fn coupling(p: &Period, repos: usize) -> Coupling {
    let mut paths = Paths::default();
    let mut files = Together::default();
    let mut folders = Together::default();
    let mut broad = 0;
    // Per person and day, the files and folders each repo had changed, for pairs across repos.
    type Day = Vec<(HashSet<u32>, HashSet<u32>)>;
    let mut days: BTreeMap<(String, i64), Day> = BTreeMap::new();
    for c in &p.commits {
        // Docs written along with the code (a plan, a changelog) say how the team works, not
        // which code depends on which.
        let changed: Vec<&str> = c
            .commit
            .files
            .iter()
            .map(|f| f.path.as_str())
            .filter(|p| !skipped(p) && !is_doc(p))
            .collect();
        if changed.len() > CHANGESET_MAX {
            broad += 1;
            continue;
        }
        let ids: Vec<u32> = changed.iter().map(|f| paths.id(c.repo, f)).collect();
        files.add(&ids);
        let dirs: HashSet<String> = changed
            .iter()
            .filter_map(|f| folder(f, COUPLING_DEPTH))
            .collect();
        let dirs: Vec<u32> = dirs
            .iter()
            .map(|d| paths.id(c.repo, &format!("{d}/")))
            .collect();
        folders.add(&dirs);
        if repos > 1 {
            let day = days
                .entry((c.person.clone(), c.day))
                .or_insert_with(|| vec![(HashSet::new(), HashSet::new()); repos]);
            day[c.repo].0.extend(&ids);
            day[c.repo].1.extend(&dirs);
        }
    }
    let mut file_pairs = ranked(&paths, &files, false);
    let mut folder_pairs = ranked(&paths, &folders, false);
    if repos > 1 {
        // Across repos a change set is a person's day: each path counts the days it changed.
        let mut files_by_day = Together::default();
        let mut folders_by_day = Together::default();
        for day in days.values() {
            let touched: Vec<usize> = (0..repos)
                .filter(|&r| !day[r].0.is_empty() && day[r].0.len() <= CHANGESET_MAX)
                .collect();
            for &r in &touched {
                let f: Vec<u32> = day[r].0.iter().copied().collect();
                let d: Vec<u32> = day[r].1.iter().copied().collect();
                files_by_day.count(&f);
                folders_by_day.count(&d);
            }
            for (i, &r) in touched.iter().enumerate() {
                for &s in &touched[i + 1..] {
                    let (fr, fs): (Vec<u32>, Vec<u32>) = (
                        day[r].0.iter().copied().collect(),
                        day[s].0.iter().copied().collect(),
                    );
                    files_by_day.add_across(&fr, &fs);
                    let (dr, ds): (Vec<u32>, Vec<u32>) = (
                        day[r].1.iter().copied().collect(),
                        day[s].1.iter().copied().collect(),
                    );
                    folders_by_day.add_across(&dr, &ds);
                }
            }
        }
        file_pairs.extend(ranked(&paths, &files_by_day, true));
        folder_pairs.extend(ranked(&paths, &folders_by_day, true));
        let rank = |p: &Pair| {
            let mean = f64::from(p.a.changes + p.b.changes) / 2.0;
            f64::from(p.shared) * f64::from(p.shared) / mean.max(1.0)
        };
        for list in [&mut file_pairs, &mut folder_pairs] {
            list.sort_by(|a, b| rank(b).total_cmp(&rank(a)));
            list.truncate(PAIRS_MAX);
        }
    }
    Coupling {
        files: file_pairs,
        folders: folder_pairs,
        max_files: CHANGESET_MAX as u32,
        broad,
        min_shared: SHARED_MIN,
    }
}

fn commit_ref(c: &PeriodCommit) -> CommitRef {
    CommitRef {
        repo: c.repo as u32,
        oid: c.commit.oid.clone(),
        subject: c.commit.subject.clone(),
        author: c.name.clone(),
        me: c.me,
        time: c.commit.time * 1000,
    }
}

/// The subject a revert names in quotes: `Revert "<subject>"`, `revert: "<subject>"`, or
/// `Revert "<subject>" (#12)` as GitHub writes it. None for a subject that is not a revert.
fn reverted_subject(subject: &str) -> Option<&str> {
    if !subject.trim_start().to_lowercase().starts_with("revert") {
        return None;
    }
    let (start, end) = (subject.find('"')?, subject.rfind('"')?);
    (end > start + 1).then(|| &subject[start + 1..end])
}

fn fix_author<'m>(
    authors: &'m mut HashMap<String, FixAuthor>,
    c: &PeriodCommit,
) -> &'m mut FixAuthor {
    let a = authors
        .entry(c.person.clone())
        .or_insert_with(|| FixAuthor {
            name: c.name.clone(),
            email: c.email.clone(),
            me: false,
            feats: 0,
            fixed: 0,
            fixes: 0,
            reverted: 0,
        });
    a.me |= c.me;
    a
}

fn fixes(p: &Period, kinds: &Kinds) -> Fixes {
    let mut authors: HashMap<String, FixAuthor> = HashMap::new();
    // Per repo, its feature commits oldest first: (time, index).
    let mut feats: Vec<Vec<(i64, usize)>> = vec![Vec::new(); p.ids.len()];
    let mut fix_list = Vec::new();
    let mut total_feats = 0;
    let mut total_fixes = 0;
    for (i, c) in p.commits.iter().enumerate() {
        match kind_of(kinds, i) {
            Some("feat") => {
                feats[c.repo].push((c.commit.time, i));
                total_feats += 1;
                fix_author(&mut authors, c).feats += 1;
            }
            Some("fix") => {
                fix_list.push(i);
                total_fixes += 1;
                fix_author(&mut authors, c).fixes += 1;
            }
            _ => {}
        }
    }
    for list in &mut feats {
        list.sort();
    }
    let window = i64::from(QUICK_DAYS) * DAY;
    let mut fixed: HashSet<usize> = HashSet::new();
    let mut quick = Vec::new();
    for &f in &fix_list {
        let fix = &p.commits[f];
        // What the fix changed in the product itself: not its tests, not the docs.
        let files: HashSet<&str> = fix
            .commit
            .files
            .iter()
            .map(|x| x.path.as_str())
            .filter(|x| !skipped(x) && !is_test(x) && !is_doc(x))
            .collect();
        let list = &feats[fix.repo];
        // The newest feature commit in the week before the fix that changed one of its files.
        let end = list.partition_point(|(t, _)| *t < fix.commit.time);
        let found = list[..end]
            .iter()
            .rev()
            .take_while(|(t, _)| fix.commit.time - t <= window)
            .find_map(|&(_, x)| {
                let feat = &p.commits[x];
                let both: Vec<&str> = feat
                    .commit
                    .files
                    .iter()
                    .map(|y| y.path.as_str())
                    .filter(|y| files.contains(y))
                    .collect();
                (!both.is_empty()).then_some((x, both))
            });
        if let Some((x, both)) = found {
            fixed.insert(x);
            quick.push(QuickFix {
                fix: commit_ref(fix),
                feat: commit_ref(&p.commits[x]),
                overlap: both.len() as u32,
                files: both.iter().take(3).map(|s| s.to_string()).collect(),
            });
        }
    }
    for &x in &fixed {
        fix_author(&mut authors, &p.commits[x]).fixed += 1;
    }
    let mut reverts = Vec::new();
    for (i, c) in p.commits.iter().enumerate() {
        let subject = reverted_subject(&c.commit.subject);
        if c.commit.reverts.is_none() && subject.is_none() && kind_of(kinds, i) != Some("revert") {
            continue;
        }
        let ids = &p.ids[c.repo];
        let target = c
            .commit
            .reverts
            .as_ref()
            .and_then(|oid| {
                ids.get(oid).copied().or_else(|| {
                    ids.iter()
                        .find(|(k, _)| oid.len() < 40 && k.starts_with(oid.as_str()))
                        .map(|(_, &x)| x)
                })
            })
            .or_else(|| {
                let subject = subject?;
                p.commits
                    .iter()
                    .enumerate()
                    .filter(|(_, o)| {
                        o.repo == c.repo
                            && o.commit.subject == subject
                            && o.commit.time <= c.commit.time
                    })
                    .max_by_key(|(_, o)| o.commit.time)
                    .map(|(x, _)| x)
            })
            .filter(|&x| x != i);
        if let Some(x) = target {
            fix_author(&mut authors, &p.commits[x]).reverted += 1;
        }
        reverts.push(Revert {
            revert: commit_ref(c),
            reverted: target.map(|x| commit_ref(&p.commits[x])),
            subject: subject.map(str::to_string),
        });
    }
    quick.sort_by_key(|q| std::cmp::Reverse(q.fix.time));
    reverts.sort_by_key(|r| std::cmp::Reverse(r.revert.time));
    let (quick_count, revert_count) = (quick.len() as u32, reverts.len() as u32);
    quick.truncate(LISTED_MAX);
    reverts.truncate(LISTED_MAX);
    let mut authors: Vec<FixAuthor> = authors
        .into_values()
        .filter(|a| a.feats + a.fixes + a.reverted > 0)
        .collect();
    authors.sort_by(|a, b| {
        b.feats
            .cmp(&a.feats)
            .then_with(|| b.fixes.cmp(&a.fixes))
            .then_with(|| a.name.cmp(&b.name))
    });
    authors.truncate(LISTED_MAX);
    Fixes {
        window_days: QUICK_DAYS,
        feats: total_feats,
        fixes: total_fixes,
        feats_fixed: fixed.len() as u32,
        quick,
        quick_count,
        reverts,
        revert_count,
        authors,
    }
}

fn tests(p: &Period, kinds: &Kinds, buckets: &Buckets, repos: &[StatsRepo]) -> Tests {
    let mut out = Tests {
        code_commits: 0,
        with_tests: 0,
        tests_only: 0,
        code_lines: 0,
        test_lines: 0,
        per_bucket_code: vec![0; buckets.0.len()],
        per_bucket_with: vec![0; buckets.0.len()],
        authors: Vec::new(),
        scopes: Vec::new(),
        repos: Vec::new(),
    };
    let mut authors: HashMap<&str, TestShare> = HashMap::new();
    let mut scopes: HashMap<&str, TestShare> = HashMap::new();
    let mut per_repo: Vec<TestShare> = repos
        .iter()
        .map(|r| TestShare {
            name: r.name.clone(),
            ..TestShare::default()
        })
        .collect();
    for (i, c) in p.commits.iter().enumerate() {
        let (mut code, mut test) = (0u64, 0u64);
        let (mut has_code, mut has_test) = (false, false);
        for f in &c.commit.files {
            let added = u64::from(f.added.unwrap_or(0));
            if is_test(&f.path) {
                has_test = true;
                test += added;
            } else if is_code(&f.path) {
                has_code = true;
                code += added;
            }
        }
        if !has_code {
            out.tests_only += u32::from(has_test);
            continue;
        }
        let with = u32::from(has_test);
        let bump = |s: &mut TestShare| {
            s.code_commits += 1;
            s.with_tests += with;
            s.code_lines += code;
            s.test_lines += test;
        };
        out.code_commits += 1;
        out.with_tests += with;
        out.code_lines += code;
        out.test_lines += test;
        let b = buckets.index(c.day);
        out.per_bucket_code[b] += 1;
        out.per_bucket_with[b] += with;
        bump(authors.entry(&c.person).or_insert_with(|| TestShare {
            name: c.name.clone(),
            email: c.email.clone(),
            me: c.me,
            ..TestShare::default()
        }));
        bump(&mut per_repo[c.repo]);
        if let Some((_, names)) = &kinds[i] {
            for name in names {
                bump(scopes.entry(name).or_insert_with(|| TestShare {
                    name: name.clone(),
                    ..TestShare::default()
                }));
            }
        }
    }
    let sorted = |map: HashMap<&str, TestShare>, max: usize| {
        let mut list: Vec<TestShare> = map.into_values().collect();
        list.sort_by(|a, b| {
            b.code_commits
                .cmp(&a.code_commits)
                .then_with(|| a.name.cmp(&b.name))
        });
        let mut kept: Vec<TestShare> = Vec::new();
        for (i, s) in list.into_iter().enumerate() {
            if i < max || s.me {
                kept.push(s);
            }
        }
        kept
    };
    out.authors = sorted(authors, LISTED_MAX);
    out.scopes = sorted(scopes, SCOPES_MAX);
    out.repos = per_repo;
    out
}

/// Weekday (Monday 0) and hour of a time in a time zone `tz` minutes east of UTC.
pub fn weekday_hour(time: i64, tz: i32) -> (usize, usize) {
    let local = time + i64::from(tz) * 60;
    let day = local.div_euclid(DAY);
    // 1970-01-01 was a Thursday.
    let weekday = (day + 3).rem_euclid(7) as usize;
    let hour = (local.rem_euclid(DAY) / 3600) as usize;
    (weekday, hour)
}

/// The viewer's offset (minutes east of UTC) at `time`, from the changes their clock knows:
/// (from when, offset), oldest first. Before the first change, the first offset; with none,
/// `fallback`.
pub fn local_offset(changes: &[(i64, i32)], fallback: i32, time: i64) -> i32 {
    match changes.partition_point(|(from, _)| *from <= time) {
        0 => changes.first().map_or(fallback, |c| c.1),
        i => changes[i - 1].1,
    }
}

fn rhythm(p: &Period, local: impl Fn(i64) -> i32) -> Rhythm {
    let cell = |time: i64, tz: i32| {
        let (weekday, hour) = weekday_hour(time, tz);
        weekday * 24 + hour
    };
    let mut team = vec![0u32; 7 * 24];
    let mut team_own = vec![0u32; 7 * 24];
    let mut people: HashMap<&str, PersonRhythm> = HashMap::new();
    let mut zones: BTreeMap<i32, u32> = BTreeMap::new();
    for c in &p.commits {
        let here = cell(c.commit.time, local(c.commit.time));
        let own = cell(c.commit.time, c.commit.tz);
        team[here] += 1;
        team_own[own] += 1;
        *zones.entry(c.commit.tz).or_default() += 1;
        let person = people.entry(&c.person).or_insert_with(|| PersonRhythm {
            name: c.name.clone(),
            email: c.email.clone(),
            me: false,
            commits: 0,
            grid: vec![0; 7 * 24],
            grid_own: vec![0; 7 * 24],
        });
        person.me |= c.me;
        person.commits += 1;
        person.grid[here] += 1;
        person.grid_own[own] += 1;
    }
    let mut list: Vec<PersonRhythm> = people.into_values().collect();
    list.sort_by(|a, b| b.commits.cmp(&a.commits).then_with(|| a.name.cmp(&b.name)));
    let people = list
        .into_iter()
        .enumerate()
        .filter(|(i, p)| *i < PEOPLE_MAX || p.me)
        .map(|(_, p)| p)
        .collect();
    let mut zones: Vec<Zone> = zones
        .into_iter()
        .map(|(minutes, commits)| Zone { minutes, commits })
        .collect();
    zones.sort_by(|a, b| {
        b.commits
            .cmp(&a.commits)
            .then_with(|| a.minutes.cmp(&b.minutes))
    });
    Rhythm {
        team,
        team_own,
        people,
        zones,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{Person, Sandbox, git_ok};
    use std::path::{Path, PathBuf};

    const OLGA: Person = ("Olga", "olga@example.com");
    const IVAN: Person = ("Ivan", "ivan@example.com");
    /// Monday 2026-11-02 00:00 UTC.
    const MON: i64 = 1_793_577_600;
    const H: i64 = 3600;

    #[test]
    fn reads_types_scopes_and_test_files() {
        assert_eq!(
            conventional("feat(rail, Stats)!: x"),
            Some(("feat".into(), vec!["rail".into(), "stats".into()]))
        );
        assert_eq!(conventional("Hotfix: y"), Some(("fix".into(), vec![])));
        assert_eq!(
            conventional("tests(api): z"),
            Some(("test".into(), vec!["api".into()]))
        );
        assert_eq!(conventional("Revert \"feat: x\""), None);
        assert_eq!(conventional("Update README.md"), None);
        assert_eq!(conventional("fix(api: broken"), None);
        assert_eq!(reverted_subject("Revert \"feat: x\""), Some("feat: x"));
        assert_eq!(
            reverted_subject("revert: \"feat(drop)!: urls\": lesson"),
            Some("feat(drop)!: urls")
        );
        assert_eq!(
            reverted_subject("Revert \"Revert \"fix: y (#12)\"\" (#14)"),
            Some("Revert \"fix: y (#12)\"")
        );
        assert_eq!(reverted_subject("feat: say \"revert\""), None);

        for test in [
            "src/modules/scholarly/tests/test_api.py",
            "app/test_views.py",
            "pkg/run_test.go",
            "src/api/debts.test.js",
            "src/access/pages.spec.tsx",
            "__tests__/x.js",
            "src/main/java/FooTest.java",
            "conftest.py",
        ] {
            assert!(is_test(test), "{test} is a test");
            assert!(!is_code(test), "{test} is not counted as code");
        }
        for code in [
            "src/api/debts.js",
            "manage.py",
            "src/lib.rs",
            "src/Latest.tsx",
        ] {
            assert!(!is_test(code), "{code} is not a test");
            assert!(is_code(code), "{code} is code");
        }
        for neither in [
            "README.md",
            "app/migrations/0001_initial.py",
            "package-lock.json",
        ] {
            assert!(!is_code(neither), "{neither} is not code");
        }
        // Wednesday 2026-12-02 09:00 UTC is 11:00 at +0200, and Tuesday 23:00 at -1000.
        assert_eq!(weekday_hour(1_796_202_000, 120), (2, 11));
        assert_eq!(weekday_hour(1_796_202_000, -600), (1, 23));
        // Kyiv: +0200, summer time from 2026-03-29 01:00 UTC, back on 2026-10-25 01:00 UTC.
        let kyiv = [(0, 120), (1_774_746_000, 180), (1_792_890_000, 120)];
        assert_eq!(local_offset(&kyiv, 0, 1_774_745_999), 120);
        assert_eq!(local_offset(&kyiv, 0, 1_780_000_000), 180);
        assert_eq!(local_offset(&kyiv, 0, 1_796_202_000), 120);
        assert_eq!(
            local_offset(&kyiv[1..], 0, 0),
            180,
            "before the first change"
        );
        assert_eq!(local_offset(&[], 60, 0), 60);
    }

    fn with_origin(sb: &Sandbox, name: &str) -> PathBuf {
        let origin = sb.bare(&format!("{name}.git"));
        let repo = sb.repo(name);
        git_ok(
            &repo,
            &["remote", "add", "origin", origin.to_str().unwrap()],
        );
        repo
    }

    fn stats_repo(name: &str, path: &Path) -> StatsRepo {
        StatsRepo {
            id: path.join(".git").to_string_lossy().into_owned(),
            name: name.into(),
            path: path.to_path_buf(),
        }
    }

    #[test]
    fn finds_types_coupling_fixes_tests_and_rhythm() {
        let sb = Sandbox::new();
        let repo = with_origin(&sb, "r");
        let at = |day: i64, hour: i64| (MON + day * DAY + hour * H, "+0200");
        let feat_a = sb.commit_at(
            &repo,
            &[
                ("src/api/a.py", "def a():\n    return 1\n"),
                ("tests/test_a.py", "def test_a():\n    assert a() == 1\n"),
            ],
            "feat(api): add a\n\ntime: 2h",
            at(0, 10),
            Some(OLGA),
        );
        sb.commit_at(
            &repo,
            &[("src/api/a.py", "def a():\n    return 2\n")],
            "fix(api): a returns 2",
            at(1, 9),
            Some(IVAN),
        );
        let feat_b = sb.commit_at(
            &repo,
            &[
                ("src/ui/b.ts", "export const b = 1;\n"),
                ("src/api/a.py", "def a():\n    return b()\n"),
            ],
            "feat(ui,api): b\n\ntime: 1h",
            at(2, 20),
            Some(OLGA),
        );
        sb.commit_at(
            &repo,
            &[
                ("src/ui/b.ts", ""),
                ("src/api/a.py", "def a():\n    return 2\n"),
            ],
            &format!("Revert \"feat(ui,api): b\"\n\nThis reverts commit {feat_b}."),
            at(3, 8),
            None,
        );
        sb.commit_at(
            &repo,
            &[
                ("src/api/a.py", "def a():\n    return 3\n"),
                ("tests/test_a.py", "def test_a():\n    assert a() == 3\n"),
            ],
            "feat(api): c",
            at(4, 10),
            Some(OLGA),
        );
        sb.commit_at(
            &repo,
            &[("README.md", "read me\n")],
            "docs: readme",
            at(5, 10),
            Some(OLGA),
        );
        sb.commit_at(
            &repo,
            &[
                ("src/api/a.py", "def a():\n    return 4\n"),
                ("tests/test_a.py", "def test_a():\n    assert a() == 4\n"),
            ],
            "chore: a and its test",
            at(6, 10),
            Some(OLGA),
        );
        // Nine days after the last feature commit, too late to be a quick fix; at -0500.
        sb.commit_at(
            &repo,
            &[("src/api/a.py", "def a():\n    return 5\n")],
            "fix(api): late",
            (MON + 13 * DAY + 10 * H, "-0500"),
            Some(IVAN),
        );
        git_ok(&repo, &["push", "-q", "origin", "main"]);
        let store = Store::in_memory();
        let repos = [stats_repo("r", &repo)];
        let p = patterns(&store, &repos, 60, 120, &[], MON + 30 * DAY).unwrap();

        assert_eq!(p.period.commits, 8, "the initial commit is years older");
        assert_eq!(p.period.unit, super::super::Unit::Week);
        let kinds: Vec<(&str, u32)> = p
            .types
            .kinds
            .iter()
            .map(|k| (k.name.as_str(), k.commits))
            .collect();
        assert_eq!(
            kinds,
            [
                ("feat", 3),
                ("fix", 2),
                ("docs", 1),
                ("refactor", 0),
                ("test", 0),
                ("chore", 1),
                ("other", 0),
                ("no type", 1)
            ]
        );
        let api = &p.types.scopes[0];
        assert_eq!(
            (
                api.name.as_str(),
                api.commits,
                api.feats,
                api.fixes,
                api.timed
            ),
            ("api", 5, 3, 2, 2)
        );
        assert!(
            (api.hours - 2.5).abs() < 1e-9,
            "half of the commit with two scopes"
        );
        assert_eq!(p.types.scopes[1].name, "ui");
        assert_eq!(p.types.scoped, 5);

        assert_eq!(
            p.coupling.files.len(),
            1,
            "only one pair changed together 3 times"
        );
        let pair = &p.coupling.files[0];
        assert_eq!(
            (pair.a.path.as_str(), pair.b.path.as_str()),
            ("src/api/a.py", "tests/test_a.py")
        );
        assert_eq!((pair.shared, pair.a.changes, pair.b.changes), (3, 7, 3));
        assert!(!pair.by_day);
        assert_eq!(p.coupling.folders[0].a.path, "src/api/");
        assert_eq!(p.coupling.folders[0].b.path, "tests/");

        let f = &p.fixes;
        assert_eq!(
            (f.feats, f.fixes, f.feats_fixed, f.quick_count),
            (3, 2, 1, 1)
        );
        assert_eq!(f.quick[0].feat.oid, feat_a);
        assert_eq!(f.quick[0].fix.author, "Ivan");
        assert_eq!(f.quick[0].files, ["src/api/a.py"]);
        assert_eq!(f.revert_count, 1);
        assert_eq!(f.reverts[0].reverted.as_ref().unwrap().oid, feat_b);
        let olga = f.authors.iter().find(|a| a.name == "Olga").unwrap();
        assert_eq!((olga.feats, olga.fixed, olga.reverted), (3, 1, 1));
        let ivan = f.authors.iter().find(|a| a.name == "Ivan").unwrap();
        assert_eq!(ivan.fixes, 2);

        let t = &p.tests;
        assert_eq!((t.code_commits, t.with_tests, t.tests_only), (7, 3, 0));
        let olga = t.authors.iter().find(|a| a.name == "Olga").unwrap();
        assert_eq!((olga.code_commits, olga.with_tests), (4, 3));
        assert_eq!(t.scopes[0].name, "api");
        assert_eq!((t.scopes[0].code_commits, t.scopes[0].with_tests), (5, 2));
        assert_eq!(t.per_bucket_code.iter().sum::<u32>(), 7);

        let r = &p.rhythm;
        assert_eq!(r.team.iter().sum::<u32>(), 8);
        assert_eq!(r.team[12], 1, "Monday noon at +0200");
        assert_eq!(r.team[2 * 24 + 22], 1, "Wednesday 22:00");
        assert_eq!(
            r.team[6 * 24 + 12],
            2,
            "the Sunday chore, and the late fix at noon here"
        );
        assert_eq!(r.team_own[6 * 24 + 5], 1, "Sunday 05:00 at -0500");
        assert_eq!(r.team_own[12], 1);
        assert_eq!(r.people[0].grid.iter().sum::<u32>(), 5);
        assert_eq!(
            (r.people[0].name.as_str(), r.people[0].commits),
            ("Olga", 5)
        );
        assert_eq!((r.zones[0].minutes, r.zones[0].commits), (120, 7));
        assert_eq!((r.zones[1].minutes, r.zones[1].commits), (-300, 1));
    }

    #[test]
    fn a_project_couples_files_one_person_changed_in_two_repos_the_same_day() {
        let sb = Sandbox::new();
        let back = with_origin(&sb, "back");
        let front = with_origin(&sb, "front");
        for day in 0..3 {
            let t = (MON + day * DAY + 10 * H, "+0200");
            let later = (t.0 + H, "+0200");
            let n = format!("{day}\n");
            sb.commit_at(
                &back,
                &[("api/views.py", &n)],
                "feat(api): more",
                t,
                Some(OLGA),
            );
            sb.commit_at(
                &front,
                &[("src/api.ts", &n)],
                "feat(api): use it",
                later,
                Some(OLGA),
            );
        }
        // Ivan changes the front file on a day of his own: it counts for the file only.
        sb.commit_at(
            &front,
            &[("src/api.ts", "x\n")],
            "fix: x",
            (MON + 11 * H, "+0200"),
            Some(IVAN),
        );
        for r in [&back, &front] {
            git_ok(r, &["push", "-q", "origin", "main"]);
        }
        let store = Store::in_memory();
        let repos = [stats_repo("back", &back), stats_repo("front", &front)];
        let p = patterns(&store, &repos, 60, 120, &[], MON + 30 * DAY).unwrap();
        let pair = p.coupling.files.iter().find(|p| p.by_day).unwrap();
        assert_eq!((pair.a.repo, pair.a.path.as_str()), (0, "api/views.py"));
        assert_eq!((pair.b.repo, pair.b.path.as_str()), (1, "src/api.ts"));
        assert_eq!(pair.shared, 3);
        assert_eq!((pair.a.changes, pair.b.changes), (3, 4));
        let folders = p.coupling.folders.iter().find(|p| p.by_day).unwrap();
        assert_eq!(
            (folders.a.path.as_str(), folders.b.path.as_str()),
            ("api/", "src/")
        );
    }
}
