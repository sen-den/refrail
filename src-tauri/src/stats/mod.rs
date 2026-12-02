//! Stats: the branch board ([`board`]), author activity, `time:` totals and hotspots
//! ([`summary`]).
//!
//! A period's commits are the ones on origin's branches (in a repo without origin, its local
//! branches), merges left out, authored on one of the period's days in the viewer's time zone.
//! A period is the last N days or all time (from the first commit's day). What a commit changed
//! takes a diff to read, so it is read once and cached in the store per commit; a period seen
//! before costs one `git rev-list`. A rebased or cherry-picked commit keeps its author, author
//! time and subject, so copies with all three equal count once.
//!
//! The charts group a period's days by day up to three months, by week up to a year, and by
//! month beyond; the `time:` table by week, month and year in the same steps.
//!
//! A project's stats (phase 13) read several repos as one: a person is one row across them by
//! the name `.mailmap` gives in each, and every count also keeps its split by repo.

pub mod board;
pub mod churn;
pub mod lines;
pub mod patterns;
pub mod scan;
pub mod spent;

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Instant;

use serde::{Deserialize, Serialize};

use crate::git::{self, GitError};
use crate::refs::{self, Identity};
use crate::store::{StatCommit, Store};
use crate::unread;

/// A repo the stats read. `id` names it in the store's cache, `name` in what they show.
#[derive(Debug, Clone, Deserialize)]
pub struct StatsRepo {
    pub id: String,
    pub name: String,
    pub path: PathBuf,
}

const DAY: i64 = 86_400;
/// Longest period in days; 0 asks for all time.
pub const MAX_DAYS: u32 = 366;
/// Periods up to this many days are charted by day, longer ones up to [`MAX_DAYS`] by week.
const DAILY_DAYS: u32 = 92;
/// Authors listed one by one, by commits; the rest are summed as one row. You and anyone with
/// a readable `time:` line are always listed.
const AUTHORS_MAX: usize = 100;
/// Files and folders listed as hotspots.
const HOT_FILES: usize = 50;
const HOT_FOLDERS: usize = 30;
/// Folders deeper than this count toward their ancestor at this depth.
const FOLDER_DEPTH: usize = 2;
/// Unreadable `time:` values given as examples.
const TIME_EXAMPLES: usize = 10;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Summary {
    /// The period's length in days; for all time, from the first commit's day to today.
    pub days: u32,
    /// The period is all time.
    pub all: bool,
    /// The period's first day, a local date (`YYYY-MM-DD`).
    pub first_day: String,
    /// How the charts group the days.
    pub unit: Unit,
    /// The first day of each group the period touches (`YYYY-MM-DD`); the first may come before
    /// `first_day`.
    pub buckets: Vec<String>,
    /// How the `time:` table groups the days: by week, month or year.
    pub time_unit: Unit,
    pub time_buckets: Vec<String>,
    /// Which refs were counted: "origin's branches" or "local branches".
    pub source: String,
    /// Per repo read, in the order asked: one for a repo's own stats.
    pub repos: Vec<RepoTotals>,
    pub commits: u32,
    /// Copies of a commit (rebased or cherry-picked) counted once.
    pub copies: u32,
    /// Commits read from git now; the rest came from the cache.
    pub scanned: u32,
    /// By commits, at most [`AUTHORS_MAX`] of them plus you and anyone with `time:` lines.
    pub authors: Vec<AuthorStats>,
    /// The authors not listed, summed as one row (its name is empty), and how many they are.
    pub others: Option<AuthorStats>,
    pub other_authors: u32,
    /// Lines added and removed per group of [`Summary::buckets`].
    pub added: Vec<u64>,
    pub removed: Vec<u64>,
    pub files: Vec<Hotspot>,
    pub folders: Vec<Hotspot>,
    /// Hours of every `time:` line in the period, and the commits that have one.
    pub hours: f64,
    pub timed: u32,
    /// `time:` values that are not a duration: how many, and a few of them.
    pub unread_times: u32,
    pub time_examples: Vec<TimeExample>,
    pub cache_error: Option<String>,
    pub elapsed_ms: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthorStats {
    /// As `.mailmap` gives them.
    pub name: String,
    pub email: String,
    pub me: bool,
    pub commits: u32,
    /// Commits per group of [`Summary::buckets`].
    pub per_bucket: Vec<u32>,
    pub hours: f64,
    /// Hours per group of [`Summary::time_buckets`].
    pub per_time: Vec<f64>,
    /// Commits with a readable `time:` line.
    pub timed: u32,
    pub added: u64,
    pub removed: u64,
    /// Commits and hours per repo of [`Summary::repos`].
    pub repo_commits: Vec<u32>,
    pub repo_hours: Vec<f64>,
}

/// One repo's share of the period.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RepoTotals {
    pub id: String,
    pub name: String,
    pub commits: u32,
    pub hours: f64,
    /// Commits with a readable `time:` line.
    pub timed: u32,
    pub added: u64,
    pub removed: u64,
    /// Hours per group of [`Summary::time_buckets`].
    pub per_time: Vec<f64>,
    /// Why the repo could not be read; the others are counted all the same.
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Hotspot {
    /// Which repo of [`Summary::repos`] the path is in.
    pub repo: u32,
    pub path: String,
    /// Commits that changed it (for a folder, anything under it).
    pub commits: u32,
    pub added: u64,
    pub removed: u64,
    /// Distinct authors of those commits.
    pub authors: u32,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TimeExample {
    /// Which repo of [`Summary::repos`] the commit is in.
    pub repo: u32,
    pub oid: String,
    pub author: String,
    pub value: String,
}

/// The period's days in the viewer's time zone, ending today. Days are local day numbers: days
/// since 1970-01-01 in that time zone.
#[derive(Debug, Clone, Copy)]
struct Calendar {
    days: u32,
    /// Seconds east of UTC.
    offset: i64,
    /// The first day.
    first: i64,
}

impl Calendar {
    /// The last `days` days.
    fn new(days: u32, offset_minutes: i32, now: i64) -> Calendar {
        let offset = i64::from(offset_minutes) * 60;
        let today = (now + offset).div_euclid(DAY);
        Calendar {
            days,
            offset,
            first: today - i64::from(days) + 1,
        }
    }

    /// From the day of `time` (seconds since the epoch) to today.
    fn since(time: i64, offset_minutes: i32, now: i64) -> Calendar {
        let offset = i64::from(offset_minutes) * 60;
        let today = (now + offset).div_euclid(DAY);
        let first = (time + offset).div_euclid(DAY).min(today);
        Calendar {
            days: (today - first + 1) as u32,
            offset,
            first,
        }
    }

    fn last(&self) -> i64 {
        self.first + i64::from(self.days) - 1
    }

    /// When the first day starts, in seconds since the epoch.
    fn start(&self) -> i64 {
        self.first * DAY - self.offset
    }

    /// The day `time` falls on, if it is in the period.
    fn day(&self, time: i64) -> Option<i64> {
        let d = (time + self.offset).div_euclid(DAY);
        (self.first..=self.last()).contains(&d).then_some(d)
    }

    /// How the charts and the `time:` table group the period's days.
    fn units(&self) -> (Unit, Unit) {
        if self.days <= DAILY_DAYS {
            (Unit::Day, Unit::Week)
        } else if self.days <= MAX_DAYS {
            (Unit::Week, Unit::Month)
        } else {
            (Unit::Month, Unit::Year)
        }
    }
}

/// A span the stats group days by. Weeks start on Monday.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Unit {
    Day,
    Week,
    Month,
    Year,
}

impl Unit {
    /// The first day of the group `day` is in.
    fn start(self, day: i64) -> i64 {
        match self {
            Unit::Day => day,
            // 1970-01-01 was a Thursday.
            Unit::Week => day - (day + 3).rem_euclid(7),
            Unit::Month => {
                let (y, m, _) = civil(day);
                days_from_civil(y, m, 1)
            }
            Unit::Year => days_from_civil(civil(day).0, 1, 1),
        }
    }

    /// The first day of the group after the one starting on `start`.
    fn next(self, start: i64) -> i64 {
        match self {
            Unit::Day => start + 1,
            Unit::Week => start + 7,
            Unit::Month => match civil(start) {
                (y, 12, _) => days_from_civil(y + 1, 1, 1),
                (y, m, _) => days_from_civil(y, m + 1, 1),
            },
            Unit::Year => days_from_civil(civil(start).0 + 1, 1, 1),
        }
    }
}

/// The groups of one unit a period touches, by their first days.
struct Buckets(Vec<i64>);

impl Buckets {
    fn new(unit: Unit, cal: &Calendar) -> Buckets {
        let mut starts = Vec::new();
        let mut start = unit.start(cal.first);
        while start <= cal.last() {
            starts.push(start);
            start = unit.next(start);
        }
        Buckets(starts)
    }

    /// Which group a day of the period is in.
    fn index(&self, day: i64) -> usize {
        self.0.partition_point(|&s| s <= day).saturating_sub(1)
    }

    fn dates(&self) -> Vec<String> {
        self.0.iter().map(|&d| iso(d)).collect()
    }
}

/// Year, month and day of a day number (days since 1970-01-01), in the proleptic Gregorian
/// calendar (Howard Hinnant's `civil_from_days`).
pub(crate) fn civil(day: i64) -> (i64, u32, u32) {
    let z = day + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    (y, m as u32, d as u32)
}

/// The day number of a date: the inverse of [`civil`].
fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let (m, d) = (i64::from(m), i64::from(d));
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// `YYYY-MM-DD` of a day number.
fn iso(day: i64) -> String {
    let (y, m, d) = civil(day);
    format!("{y:04}-{m:02}-{d:02}")
}

const ORIGIN: &str = "origin's branches";

/// The refs a repo's stats count, and how to name them.
fn source(repo: &Path) -> Result<(&'static str, &'static str), GitError> {
    Ok(if unread::origin_tips(repo)?.is_empty() {
        ("--branches", "local branches")
    } else {
        ("--remotes=origin", ORIGIN)
    })
}

/// One repo's commits since `since` (seconds; 0 for all), from the cache or git.
struct RepoRead {
    source: &'static str,
    commits: Vec<StatCommit>,
    scanned: usize,
    cache_error: Option<String>,
}

fn read_repo(store: &Store, repo: &StatsRepo, since: i64) -> Result<RepoRead, GitError> {
    let (refs, source) = source(&repo.path)?;
    let oids = scan::since(&repo.path, &[refs], since)?;
    let scanned = scan::commits(store, &repo.id, &repo.path, &oids)?;
    Ok(RepoRead {
        source,
        commits: scanned.commits,
        scanned: scanned.scanned,
        cache_error: scanned.cache_error,
    })
}

/// Whether a commit's author is the user.
pub(crate) fn is_me(me: &Identity, name: &str, email: &str) -> bool {
    me.emails.contains(&email.to_lowercase()) || me.names.iter().any(|n| n == name)
}

/// A period's commits over one repo or several: each piece of work once (a copy in another repo
/// too), with its author as each repo's `.mailmap` names them.
struct Period {
    all: bool,
    cal: Calendar,
    /// Which refs were counted, as [`Summary::source`] names them.
    source: String,
    /// Per repo asked, in order: why it could not be read.
    errors: Vec<Option<String>>,
    /// In the order read: repo by repo, newest first within each.
    commits: Vec<PeriodCommit>,
    /// Each kept commit's id and the ids of the copies left out → its index in `commits`, per
    /// repo.
    ids: Vec<HashMap<String, usize>>,
    copies: u32,
    scanned: u32,
    cache_error: Option<String>,
}

struct PeriodCommit {
    repo: usize,
    /// The local day it was authored on.
    day: i64,
    /// Who it is: the lowercased name (the email when there is none). One person under two
    /// emails that `.mailmap` does not join is still one person, and so is one across repos.
    person: String,
    name: String,
    email: String,
    me: bool,
    commit: StatCommit,
}

/// The commits of the last `days` days (all time when `days` is 0), ending today in a time zone
/// `offset_minutes` east of UTC. A repo that cannot be read is named in [`Period::errors`];
/// only when none can is it an error.
fn period(
    store: &Store,
    repos: &[StatsRepo],
    days: u32,
    offset_minutes: i32,
    now: i64,
) -> Result<Period, GitError> {
    let all = days == 0;
    let last_days = (!all).then(|| Calendar::new(days.clamp(1, MAX_DAYS), offset_minutes, now));
    let since = last_days.map_or(0, |c| c.start());
    let reads = git::parallel_map(repos.iter().collect(), |r| read_repo(store, r, since));
    if !reads.is_empty() && reads.iter().all(Result::is_err) {
        let first = reads.into_iter().find_map(Result::err);
        return Err(first.expect("every read failed"));
    }
    // All time starts on the first commit's day.
    let cal = last_days.unwrap_or_else(|| {
        let first = reads
            .iter()
            .flatten()
            .flat_map(|r| r.commits.iter().map(|c| c.time))
            .min()
            .unwrap_or(now);
        Calendar::since(first, offset_minutes, now)
    });
    let sources: BTreeSet<&str> = reads.iter().flatten().map(|r| r.source).collect();
    let source = match sources.len() {
        0 | 1 => sources.first().copied().unwrap_or(ORIGIN).to_string(),
        _ => format!("{ORIGIN} (local branches where a repo has no origin)"),
    };
    let mut period = Period {
        all,
        cal,
        source,
        errors: reads
            .iter()
            .map(|r| r.as_ref().err().map(ToString::to_string))
            .collect(),
        commits: Vec::new(),
        ids: vec![HashMap::new(); repos.len()],
        copies: 0,
        scanned: 0,
        cache_error: None,
    };
    let mut seen: HashMap<(String, i64, String), usize> = HashMap::new();
    for (index, read) in reads.into_iter().enumerate() {
        let Ok(read) = read else { continue };
        period.scanned += read.scanned as u32;
        if period.cache_error.is_none() {
            period.cache_error = read.cache_error;
        }
        let mut kept = Vec::new();
        for c in read.commits {
            let Some(day) = cal.day(c.time) else { continue };
            let key = (c.author.clone(), c.time, c.subject.clone());
            if let Some(&first) = seen.get(&key) {
                period.copies += 1;
                period.ids[index].insert(c.oid, first);
                continue;
            }
            let at = period.commits.len() + kept.len();
            seen.insert(key, at);
            period.ids[index].insert(c.oid.clone(), at);
            kept.push((day, c));
        }
        let contacts: BTreeSet<&str> = kept.iter().map(|(_, c)| c.author.as_str()).collect();
        let contacts: Vec<&str> = contacts.into_iter().collect();
        let path = &repos[index].path;
        let mapped = scan::mailmap(path, &contacts);
        let me = refs::identity(path).unwrap_or_default();
        for (day, c) in kept {
            let (name, email) = mapped
                .get(&c.author)
                .cloned()
                .unwrap_or_else(|| (c.author.clone(), String::new()));
            let person = if name.is_empty() {
                email.to_lowercase()
            } else {
                name.to_lowercase()
            };
            period.commits.push(PeriodCommit {
                repo: index,
                day,
                person,
                me: is_me(&me, &name, &email),
                name,
                email,
                commit: c,
            });
        }
    }
    Ok(period)
}

/// What a period covered, for the views that read one (phase 15).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PeriodInfo {
    pub days: u32,
    pub all: bool,
    pub first_day: String,
    /// How the views' charts group the days: by week up to a year, by month beyond.
    pub unit: Unit,
    pub buckets: Vec<String>,
    pub source: String,
    pub repos: Vec<RepoRef>,
    pub commits: u32,
    pub copies: u32,
    pub scanned: u32,
    pub cache_error: Option<String>,
    pub elapsed_ms: u64,
}

/// A repo of a period: its commits, or why it could not be read.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RepoRef {
    pub id: String,
    pub name: String,
    pub commits: u32,
    pub error: Option<String>,
}

impl Period {
    /// The groups the phase 15 views chart by: weeks up to a year, months beyond.
    fn weeks_or_months(&self) -> (Unit, Buckets) {
        let unit = if self.cal.days <= MAX_DAYS {
            Unit::Week
        } else {
            Unit::Month
        };
        (unit, Buckets::new(unit, &self.cal))
    }

    fn info(&self, repos: &[StatsRepo], buckets: &Buckets, unit: Unit) -> PeriodInfo {
        let mut counts = vec![0; repos.len()];
        for c in &self.commits {
            counts[c.repo] += 1;
        }
        PeriodInfo {
            days: self.cal.days,
            all: self.all,
            first_day: iso(self.cal.first),
            unit,
            buckets: buckets.dates(),
            source: self.source.clone(),
            repos: repos
                .iter()
                .zip(&self.errors)
                .zip(counts)
                .map(|((r, error), commits)| RepoRef {
                    id: r.id.clone(),
                    name: r.name.clone(),
                    commits,
                    error: error.clone(),
                })
                .collect(),
            commits: self.commits.len() as u32,
            copies: self.copies,
            scanned: self.scanned,
            cache_error: self.cache_error.clone(),
            elapsed_ms: 0,
        }
    }
}

/// Activity, `time:` totals and hotspots of the last `days` days (all time when `days` is 0),
/// ending today in a time zone `offset_minutes` east of UTC, over one repo or several (a
/// project). A repo that cannot be read is named in [`Summary::repos`] and the others are
/// counted; only when none can is it an error.
pub fn summary(
    store: &Store,
    repos: &[StatsRepo],
    days: u32,
    offset_minutes: i32,
    now: i64,
) -> Result<Summary, GitError> {
    let started = Instant::now();
    let period = period(store, repos, days, offset_minutes, now)?;
    let cal = period.cal;
    let (unit, time_unit) = cal.units();
    let grid = Buckets::new(unit, &cal);
    let spans = Buckets::new(time_unit, &cal);

    let mut summary = Summary {
        days: cal.days,
        all: period.all,
        first_day: iso(cal.first),
        unit,
        buckets: grid.dates(),
        time_unit,
        time_buckets: spans.dates(),
        source: period.source.clone(),
        repos: repos
            .iter()
            .zip(&period.errors)
            .map(|(r, error)| RepoTotals {
                id: r.id.clone(),
                name: r.name.clone(),
                commits: 0,
                hours: 0.0,
                timed: 0,
                added: 0,
                removed: 0,
                per_time: vec![0.0; spans.0.len()],
                error: error.clone(),
            })
            .collect(),
        commits: period.commits.len() as u32,
        copies: period.copies,
        scanned: period.scanned,
        authors: Vec::new(),
        others: None,
        other_authors: 0,
        added: vec![0; grid.0.len()],
        removed: vec![0; grid.0.len()],
        files: Vec::new(),
        folders: Vec::new(),
        hours: 0.0,
        timed: 0,
        unread_times: 0,
        time_examples: Vec::new(),
        cache_error: period.cache_error.clone(),
        elapsed_ms: 0,
    };

    // Authors by their mailmapped name (the email when there is none).
    let mut authors: BTreeMap<String, AuthorStats> = BTreeMap::new();
    let mut files = Spots::default();
    let mut folders = Spots::default();
    for pc in &period.commits {
        let (repo, day, c) = (pc.repo, &pc.day, &pc.commit);
        let (name, id, me) = (&pc.name, &pc.person, pc.me);
        let a = authors
            .entry(id.clone())
            .or_insert_with(|| AuthorStats::empty(name, &pc.email, me, &grid, &spans, repos.len()));
        a.me |= me;
        let totals = &mut summary.repos[repo];
        let bucket = grid.index(*day);
        a.commits += 1;
        a.per_bucket[bucket] += 1;
        a.repo_commits[repo] += 1;
        totals.commits += 1;
        if let Some(spent) = &c.spent {
            let (hours, unread) = spent::total(spent);
            if unread.len() < spent.lines().count() {
                let span = spans.index(*day);
                a.timed += 1;
                a.hours += hours;
                a.per_time[span] += hours;
                a.repo_hours[repo] += hours;
                totals.timed += 1;
                totals.hours += hours;
                totals.per_time[span] += hours;
                summary.timed += 1;
                summary.hours += hours;
            }
            for value in unread {
                summary.unread_times += 1;
                if summary.time_examples.len() < TIME_EXAMPLES {
                    summary.time_examples.push(TimeExample {
                        repo: repo as u32,
                        oid: c.oid.clone(),
                        author: name.clone(),
                        value: value.to_string(),
                    });
                }
            }
        }
        let mut dirs = HashSet::new();
        for f in &c.files {
            let (added, removed) = (
                u64::from(f.added.unwrap_or(0)),
                u64::from(f.removed.unwrap_or(0)),
            );
            a.added += added;
            a.removed += removed;
            totals.added += added;
            totals.removed += removed;
            summary.added[bucket] += added;
            summary.removed[bucket] += removed;
            files.add(repo, &f.path, added, removed, id);
            let parts: Vec<&str> = f.path.split('/').collect();
            for depth in 1..parts.len().min(FOLDER_DEPTH + 1) {
                let dir = parts[..depth].join("/");
                // A folder counts a commit once, however many of its files it changed.
                if dirs.insert(dir.clone()) {
                    folders.add(repo, &dir, 0, 0, id);
                }
                folders.lines(repo, &dir, added, removed);
            }
        }
    }
    let mut authors: Vec<AuthorStats> = authors.into_values().collect();
    authors.sort_by(|a, b| b.commits.cmp(&a.commits).then_with(|| a.name.cmp(&b.name)));
    (summary.authors, summary.others, summary.other_authors) = fold_authors(authors, AUTHORS_MAX);
    summary.files = files.top(HOT_FILES);
    summary.folders = folders.top(HOT_FOLDERS);
    summary.elapsed_ms = started.elapsed().as_millis() as u64;
    Ok(summary)
}

/// The first `max` authors (they come sorted by commits), plus you and anyone with `time:`
/// lines; the rest summed as one row with no name, and how many they are.
fn fold_authors(
    authors: Vec<AuthorStats>,
    max: usize,
) -> (Vec<AuthorStats>, Option<AuthorStats>, u32) {
    let mut listed = Vec::new();
    let mut others: Option<AuthorStats> = None;
    let mut folded = 0;
    for (i, a) in authors.into_iter().enumerate() {
        if i < max || a.me || a.timed > 0 {
            listed.push(a);
            continue;
        }
        folded += 1;
        match &mut others {
            Some(o) => o.absorb(&a),
            None => {
                others = Some(AuthorStats {
                    name: String::new(),
                    email: String::new(),
                    ..a
                })
            }
        }
    }
    (listed, others, folded)
}

impl AuthorStats {
    fn empty(
        name: &str,
        email: &str,
        me: bool,
        grid: &Buckets,
        spans: &Buckets,
        repos: usize,
    ) -> AuthorStats {
        AuthorStats {
            name: name.to_string(),
            email: email.to_string(),
            me,
            commits: 0,
            per_bucket: vec![0; grid.0.len()],
            hours: 0.0,
            per_time: vec![0.0; spans.0.len()],
            timed: 0,
            added: 0,
            removed: 0,
            repo_commits: vec![0; repos],
            repo_hours: vec![0.0; repos],
        }
    }

    /// Adds another author's counts to these.
    fn absorb(&mut self, other: &AuthorStats) {
        self.commits += other.commits;
        for (a, b) in self.per_bucket.iter_mut().zip(&other.per_bucket) {
            *a += b;
        }
        self.hours += other.hours;
        for (a, b) in self.per_time.iter_mut().zip(&other.per_time) {
            *a += b;
        }
        self.timed += other.timed;
        self.added += other.added;
        self.removed += other.removed;
        for (a, b) in self.repo_commits.iter_mut().zip(&other.repo_commits) {
            *a += b;
        }
        for (a, b) in self.repo_hours.iter_mut().zip(&other.repo_hours) {
            *a += b;
        }
    }
}

/// One path's counts while gathered: commits, lines added and removed, authors.
type Spot = (u32, u64, u64, HashSet<String>);

/// Hotspot counts being gathered, by (repo, path).
#[derive(Default)]
struct Spots(HashMap<(usize, String), Spot>);

impl Spots {
    fn add(&mut self, repo: usize, path: &str, added: u64, removed: u64, author: &str) {
        let e = self.0.entry((repo, path.to_string())).or_default();
        e.0 += 1;
        e.1 += added;
        e.2 += removed;
        if !e.3.contains(author) {
            e.3.insert(author.to_string());
        }
    }

    fn lines(&mut self, repo: usize, path: &str, added: u64, removed: u64) {
        let e = self.0.entry((repo, path.to_string())).or_default();
        e.1 += added;
        e.2 += removed;
    }

    /// The most changed: by commits, then by lines, then by repo and path.
    fn top(self, n: usize) -> Vec<Hotspot> {
        let mut spots: Vec<Hotspot> = self
            .0
            .into_iter()
            .map(
                |((repo, path), (commits, added, removed, authors))| Hotspot {
                    repo: repo as u32,
                    path,
                    commits,
                    added,
                    removed,
                    authors: authors.len() as u32,
                },
            )
            .collect();
        spots.sort_by(|a, b| {
            b.commits
                .cmp(&a.commits)
                .then_with(|| (b.added + b.removed).cmp(&(a.added + a.removed)))
                .then_with(|| a.repo.cmp(&b.repo))
                .then_with(|| a.path.cmp(&b.path))
        });
        spots.truncate(n);
        spots
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{Sandbox, git_ok};

    const OLGA: (&str, &str) = ("Olga", "olga@example.com");

    #[test]
    fn calendar_days_and_weeks_follow_the_time_zone() {
        // 2023-11-14 22:13:20 UTC is a Tuesday; at UTC+2 it is already Wednesday the 15th.
        let now = 1_700_000_000;
        let cal = Calendar::new(7, 120, now);
        assert_eq!(
            iso(cal.day(now).unwrap()),
            "2023-11-15",
            "now is on the last day"
        );
        assert_eq!(iso(cal.first), "2023-11-09");
        // Local midnight starting the 9th (a Thursday), as UTC: 2023-11-08 22:00.
        assert_eq!(cal.start(), 1_699_480_800);
        assert_eq!(cal.day(cal.start()), Some(cal.first));
        assert_eq!(cal.day(cal.start() - 1), None);
        assert_eq!(cal.day(now + DAY), None, "tomorrow is not in the period");
        // Thu 9 → Mon 6 and Mon 13: two weeks.
        assert_eq!(cal.units(), (Unit::Day, Unit::Week));
        let weeks = Buckets::new(Unit::Week, &cal);
        assert_eq!(weeks.dates(), ["2023-11-06", "2023-11-13"]);
        assert_eq!(weeks.index(cal.first + 3), 0, "Sunday the 12th");
        assert_eq!(weeks.index(cal.first + 4), 1, "Monday the 13th");
        assert_eq!(Buckets::new(Unit::Day, &cal).dates().len(), 7);
        let utc = Calendar::new(1, 0, now);
        assert_eq!(utc.day(now), Some(utc.first));
        assert_eq!(Buckets::new(Unit::Week, &utc).0.len(), 1);
    }

    #[test]
    fn long_periods_group_by_week_month_and_year() {
        // 2026-12-02 09:00 UTC, a Wednesday.
        let now = 1_796_202_000;
        let year = Calendar::new(365, 0, now);
        assert_eq!(iso(year.first), "2025-12-03");
        assert_eq!(year.units(), (Unit::Week, Unit::Month));
        let weeks = Buckets::new(Unit::Week, &year);
        assert_eq!(
            weeks.dates()[0],
            "2025-12-01",
            "the Monday before the first day"
        );
        assert_eq!(weeks.dates().last().unwrap(), "2026-11-30");
        assert_eq!(weeks.0.len(), 53);
        let months = Buckets::new(Unit::Month, &year);
        assert_eq!(months.dates()[0], "2025-12-01");
        assert_eq!(
            months.dates()[1],
            "2026-01-01",
            "December rolls into the next year"
        );
        assert_eq!(months.0.len(), 13);
        assert_eq!(months.index(days_from_civil(2026, 2, 28)), 2);
        assert_eq!(months.index(days_from_civil(2026, 3, 1)), 3);
        assert_eq!(
            Calendar::new(182, 0, now).units(),
            (Unit::Week, Unit::Month)
        );
        assert_eq!(Calendar::new(90, 0, now).units(), (Unit::Day, Unit::Week));

        // All time from a commit on 2005-07-13 (django's first).
        let all = Calendar::since(1_121_212_800, 0, now);
        assert_eq!(iso(all.first), "2005-07-13");
        assert_eq!(all.units(), (Unit::Month, Unit::Year));
        let years = Buckets::new(Unit::Year, &all);
        assert_eq!(years.dates()[0], "2005-01-01");
        assert_eq!(years.0.len(), 22);
        assert_eq!(Buckets::new(Unit::Month, &all).0.len(), 6 + 20 * 12 + 12);
        // A history younger than the period is charted by day.
        assert_eq!(Calendar::since(now - 10 * DAY, 0, now).days, 11);
        // A commit dated in the future starts today.
        assert_eq!(Calendar::since(now + 5 * DAY, 0, now).days, 1);
    }

    #[test]
    fn civil_dates_round_trip() {
        assert_eq!(civil(0), (1970, 1, 1));
        assert_eq!(civil(-1), (1969, 12, 31));
        assert_eq!(days_from_civil(2000, 3, 1), 11_017);
        assert_eq!(iso(days_from_civil(2024, 2, 29)), "2024-02-29");
        for day in (-800_000..800_000).step_by(997) {
            let (y, m, d) = civil(day);
            assert_eq!(days_from_civil(y, m, d), day);
        }
    }

    #[test]
    fn folds_the_authors_past_the_limit() {
        let author = |name: &str, commits: u32, timed: u32, me: bool| AuthorStats {
            name: name.into(),
            email: format!("{name}@x"),
            me,
            commits,
            per_bucket: vec![commits, 0],
            hours: f64::from(timed),
            per_time: vec![f64::from(timed)],
            timed,
            added: 10,
            removed: 1,
            repo_commits: vec![commits],
            repo_hours: vec![f64::from(timed)],
        };
        let authors = vec![
            author("a", 9, 0, false),
            author("b", 8, 0, false),
            author("c", 7, 0, false),
            author("me", 2, 0, true),
            author("timed", 1, 1, false),
            author("d", 1, 0, false),
        ];
        let (listed, others, folded) = fold_authors(authors, 2);
        let names: Vec<&str> = listed.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, ["a", "b", "me", "timed"]);
        assert_eq!(folded, 2);
        let others = others.unwrap();
        assert_eq!(others.name, "");
        assert_eq!(others.commits, 8);
        assert_eq!(others.per_bucket, [8, 0]);
        assert_eq!(others.added, 20);
        let (_, none, zero) = fold_authors(vec![author("a", 1, 0, false)], 2);
        assert!(none.is_none());
        assert_eq!(zero, 0);
    }

    #[test]
    fn counts_activity_time_and_hotspots_on_origin() {
        let sb = Sandbox::new();
        let origin = sb.bare("origin.git");
        let repo = sb.repo("r");
        std::fs::create_dir_all(repo.join("src/ui")).unwrap();
        git_ok(
            &repo,
            &["remote", "add", "origin", origin.to_str().unwrap()],
        );
        sb.commit(&repo, "src/ui/a.ts", "feat: a\n\ntime: 0.5h");
        sb.commit_by(&repo, "src/ui/a.ts", "feat: a again\n\ntime: 1h 30m", OLGA);
        sb.commit_by(&repo, "src/b.rs", "fix: b\n\ntime: soon", OLGA);
        git_ok(&repo, &["push", "-q", "origin", "main"]);
        // A copy of Olga's fix on another origin branch (a cherry-pick keeps the author, the
        // author time and the subject) counts once; a commit origin does not have, not at all.
        git_ok(&repo, &["checkout", "-q", "-b", "copy", "HEAD~1"]);
        git_ok(&repo, &["cherry-pick", "main"]);
        git_ok(&repo, &["push", "-q", "origin", "copy"]);
        git_ok(&repo, &["checkout", "-q", "main"]);
        sb.commit(&repo, "local.txt", "local only");
        git_ok(&repo, &["config", "user.name", "Test"]);
        git_ok(&repo, &["config", "user.email", "test@example.com"]);
        let now = git_ok(&repo, &["log", "-1", "--format=%ct"])
            .trim()
            .parse::<i64>()
            .unwrap();
        let store = Store::in_memory();
        let one = [stats_repo("r", &repo)];
        let s = summary(&store, &one, 7, 0, now).unwrap();
        assert_eq!(s.source, "origin's branches");
        assert_eq!(s.repos.len(), 1);
        assert_eq!((s.repos[0].commits, s.repos[0].timed), (4, 2));
        assert_eq!(s.commits, 4, "the initial commit and three more");
        assert_eq!(s.copies, 1);
        assert_eq!(s.scanned, 5);
        assert_eq!(s.authors.len(), 2);
        let olga = s.authors.iter().find(|a| a.name == "Olga").unwrap();
        assert_eq!(olga.commits, 2);
        assert!((olga.hours - 1.5).abs() < 1e-9);
        assert_eq!(olga.timed, 1);
        assert!(!olga.me);
        let test = s.authors.iter().find(|a| a.name == "Test").unwrap();
        assert!(test.me, "the repo's user.name is Test");
        assert!((s.hours - 2.0).abs() < 1e-9);
        assert_eq!(s.unread_times, 1);
        assert_eq!(s.time_examples[0].value, "soon");
        assert_eq!(s.files[0].path, "src/ui/a.ts");
        assert_eq!(s.files[0].commits, 2);
        assert_eq!(s.files[0].authors, 2);
        assert_eq!(s.folders[0].path, "src");
        assert_eq!(s.folders[0].commits, 3);
        assert_eq!(s.folders[1].path, "src/ui");
        // A file holds its commit message: 1 + 3 + 3 lines written, and the edit changes 2.
        assert_eq!(s.added.iter().sum::<u64>(), 9);
        assert_eq!(s.removed.iter().sum::<u64>(), 2);

        let again = summary(&store, &one, 7, 0, now).unwrap();
        assert_eq!(again.scanned, 0, "the second read comes from the cache");
        assert_eq!(again.commits, 4);

        // All time starts on the first commit's day: today, for this history.
        let all = summary(&store, &one, 0, 0, now).unwrap();
        assert!(all.all);
        assert_eq!(all.days, 1);
        assert_eq!(all.commits, 4);
        assert_eq!(all.scanned, 0);
        assert_eq!(all.unit, Unit::Day);
        assert_eq!(all.buckets, std::slice::from_ref(&all.first_day));
        assert_eq!(all.authors[0].per_bucket, [all.authors[0].commits]);
        assert_eq!(all.others.map(|o| o.commits), None);
    }

    fn stats_repo(name: &str, path: &Path) -> StatsRepo {
        StatsRepo {
            id: path.join(".git").to_string_lossy().into_owned(),
            name: name.into(),
            path: path.to_path_buf(),
        }
    }

    /// A repo with its own bare origin, the commits pushed to it.
    fn pushed(sb: &Sandbox, name: &str, commits: &[(&str, &str, (&str, &str))]) -> PathBuf {
        let origin = sb.bare(&format!("{name}.git"));
        let repo = sb.repo(name);
        git_ok(
            &repo,
            &["remote", "add", "origin", origin.to_str().unwrap()],
        );
        for (file, message, who) in commits {
            sb.commit_by(&repo, file, message, *who);
        }
        git_ok(&repo, &["push", "-q", "origin", "main"]);
        repo
    }

    #[test]
    fn a_project_counts_its_repos_as_one_and_keeps_each_share() {
        let sb = Sandbox::new();
        let ivan = ("Ivan", "ivan@example.com");
        let back = pushed(
            &sb,
            "back",
            &[
                ("api.py", "feat: api\n\ntime: 2h", OLGA),
                ("api.py", "fix: api", ivan),
            ],
        );
        // Olga commits to front under another email; front's .mailmap joins it to her name.
        let front = pushed(
            &sb,
            "front",
            &[
                ("notes.md", "docs: notes", ivan),
                (
                    "app.tsx",
                    "feat: app\n\ntime: 1h",
                    ("O. P.", "olga@home.example"),
                ),
            ],
        );
        std::fs::write(
            front.join(".mailmap"),
            "Olga <olga@example.com> <olga@home.example>\n",
        )
        .unwrap();
        let now = git_ok(&front, &["log", "-1", "--format=%ct"])
            .trim()
            .parse::<i64>()
            .unwrap();
        let store = Store::in_memory();
        let repos = [stats_repo("back", &back), stats_repo("front", &front)];
        let s = summary(&store, &repos, 7, 0, now).unwrap();

        // Each repo's initial commit, two in back, two in front.
        assert_eq!(s.commits, 6);
        assert_eq!(
            s.repos.iter().map(|r| r.commits).collect::<Vec<_>>(),
            [3, 3]
        );
        assert!((s.repos[0].hours - 2.0).abs() < 1e-9);
        assert!((s.repos[1].hours - 1.0).abs() < 1e-9);
        assert_eq!(s.repos[1].per_time.iter().sum::<f64>(), 1.0);
        let olga = s.authors.iter().find(|a| a.name == "Olga").unwrap();
        assert_eq!(olga.commits, 2, "one person across the repos");
        assert_eq!(olga.repo_commits, [1, 1]);
        assert_eq!(olga.repo_hours, [2.0, 1.0]);
        let ivan = s.authors.iter().find(|a| a.name == "Ivan").unwrap();
        assert_eq!(ivan.repo_commits, [1, 1]);
        // Hotspots say which repo a path is in.
        let api = s.files.iter().find(|f| f.path == "api.py").unwrap();
        assert_eq!((api.repo, api.commits), (0, 2));
        let app = s.files.iter().find(|f| f.path == "app.tsx").unwrap();
        assert_eq!(app.repo, 1);

        // A repo that cannot be read is named and the rest are counted.
        let gone = StatsRepo {
            id: "gone".into(),
            name: "gone".into(),
            path: sb.path().join("gone"),
        };
        let partial = summary(&store, &[repos[0].clone(), gone.clone()], 7, 0, now).unwrap();
        assert_eq!(partial.commits, 3);
        assert!(partial.repos[0].error.is_none());
        assert!(partial.repos[1].error.is_some());
        // When none can be, that is the error.
        assert!(summary(&store, &[gone], 7, 0, now).is_err());
    }
}
