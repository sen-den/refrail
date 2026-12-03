//! Insights from the code that exists (phase 14), for one repo or a project's repos:
//!
//! - **Survival.** Who wrote the lines still in the trunk (`git blame -w` of its tip), and how
//!   many lines of each quarter are still alive, against how many that quarter wrote.
//! - **Ownership.** Per folder, who holds its lines; the bus factor (the fewest people holding
//!   over half of them); and the folders whose main owner has not committed for a while.
//! - **Growth.** Lines by language and by top folder at the end of each month.
//!
//! Blame takes minutes on a big repo (a file at a time), so it runs in the background
//! ([`job`]) and is cached per file version; the insights count the files read so far. What
//! the trunk's history wrote comes from the Stats cache of each commit's lines.

pub mod blame;
pub mod growth;
pub mod job;
pub mod map;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Instant;

use serde::Serialize;

use self::blame::{Runs, TipFile, skipped};
use self::growth::Delta;
use self::job::Jobs;
use self::map::CodeMap;
use crate::console::Console;
use crate::git::{GitError, git};
use crate::ops::plans;
use crate::refs::{self, Identity};
use crate::stats::{self, StatsRepo, scan};
use crate::store::Store;

/// Authors listed by lines; the rest are summed.
const AUTHORS_MAX: usize = 60;
/// Folders listed, the ones with the most lines.
const FOLDERS_MAX: usize = 40;
/// Owners named per folder.
const FOLDER_OWNERS: usize = 3;
/// Folders deeper than this count toward their ancestor at this depth.
const FOLDER_DEPTH: usize = 2;
/// Series drawn in the growth chart; the rest are summed as "Other".
const SERIES_MAX: usize = 7;
/// An owner whose last commit on the trunk is older than this has "not committed for a while".
pub const STALE_DAYS: u32 = 90;
/// A folder is at risk when its main owner holds at least this share of it and is stale.
const AT_RISK_SHARE: f64 = 0.5;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CodeInsights {
    pub repos: Vec<CodeRepo>,
    /// Lines in the files read so far.
    pub lines: u64,
    /// By lines alive, at most [`AUTHORS_MAX`] plus you.
    pub authors: Vec<Owner>,
    /// The authors not listed: how many, and their lines.
    pub other_authors: u32,
    pub other_lines: u64,
    /// The fewest people holding over half of the lines.
    pub bus_factor: u32,
    /// Per quarter, oldest first.
    pub cohorts: Vec<Cohort>,
    /// The folders with the most lines, at most [`FOLDERS_MAX`].
    pub folders: Vec<FolderOwners>,
    pub growth: Growth,
    pub stale_days: u32,
    pub elapsed_ms: u64,
}

/// What was read of one repo.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CodeRepo {
    pub id: String,
    pub name: String,
    /// The ref read: "origin/dev", or "HEAD" in a repo without origin.
    pub trunk: Option<String>,
    pub tip: Option<String>,
    /// Text files at the tip, and how many have been read (blamed) so far, or failed.
    pub files: u32,
    pub read: u32,
    pub failed: u32,
    /// Months of growth, and how many have been read.
    pub months: u32,
    pub months_read: u32,
    /// The background reading is under way.
    pub running: bool,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Owner {
    pub name: String,
    pub email: String,
    pub me: bool,
    /// Lines alive at the tip.
    pub lines: u64,
    /// Lines the trunk's commits by them added (left-out files aside).
    pub written: u64,
    /// Their last commit on the trunk, milliseconds since the epoch.
    pub last: Option<i64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Cohort {
    /// "2024 Q1".
    pub quarter: String,
    pub alive: u64,
    pub written: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FolderOwners {
    /// Which repo of [`CodeInsights::repos`].
    pub repo: u32,
    pub path: String,
    pub lines: u64,
    /// The biggest holders, with their lines.
    pub owners: Vec<Share>,
    pub bus_factor: u32,
    /// The main owner's last commit on the trunk, milliseconds since the epoch.
    pub owner_last: Option<i64>,
    /// The main owner holds most of it and has not committed for [`STALE_DAYS`].
    pub at_risk: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Share {
    pub name: String,
    pub lines: u64,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Growth {
    /// `YYYY-MM`, oldest first.
    pub months: Vec<String>,
    /// Lines at the end of each month, the biggest first and "Other" last.
    pub languages: Vec<Series>,
    pub folders: Vec<Series>,
    /// Every month of every repo is read.
    pub complete: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Series {
    pub name: String,
    pub values: Vec<u64>,
    /// The series past [`SERIES_MAX`], summed ("4 more").
    pub folded: bool,
}

/// What is known of a repo's tip; read once per tip.
pub struct TipFacts {
    pub tip: String,
    pub trunk: String,
    pub files: Vec<TipFile>,
    /// The snapshot at the end of each month, and the steps between them.
    pub months: Vec<(String, String)>,
    pub steps: Vec<(String, String)>,
    /// Lines the trunk's commits added, per quarter and per author (as committed), and each
    /// author's last commit time (seconds).
    written_quarter: BTreeMap<String, u64>,
    written_by: HashMap<String, u64>,
    last_by: HashMap<String, i64>,
    /// The tree of the tip's files and the history mapped onto it, for the code map.
    tree: map::Tree,
    me: Identity,
    /// `.mailmap` answers so far.
    mapped: Mutex<HashMap<String, (String, String)>>,
}

/// "2024 Q1" of a `YYYY-MM`.
fn quarter(month: &str) -> String {
    let (y, m) = month.split_once('-').unwrap_or(("?", "1"));
    let m: u32 = m.parse().unwrap_or(1);
    format!("{y} Q{}", (m.max(1) - 1) / 3 + 1)
}

/// The quarter of a blame day; "? Q1" when blame gave no time.
fn quarter_of_day(day: u32) -> String {
    if day == 0 {
        return quarter("");
    }
    quarter(&blame::month(i64::from(day) * 86_400))
}

/// The fewest of `holdings` (sorted, biggest first) that together hold over half of `total`.
fn bus_factor(holdings: &[u64], total: u64) -> u32 {
    let mut held = 0;
    for (i, h) in holdings.iter().enumerate() {
        held += h;
        if held * 2 > total {
            return i as u32 + 1;
        }
    }
    holdings.len() as u32
}

/// Insights and their background reading, shared by the app.
pub struct Code {
    store: Arc<Store>,
    facts: Mutex<HashMap<String, Arc<TipFacts>>>,
    jobs: Jobs,
}

impl Code {
    pub fn new(store: Arc<Store>, console: Arc<Console>) -> Code {
        Code {
            jobs: Jobs::new(Arc::clone(&store), console),
            store,
            facts: Mutex::new(HashMap::new()),
        }
    }

    /// The facts of the repo's tip, read now if the tip moved since the last read.
    fn facts(&self, repo: &StatsRepo) -> Result<Arc<TipFacts>, GitError> {
        let (trunk, tip) = match plans::trunk(&repo.path)? {
            Some((t, oid)) => (format!("origin/{t}"), oid),
            None => (
                "HEAD".to_string(),
                git(["rev-parse", "--verify", "HEAD"])
                    .cwd(&repo.path)
                    .text()?
                    .trim()
                    .to_string(),
            ),
        };
        if let Some(f) = lock(&self.facts).get(&repo.id)
            && f.tip == tip
        {
            return Ok(Arc::clone(f));
        }
        let files = blame::tip_files(&repo.path, &tip)?;
        let months = growth::month_ends(&repo.path, &tip)?;
        let empty = blame::empty_tree(&repo.path)?;
        let steps = growth::steps(&months, &empty);
        let oids = scan::since(&repo.path, &[tip.as_str()], 0)?;
        let history = scan::commits(&self.store, &repo.id, &repo.path, &oids)?;
        let mut written_quarter: BTreeMap<String, u64> = BTreeMap::new();
        let mut written_by: HashMap<String, u64> = HashMap::new();
        let mut last_by: HashMap<String, i64> = HashMap::new();
        let tree = map::tree(&files, &history.commits);
        for c in history.commits {
            let added: u64 = c
                .files
                .iter()
                .filter(|f| !skipped(&f.path))
                .map(|f| u64::from(f.added.unwrap_or(0)))
                .sum();
            *written_quarter
                .entry(quarter(&blame::month(c.time)))
                .or_default() += added;
            *written_by.entry(c.author.clone()).or_default() += added;
            let last = last_by.entry(c.author).or_insert(c.time);
            *last = (*last).max(c.time);
        }
        let facts = Arc::new(TipFacts {
            tip,
            trunk,
            files,
            months,
            steps,
            written_quarter,
            written_by,
            last_by,
            tree,
            me: refs::identity(&repo.path).unwrap_or_default(),
            mapped: Mutex::new(HashMap::new()),
        });
        lock(&self.facts).insert(repo.id.clone(), Arc::clone(&facts));
        Ok(facts)
    }

    /// The insights from what has been read so far, starting the background reading of what has
    /// not. Only when no repo can be read is it an error.
    pub fn insights(&self, repos: &[StatsRepo], now: i64) -> Result<CodeInsights, GitError> {
        let started = Instant::now();
        let (read, out_repos) = self.read_all(repos)?;
        let mut insights = aggregate(repos, &read, now);
        insights.repos = out_repos;
        insights.elapsed_ms = started.elapsed().as_millis() as u64;
        Ok(insights)
    }

    /// The code map from what has been read so far, starting the background reading of what has
    /// not, as [`Code::insights`] does.
    pub fn map(&self, repos: &[StatsRepo], now: i64) -> Result<CodeMap, GitError> {
        let started = Instant::now();
        let (read, out_repos) = self.read_all(repos)?;
        let mut m = map::build(repos, &read, out_repos, now);
        m.elapsed_ms = started.elapsed().as_millis() as u64;
        Ok(m)
    }

    /// Each repo's facts and cached reading (None for a repo that could not be read), and what
    /// was read of each. Only when no repo can be read is it an error.
    fn read_all(
        &self,
        repos: &[StatsRepo],
    ) -> Result<(Vec<Option<RepoRead>>, Vec<CodeRepo>), GitError> {
        let mut read: Vec<Option<RepoRead>> = Vec::new();
        let mut out_repos = Vec::new();
        let mut first_error = None;
        for repo in repos {
            match self.read_repo(repo) {
                Ok(r) => {
                    out_repos.push(r.summary.clone());
                    read.push(Some(r));
                }
                Err(e) => {
                    out_repos.push(CodeRepo {
                        id: repo.id.clone(),
                        name: repo.name.clone(),
                        trunk: None,
                        tip: None,
                        files: 0,
                        read: 0,
                        failed: 0,
                        months: 0,
                        months_read: 0,
                        running: false,
                        error: Some(e.to_string()),
                    });
                    first_error.get_or_insert(e);
                    read.push(None);
                }
            }
        }
        if let Some(e) = first_error
            && read.iter().all(Option::is_none)
        {
            return Err(e);
        }
        Ok((read, out_repos))
    }

    fn read_repo(&self, repo: &StatsRepo) -> Result<RepoRead, GitError> {
        let facts = self.facts(repo)?;
        let keys: Vec<(&str, &str)> = facts
            .files
            .iter()
            .map(|f| (f.path.as_str(), f.blob.as_str()))
            .collect();
        let cached = self.store.blames(&repo.id, &keys).unwrap_or_default();
        let runs: HashMap<String, Runs> = cached
            .into_iter()
            .filter_map(|(path, json)| serde_json::from_str(&json).ok().map(|r| (path, r)))
            .collect();
        let steps: HashMap<(String, String), Delta> = self
            .store
            .growth_steps(&repo.id, &facts.steps)
            .unwrap_or_default()
            .into_iter()
            .filter_map(|(k, json)| serde_json::from_str(&json).ok().map(|d| (k, d)))
            .collect();
        let failed = self.jobs.failed(&repo.id, &facts.tip);
        let missing_files: Vec<TipFile> = facts
            .files
            .iter()
            .filter(|f| !runs.contains_key(&f.path) && !failed.contains(&f.path))
            .cloned()
            .collect();
        let missing_steps: Vec<(String, String)> = facts
            .steps
            .iter()
            .filter(|s| !steps.contains_key(*s) && !failed.contains(&job::step_key(&s.0, &s.1)))
            .cloned()
            .collect();
        let failed_files = facts
            .files
            .iter()
            .filter(|f| failed.contains(&f.path))
            .count();
        let running = if missing_files.is_empty() && missing_steps.is_empty() {
            self.jobs.running(&repo.id, &facts.tip)
        } else {
            self.jobs
                .start(repo, &facts.tip, missing_steps, missing_files);
            true
        };
        // Mailmap the authors not asked about yet.
        let contacts: HashSet<&String> = runs
            .values()
            .flatten()
            .map(|(a, _, _)| a)
            .chain(facts.written_by.keys())
            .collect();
        {
            let mut mapped = lock(&facts.mapped);
            let new: Vec<&str> = contacts
                .into_iter()
                .filter(|c| !mapped.contains_key(*c))
                .map(String::as_str)
                .collect();
            if !new.is_empty() {
                mapped.extend(scan::mailmap(&repo.path, &new));
            }
        }
        Ok(RepoRead {
            summary: CodeRepo {
                id: repo.id.clone(),
                name: repo.name.clone(),
                trunk: Some(facts.trunk.clone()),
                tip: Some(facts.tip.clone()),
                files: facts.files.len() as u32,
                read: runs.len() as u32,
                failed: failed_files as u32,
                months: facts.months.len() as u32,
                months_read: months_read(&facts, &steps),
                running,
                error: None,
            },
            facts,
            runs,
            steps,
        })
    }
}

/// One repo's part: its facts and what the cache holds.
struct RepoRead {
    summary: CodeRepo,
    facts: Arc<TipFacts>,
    runs: HashMap<String, Runs>,
    steps: HashMap<(String, String), Delta>,
}

/// Months whose snapshot can be counted: up to the first step not read yet.
fn months_read(facts: &TipFacts, steps: &HashMap<(String, String), Delta>) -> u32 {
    let mut base: Option<&String> = None;
    let mut count = 0;
    let mut step = facts.steps.iter();
    let mut next = step.next();
    for (_, oid) in &facts.months {
        if base != Some(oid) {
            match next {
                Some(s) if &s.1 == oid && steps.contains_key(s) => {
                    next = step.next();
                    base = Some(oid);
                }
                _ => break,
            }
        }
        count += 1;
    }
    count
}

/// A person across the repos, as `.mailmap` names them: (key, name, email).
fn person(facts: &TipFacts, contact: &str) -> (String, String, String) {
    let (name, email) = lock(&facts.mapped)
        .get(contact)
        .cloned()
        .unwrap_or_else(|| (contact.to_string(), String::new()));
    let key = if name.is_empty() {
        email.to_lowercase()
    } else {
        name.to_lowercase()
    };
    (key, name, email)
}

fn aggregate(repos: &[StatsRepo], read: &[Option<RepoRead>], now: i64) -> CodeInsights {
    let mut owners: HashMap<String, Owner> = HashMap::new();
    let mut alive_quarter: BTreeMap<String, u64> = BTreeMap::new();
    let mut written_quarter: BTreeMap<String, u64> = BTreeMap::new();
    // (repo, folder) → person → lines
    let mut folders: HashMap<(usize, String), HashMap<String, u64>> = HashMap::new();
    let mut total = 0u64;
    for (index, r) in read.iter().enumerate() {
        let Some(r) = r else { continue };
        let facts = &r.facts;
        let owner = |owners: &mut HashMap<String, Owner>, contact: &str| -> String {
            let (key, name, email) = person(facts, contact);
            let me = stats::is_me(&facts.me, &name, &email);
            let o = owners.entry(key.clone()).or_insert_with(|| Owner {
                name,
                email,
                me,
                lines: 0,
                written: 0,
                last: None,
            });
            o.me |= me;
            key
        };
        for (path, runs) in &r.runs {
            let dirs: Vec<String> = {
                let parts: Vec<&str> = path.split('/').collect();
                (1..parts.len().min(FOLDER_DEPTH + 1))
                    .map(|d| parts[..d].join("/"))
                    .collect()
            };
            for (contact, day, lines) in runs {
                let lines = u64::from(*lines);
                let key = owner(&mut owners, contact);
                owners.get_mut(&key).expect("just added").lines += lines;
                total += lines;
                *alive_quarter.entry(quarter_of_day(*day)).or_default() += lines;
                for dir in &dirs {
                    *folders
                        .entry((index, dir.clone()))
                        .or_default()
                        .entry(key.clone())
                        .or_default() += lines;
                }
            }
        }
        for (q, n) in &facts.written_quarter {
            *written_quarter.entry(q.clone()).or_default() += n;
        }
        for (contact, n) in &facts.written_by {
            let key = owner(&mut owners, contact);
            let o = owners.get_mut(&key).expect("just added");
            o.written += n;
            if let Some(t) = facts.last_by.get(contact) {
                o.last = Some(o.last.unwrap_or(0).max(t * 1000));
            }
        }
    }

    let stale_before = (now - i64::from(STALE_DAYS) * 86_400) * 1000;
    let mut folder_list: Vec<FolderOwners> = folders
        .into_iter()
        .map(|((repo, path), holders)| {
            let mut holders: Vec<(String, u64)> = holders.into_iter().collect();
            holders.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
            let lines: u64 = holders.iter().map(|(_, n)| n).sum();
            let counts: Vec<u64> = holders.iter().map(|(_, n)| *n).collect();
            let main = holders.first().and_then(|(k, _)| owners.get(k));
            let owner_last = main.and_then(|o| o.last);
            let share = holders
                .first()
                .map_or(0.0, |(_, n)| *n as f64 / lines.max(1) as f64);
            FolderOwners {
                repo: repo as u32,
                path,
                lines,
                owners: holders
                    .iter()
                    .take(FOLDER_OWNERS)
                    .map(|(k, n)| Share {
                        name: owners.get(k).map_or_else(|| k.clone(), |o| o.name.clone()),
                        lines: *n,
                    })
                    .collect(),
                bus_factor: bus_factor(&counts, lines),
                owner_last,
                at_risk: share >= AT_RISK_SHARE && owner_last.is_none_or(|t| t < stale_before),
            }
        })
        .collect();
    folder_list.sort_by(|a, b| b.lines.cmp(&a.lines).then_with(|| a.path.cmp(&b.path)));
    folder_list.truncate(FOLDERS_MAX);

    let mut authors: Vec<Owner> = owners
        .into_values()
        .filter(|o| o.lines > 0 || o.written > 0)
        .collect();
    authors.sort_by(|a, b| {
        b.lines
            .cmp(&a.lines)
            .then_with(|| b.written.cmp(&a.written))
            .then_with(|| a.name.cmp(&b.name))
    });
    let counts: Vec<u64> = authors.iter().map(|o| o.lines).collect();
    let bus = bus_factor(&counts, total);
    let mut listed = Vec::new();
    let (mut other_authors, mut other_lines) = (0, 0);
    for (i, a) in authors.into_iter().enumerate() {
        if i < AUTHORS_MAX || a.me {
            listed.push(a);
        } else {
            other_authors += 1;
            other_lines += a.lines;
        }
    }

    let quarters: std::collections::BTreeSet<&String> =
        alive_quarter.keys().chain(written_quarter.keys()).collect();
    let cohorts = quarters
        .into_iter()
        .map(|q| Cohort {
            quarter: q.clone(),
            alive: alive_quarter.get(q).copied().unwrap_or(0),
            written: written_quarter.get(q).copied().unwrap_or(0),
        })
        .collect();

    CodeInsights {
        repos: Vec::new(),
        lines: total,
        authors: listed,
        other_authors,
        other_lines,
        bus_factor: bus,
        cohorts,
        folders: folder_list,
        growth: growth_series(repos, read),
        stale_days: STALE_DAYS,
        elapsed_ms: 0,
    }
}

/// The lines at the end of each month over every repo, from the earliest first month to the
/// latest; a repo counts nothing before its first month and keeps its last month's lines after.
/// A repo whose steps are not all read yet counts up to the first missing one.
fn growth_series(repos: &[StatsRepo], read: &[Option<RepoRead>]) -> Growth {
    let project = repos.len() > 1;
    // Per repo: month → (languages, folders) totals.
    let mut per_repo: Vec<BTreeMap<String, Delta>> = Vec::new();
    let mut complete = true;
    for (index, r) in read.iter().enumerate() {
        let Some(r) = r else {
            per_repo.push(BTreeMap::new());
            continue;
        };
        let mut totals = Delta::default();
        let mut by_month = BTreeMap::new();
        let mut base: Option<&String> = None;
        let mut steps = r.facts.steps.iter();
        let mut next = steps.next();
        for (month, oid) in &r.facts.months {
            if base != Some(oid) {
                let delta = match next {
                    Some(s) if &s.1 == oid => r.steps.get(s),
                    _ => None,
                };
                let Some(delta) = delta else {
                    complete = false;
                    break;
                };
                for (k, v) in &delta.languages {
                    *totals.languages.entry(k.clone()).or_default() += v;
                }
                for (k, v) in &delta.folders {
                    let key = if project {
                        format!("{}/{k}", repos[index].name)
                    } else {
                        k.clone()
                    };
                    *totals.folders.entry(key).or_default() += v;
                }
                next = steps.next();
                base = Some(oid);
            }
            by_month.insert(month.clone(), totals.clone());
        }
        per_repo.push(by_month);
    }
    let months: Vec<String> = {
        let all: std::collections::BTreeSet<&String> =
            per_repo.iter().flat_map(|m| m.keys()).collect();
        match (all.first(), all.last()) {
            (Some(first), Some(last)) => {
                let mut out = vec![(*first).clone()];
                while out.last().is_some_and(|m| m != *last) {
                    let m = growth_next(out.last().expect("not empty"));
                    out.push(m);
                }
                out
            }
            _ => Vec::new(),
        }
    };
    // Each month's totals summed over the repos.
    let mut languages: BTreeMap<String, Vec<u64>> = BTreeMap::new();
    let mut folders: BTreeMap<String, Vec<u64>> = BTreeMap::new();
    for by_month in &per_repo {
        let mut last: Option<&Delta> = None;
        for (i, month) in months.iter().enumerate() {
            if let Some(d) = by_month.get(month) {
                last = Some(d);
            }
            // Before a repo's first month nothing; after its last read month, the last totals.
            let Some(d) = last else { continue };
            for (k, v) in &d.languages {
                languages
                    .entry(k.clone())
                    .or_insert_with(|| vec![0; months.len()])[i] += (*v).max(0) as u64;
            }
            for (k, v) in &d.folders {
                folders
                    .entry(k.clone())
                    .or_insert_with(|| vec![0; months.len()])[i] += (*v).max(0) as u64;
            }
        }
    }
    Growth {
        languages: top_series(languages),
        folders: top_series(folders),
        months,
        complete,
    }
}

fn growth_next(month: &str) -> String {
    let (y, m) = month.split_once('-').unwrap_or(("1970", "01"));
    let (y, m): (i64, u32) = (y.parse().unwrap_or(1970), m.parse().unwrap_or(1));
    if m == 12 {
        format!("{:04}-01", y + 1)
    } else {
        format!("{y:04}-{:02}", m + 1)
    }
}

/// The biggest [`SERIES_MAX`] series by their last value, and the rest summed as "N more".
fn top_series(all: BTreeMap<String, Vec<u64>>) -> Vec<Series> {
    let mut series: Vec<Series> = all
        .into_iter()
        .map(|(name, values)| Series {
            name,
            values,
            folded: false,
        })
        .filter(|s| s.values.iter().any(|v| *v > 0))
        .collect();
    series.sort_by(|a, b| {
        b.values
            .last()
            .cmp(&a.values.last())
            .then_with(|| a.name.cmp(&b.name))
    });
    if series.len() <= SERIES_MAX + 1 {
        return series;
    }
    let rest = series.split_off(SERIES_MAX);
    let mut other = vec![0; rest[0].values.len()];
    for s in &rest {
        for (o, v) in other.iter_mut().zip(&s.values) {
            *o += v;
        }
    }
    series.push(Series {
        name: format!("{} more", rest.len()),
        values: other,
        folded: true,
    });
    series
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{Sandbox, git_ok};

    /// Asks until the background reading is done.
    fn settled(code: &Code, repos: &[StatsRepo], now: i64) -> CodeInsights {
        for _ in 0..600 {
            let i = code.insights(repos, now).unwrap();
            if i.repos.iter().all(|r| !r.running) {
                return i;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        panic!("the reading did not finish");
    }

    #[test]
    fn reads_survival_ownership_and_growth_in_the_background() {
        let sb = Sandbox::new();
        let origin = sb.bare("origin.git");
        let repo = sb.repo("r");
        std::fs::create_dir_all(repo.join("api/v1")).unwrap();
        std::fs::create_dir_all(repo.join("web")).unwrap();
        git_ok(
            &repo,
            &["remote", "add", "origin", origin.to_str().unwrap()],
        );
        // Olga writes three lines in api, Test two in web; Test then rewrites one of Olga's.
        std::fs::write(repo.join("api/v1/views.py"), "a\nb\nc\n").unwrap();
        git_ok(&repo, &["add", "."]);
        sb.git_timed(
            &repo,
            &[
                "-c",
                "user.name=Olga",
                "-c",
                "user.email=olga@example.com",
                "commit",
                "-q",
                "-m",
                "feat: views",
            ],
        );
        sb.commit(&repo, "web/app.ts", "feat: app");
        std::fs::write(repo.join("web/app.ts"), "feat: app\nmore\n").unwrap();
        std::fs::write(repo.join("api/v1/views.py"), "a\nB\nc\n").unwrap();
        std::fs::write(repo.join("package-lock.json"), "{\n}\n").unwrap();
        git_ok(&repo, &["add", "."]);
        sb.git_timed(&repo, &["commit", "-q", "-m", "feat: more"]);
        git_ok(&repo, &["branch", "dev"]);
        git_ok(&repo, &["push", "-q", "origin", "dev"]);
        git_ok(&repo, &["fetch", "-q", "origin"]);
        git_ok(&repo, &["config", "user.name", "Test"]);
        git_ok(&repo, &["config", "user.email", "test@example.com"]);

        let store = Arc::new(Store::in_memory());
        let console = Arc::new(Console::new(Box::new(|_| {})));
        let code = Code::new(Arc::clone(&store), Arc::clone(&console));
        let repos = [StatsRepo {
            id: "r".into(),
            name: "r".into(),
            path: repo.clone(),
        }];
        let now = 1_700_000_000 + 30 * 86_400;
        let i = settled(&code, &repos, now);
        let r = &i.repos[0];
        assert_eq!(r.trunk.as_deref(), Some("origin/dev"));
        assert_eq!(
            (r.files, r.read, r.failed),
            (3, 3, 0),
            "README, views.py and app.ts; no lock file"
        );
        assert_eq!(r.months_read, r.months);
        assert!(i.growth.complete);

        // README (1 line, Test), views.py (2 Olga, 1 Test), app.ts (2 Test).
        assert_eq!(i.lines, 6);
        let by: HashMap<&str, &Owner> = i.authors.iter().map(|o| (o.name.as_str(), o)).collect();
        assert_eq!(by["Test"].lines, 4);
        assert!(by["Test"].me);
        assert_eq!(by["Olga"].lines, 2);
        assert_eq!(by["Olga"].written, 3);
        assert_eq!(i.bus_factor, 1);
        assert_eq!(i.cohorts.len(), 1);
        assert_eq!(i.cohorts[0].quarter, "2023 Q4");
        assert_eq!(i.cohorts[0].alive, 6);
        // Written: README 1, views 3, app 1, then +1 app and +1 views (the lock file left out).
        assert_eq!(i.cohorts[0].written, 7);

        let api = i.folders.iter().find(|f| f.path == "api").unwrap();
        assert_eq!(api.lines, 3);
        assert_eq!(api.owners[0].name, "Olga");
        assert_eq!(api.bus_factor, 1);
        assert!(!api.at_risk, "Olga committed a month ago");
        assert!(i.folders.iter().any(|f| f.path == "api/v1"));
        // Seen half a year later, Olga has not committed for a while.
        let later = settled(&code, &repos, now + 200 * 86_400);
        assert!(
            later
                .folders
                .iter()
                .find(|f| f.path == "api")
                .unwrap()
                .at_risk
        );

        assert_eq!(i.growth.months, ["2023-11"]);
        let python = i
            .growth
            .languages
            .iter()
            .find(|s| s.name == "Python")
            .unwrap();
        assert_eq!(python.values, [3]);
        let web = i.growth.folders.iter().find(|s| s.name == "web").unwrap();
        assert_eq!(web.values, [2]);

        // A second look reads nothing again.
        assert!(!code.jobs.running("r", r.tip.as_deref().unwrap()));
        assert_eq!(settled(&code, &repos, now).lines, 6);
    }

    #[test]
    fn maps_the_tree_its_lines_by_person_and_month_and_the_commits() {
        let sb = Sandbox::new();
        let origin = sb.bare("origin.git");
        let repo = sb.repo("r");
        git_ok(
            &repo,
            &["remote", "add", "origin", origin.to_str().unwrap()],
        );
        let t0 = 1_700_000_000; // 2023-11-14
        let olga = Some(("Olga", "olga@example.com"));
        let ivan = Some(("Ivan", "ivan@example.com"));
        sb.commit_at(
            &repo,
            &[("api/views.py", "a\nb\nc\n"), ("api/urls.py", "u\n")],
            "feat: api",
            (t0, "+0200"),
            olga,
        );
        // Ivan rewrites a line of Olga's and writes the web client and the README (a doc).
        sb.commit_at(
            &repo,
            &[
                ("api/views.py", "a\nb\nC\n"),
                ("web/app.ts", "x\ny\n"),
                ("README.md", "readme\n"),
            ],
            "feat: web",
            (t0 + 40 * 86_400, "+0200"),
            ivan,
        );
        // A file since deleted counts toward its folder.
        sb.commit_at(
            &repo,
            &[("api/old.py", "o\n"), ("web/app.ts", "x\ny\nz\n")],
            "feat: old",
            (t0 + 41 * 86_400, "+0200"),
            ivan,
        );
        sb.commit_at(
            &repo,
            &[("api/old.py", ""), ("api/urls.py", "u\nv\n")],
            "refactor: no old",
            (t0 + 42 * 86_400, "+0200"),
            ivan,
        );
        git_ok(&repo, &["branch", "dev"]);
        git_ok(&repo, &["push", "-q", "origin", "dev"]);
        git_ok(&repo, &["fetch", "-q", "origin"]);

        let code = Code::new(
            Arc::new(Store::in_memory()),
            Arc::new(Console::new(Box::new(|_| {}))),
        );
        let repos = [StatsRepo {
            id: "r".into(),
            name: "r".into(),
            path: repo.clone(),
        }];
        let now = t0 + 60 * 86_400; // 2024-01
        settled(&code, &repos, now);
        let m = code.map(&repos, now).unwrap();
        assert_eq!(m.roots, [Some(0)]);
        assert_eq!(
            (m.first_day, m.today),
            (19_675, 19_735),
            "2023-11-14 and 60 days on"
        );
        let nodes: Vec<(i32, &str, bool, u32)> = m
            .nodes
            .iter()
            .map(|n| (n.parent, n.name.as_str(), n.file, n.lines))
            .collect();
        assert_eq!(
            nodes,
            [
                (-1, "r", false, 0),
                (0, "README.md", true, 1),
                (0, "api", false, 0),
                (2, "urls.py", true, 2),
                (2, "views.py", true, 3),
                (0, "web", false, 0),
                (5, "app.ts", true, 3),
            ]
        );
        // Ivan holds 1 line of views.py, 1 of urls.py, app.ts and the README: 6; Olga 3.
        let people: Vec<(&str, u64, u32)> = m
            .people
            .iter()
            .map(|p| (p.name.as_str(), p.lines, p.commits))
            .collect();
        assert_eq!(people, [("Ivan", 6, 3), ("Olga", 3, 1)]);
        // views.py: Ivan's line of 40 days on, Olga's two of the first day.
        assert_eq!(m.nodes[4].runs.as_deref(), Some(&[0, 40, 1, 1, 0, 2][..]));
        assert!(m.nodes[2].runs.is_none(), "a folder has none");
        let commits: Vec<(u32, &[u32])> = m
            .commits
            .iter()
            .map(|c| (c.person, c.nodes.as_slice()))
            .collect();
        assert_eq!(
            commits,
            [
                (1, &[3, 4][..]),
                (0, &[4, 6][..]),
                (0, &[2, 6][..]),
                (0, &[2, 3][..]),
            ],
            "the README is a doc; the deleted old.py counts toward api"
        );
    }

    #[test]
    fn counts_the_bus_factor_and_quarters() {
        assert_eq!(bus_factor(&[60, 30, 10], 100), 1);
        assert_eq!(bus_factor(&[50, 30, 20], 100), 2, "half is not over half");
        assert_eq!(bus_factor(&[], 0), 0);
        assert_eq!(quarter("2024-01"), "2024 Q1");
        assert_eq!(quarter("2024-06"), "2024 Q2");
        assert_eq!(quarter("2024-12"), "2024 Q4");
    }

    #[test]
    fn keeps_the_biggest_series_and_sums_the_rest() {
        let all: BTreeMap<String, Vec<u64>> = (0..10)
            .map(|i| (format!("s{i}"), vec![0, i * 10]))
            .collect();
        let top = top_series(all);
        assert_eq!(top.len(), SERIES_MAX + 1);
        assert_eq!(top[0].name, "s9");
        let other = top.last().unwrap();
        assert_eq!(other.name, "2 more", "s0 has no lines and is dropped");
        assert!(other.folded && !top[0].folded);
        assert_eq!(other.values, [0, 10 + 20]);
    }
}
