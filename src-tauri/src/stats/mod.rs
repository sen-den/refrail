//! Stats: the branch board ([`board`]), author activity, `time:` totals and hotspots
//! ([`summary`]).
//!
//! A period's commits are the ones on origin's branches (in a repo without origin, its local
//! branches), merges left out, authored on one of the period's days in the viewer's time zone.
//! What a commit changed takes a diff to read, so it is read once and cached in the store per
//! commit; a period seen before costs one `git rev-list`. A rebased or cherry-picked commit
//! keeps its author, author time and subject, so copies with all three equal count once.

pub mod board;
pub mod scan;
pub mod spent;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::time::Instant;

use serde::Serialize;

use crate::git::GitError;
use crate::refs::{self, Identity};
use crate::store::{StatCommit, Store};
use crate::unread;

const DAY: i64 = 86_400;
/// Longest period offered.
pub const MAX_DAYS: u32 = 366;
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
    pub days: u32,
    /// The period's first day, local midnight as milliseconds since the epoch.
    pub first_day: i64,
    /// The Monday of each week the period touches, local midnight in milliseconds. The first
    /// may come before `first_day`.
    pub weeks: Vec<i64>,
    /// Which refs were counted: "origin's branches" or "local branches".
    pub source: String,
    pub commits: u32,
    /// Copies of a commit (rebased or cherry-picked) counted once.
    pub copies: u32,
    /// Commits read from git now; the rest came from the cache.
    pub scanned: u32,
    pub authors: Vec<AuthorStats>,
    /// Lines added and removed per day of the period.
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
    /// Commits per day of the period.
    pub per_day: Vec<u32>,
    pub hours: f64,
    /// Hours per week, one per entry of [`Summary::weeks`].
    pub per_week: Vec<f64>,
    /// Commits with a readable `time:` line.
    pub timed: u32,
    pub added: u64,
    pub removed: u64,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Hotspot {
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
    pub oid: String,
    pub author: String,
    pub value: String,
}

/// The period's days in the viewer's time zone: `days` of them, ending today.
#[derive(Debug, Clone, Copy)]
struct Calendar {
    days: u32,
    /// Seconds east of UTC.
    offset: i64,
    /// Local day number (days since 1970-01-01, local) of the first day.
    first: i64,
}

impl Calendar {
    fn new(days: u32, offset_minutes: i32, now: i64) -> Calendar {
        let offset = i64::from(offset_minutes) * 60;
        let today = (now + offset).div_euclid(DAY);
        Calendar {
            days,
            offset,
            first: today - i64::from(days) + 1,
        }
    }

    /// When the first day starts, in seconds since the epoch.
    fn start(&self) -> i64 {
        self.first * DAY - self.offset
    }

    /// Local midnight of a local day number, in milliseconds since the epoch.
    fn millis(&self, day: i64) -> i64 {
        (day * DAY - self.offset) * 1000
    }

    /// The day of the period `time` falls on, if it does.
    fn day(&self, time: i64) -> Option<usize> {
        let d = (time + self.offset).div_euclid(DAY) - self.first;
        (0..i64::from(self.days)).contains(&d).then_some(d as usize)
    }

    /// The Monday on or before a local day number (1970-01-01 was a Thursday).
    fn monday(day: i64) -> i64 {
        day - (day + 3).rem_euclid(7)
    }

    fn weeks(&self) -> Vec<i64> {
        let last = self.first + i64::from(self.days) - 1;
        (Self::monday(self.first)..=last).step_by(7).collect()
    }

    fn week(&self, day: usize) -> usize {
        ((Self::monday(self.first + day as i64) - Self::monday(self.first)) / 7) as usize
    }
}

/// The refs a repo's stats count, and how to name them.
fn source(repo: &Path) -> Result<(&'static str, &'static str), GitError> {
    Ok(if unread::origin_tips(repo)?.is_empty() {
        ("--branches", "local branches")
    } else {
        ("--remotes=origin", "origin's branches")
    })
}

/// Whether a commit's author is the user.
fn is_me(me: &Identity, name: &str, email: &str) -> bool {
    me.emails.contains(&email.to_lowercase()) || me.names.iter().any(|n| n == name)
}

/// Activity, `time:` totals and hotspots of the last `days` days, ending today in a time zone
/// `offset_minutes` east of UTC. `key` names the repo in the store's cache.
pub fn summary(
    store: &Store,
    key: &str,
    repo: &Path,
    days: u32,
    offset_minutes: i32,
    now: i64,
) -> Result<Summary, GitError> {
    let started = Instant::now();
    let days = days.clamp(1, MAX_DAYS);
    let cal = Calendar::new(days, offset_minutes, now);
    let (refs, source) = source(repo)?;
    let oids = scan::since(repo, &[refs], cal.start())?;
    let scanned = scan::commits(store, key, repo, &oids)?;

    // The period's commits, each piece of work once.
    let mut seen = HashSet::new();
    let mut copies = 0;
    let mut commits: Vec<(usize, StatCommit)> = Vec::new();
    for c in scanned.commits {
        let Some(day) = cal.day(c.time) else { continue };
        if !seen.insert((c.author.clone(), c.time, c.subject.clone())) {
            copies += 1;
            continue;
        }
        commits.push((day, c));
    }

    let contacts: Vec<&str> = {
        let set: HashSet<&str> = commits.iter().map(|(_, c)| c.author.as_str()).collect();
        let mut v: Vec<&str> = set.into_iter().collect();
        v.sort_unstable();
        v
    };
    let mapped = scan::mailmap(repo, &contacts);
    let me = refs::identity(repo).unwrap_or_default();
    let weeks = cal.weeks();

    let mut summary = Summary {
        days,
        first_day: cal.millis(cal.first),
        weeks: weeks.iter().map(|&d| cal.millis(d)).collect(),
        source: source.to_string(),
        commits: commits.len() as u32,
        copies,
        scanned: scanned.scanned as u32,
        authors: Vec::new(),
        added: vec![0; days as usize],
        removed: vec![0; days as usize],
        files: Vec::new(),
        folders: Vec::new(),
        hours: 0.0,
        timed: 0,
        unread_times: 0,
        time_examples: Vec::new(),
        cache_error: scanned.cache_error,
        elapsed_ms: 0,
    };
    // Authors by their mailmapped name (the email when there is none).
    let mut authors: BTreeMap<String, AuthorStats> = BTreeMap::new();
    let mut files = Spots::default();
    let mut folders = Spots::default();
    for (day, c) in &commits {
        let (name, email) = mapped
            .get(&c.author)
            .cloned()
            .unwrap_or_else(|| (c.author.clone(), String::new()));
        // One person under two emails that .mailmap does not join is still one person.
        let id = if name.is_empty() {
            email.to_lowercase()
        } else {
            name.to_lowercase()
        };
        let a = authors.entry(id.clone()).or_insert_with(|| AuthorStats {
            me: is_me(&me, &name, &email),
            name: name.clone(),
            email: email.clone(),
            commits: 0,
            per_day: vec![0; days as usize],
            hours: 0.0,
            per_week: vec![0.0; weeks.len()],
            timed: 0,
            added: 0,
            removed: 0,
        });
        a.commits += 1;
        a.per_day[*day] += 1;
        if let Some(spent) = &c.spent {
            let (hours, unread) = spent::total(spent);
            if unread.len() < spent.lines().count() {
                a.timed += 1;
                a.hours += hours;
                a.per_week[cal.week(*day)] += hours;
                summary.timed += 1;
                summary.hours += hours;
            }
            for value in unread {
                summary.unread_times += 1;
                if summary.time_examples.len() < TIME_EXAMPLES {
                    summary.time_examples.push(TimeExample {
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
            summary.added[*day] += added;
            summary.removed[*day] += removed;
            files.add(&f.path, added, removed, &id);
            let parts: Vec<&str> = f.path.split('/').collect();
            for depth in 1..parts.len().min(FOLDER_DEPTH + 1) {
                let dir = parts[..depth].join("/");
                // A folder counts a commit once, however many of its files it changed.
                if dirs.insert(dir.clone()) {
                    folders.add(&dir, 0, 0, &id);
                }
                folders.lines(&dir, added, removed);
            }
        }
    }
    let mut authors: Vec<AuthorStats> = authors.into_values().collect();
    authors.sort_by(|a, b| b.commits.cmp(&a.commits).then_with(|| a.name.cmp(&b.name)));
    summary.authors = authors;
    summary.files = files.top(HOT_FILES);
    summary.folders = folders.top(HOT_FOLDERS);
    summary.elapsed_ms = started.elapsed().as_millis() as u64;
    Ok(summary)
}

/// Hotspot counts being gathered: path → (commits, added, removed, authors).
#[derive(Default)]
struct Spots(HashMap<String, (u32, u64, u64, HashSet<String>)>);

impl Spots {
    fn add(&mut self, path: &str, added: u64, removed: u64, author: &str) {
        let e = self.0.entry(path.to_string()).or_default();
        e.0 += 1;
        e.1 += added;
        e.2 += removed;
        if !e.3.contains(author) {
            e.3.insert(author.to_string());
        }
    }

    fn lines(&mut self, path: &str, added: u64, removed: u64) {
        let e = self.0.entry(path.to_string()).or_default();
        e.1 += added;
        e.2 += removed;
    }

    /// The most changed: by commits, then by lines, then by path.
    fn top(self, n: usize) -> Vec<Hotspot> {
        let mut spots: Vec<Hotspot> = self
            .0
            .into_iter()
            .map(|(path, (commits, added, removed, authors))| Hotspot {
                path,
                commits,
                added,
                removed,
                authors: authors.len() as u32,
            })
            .collect();
        spots.sort_by(|a, b| {
            b.commits
                .cmp(&a.commits)
                .then_with(|| (b.added + b.removed).cmp(&(a.added + a.removed)))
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
        assert_eq!(cal.day(now), Some(6), "now is on the last day");
        // Local midnight starting the 9th (a Thursday), as UTC: 2023-11-08 22:00.
        assert_eq!(cal.start(), 1_699_480_800);
        assert_eq!(cal.day(cal.start()), Some(0));
        assert_eq!(cal.day(cal.start() - 1), None);
        assert_eq!(cal.day(now + DAY), None, "tomorrow is not in the period");
        // Thu 9 → Mon 6 and Mon 13: two weeks.
        assert_eq!(cal.weeks().len(), 2);
        assert_eq!(cal.week(0), 0);
        assert_eq!(cal.week(3), 0, "Sunday the 12th");
        assert_eq!(cal.week(4), 1, "Monday the 13th");
        let utc = Calendar::new(1, 0, now);
        assert_eq!(utc.day(now), Some(0));
        assert_eq!(utc.weeks().len(), 1);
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
        let s = summary(&store, "r", &repo, 7, 0, now).unwrap();
        assert_eq!(s.source, "origin's branches");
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

        let again = summary(&store, "r", &repo, 7, 0, now).unwrap();
        assert_eq!(again.scanned, 0, "the second read comes from the cache");
        assert_eq!(again.commits, 4);
    }
}
