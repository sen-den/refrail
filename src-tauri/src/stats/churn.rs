//! Churn (phase 15): of the lines added in a period, the ones removed or rewritten within
//! three weeks, per author and per folder.
//!
//! Each commit's changed lines come from [`super::lines`]. The period's commits are walked
//! oldest first, per repo; a line a commit adds is remembered under its file, and a line a
//! later commit removes from that file is churn when the same text was added there in the
//! three weeks before. A rename carries its file's recent lines to the new path. The text is
//! matched, not the position, so commits on two branches never confuse the line numbers; the
//! price is that a common line removed in one place may match the same line added elsewhere
//! in the file.

use std::collections::HashMap;
use std::time::Instant;

use serde::Serialize;

use super::lines::{self, FileLines};
use super::{DAY, FOLDER_DEPTH, PeriodInfo, StatsRepo, iso, period};
use crate::git::{self, GitError};
use crate::store::Store;

/// A line removed this many days after it was added, or sooner, is churn.
pub const WINDOW_DAYS: u32 = 21;
const AUTHORS_MAX: usize = 60;
const FOLDERS_MAX: usize = 40;
/// Commits walked between two sweeps of the lines too old to churn.
const SWEEP_EVERY: usize = 500;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Churn {
    pub period: PeriodInfo,
    pub window_days: u32,
    /// Lines added in the period, and of them the ones removed within the window.
    pub added: u64,
    pub churned: u64,
    /// Churned lines removed by someone other than who added them.
    pub by_others: u64,
    /// Per group of [`PeriodInfo::buckets`], by when the lines were added.
    pub per_bucket_added: Vec<u64>,
    pub per_bucket_churned: Vec<u64>,
    /// Lines added from this day on have had less than the window to churn (`YYYY-MM-DD`).
    pub open_from: String,
    /// By lines added, at most [`AUTHORS_MAX`] plus you.
    pub authors: Vec<ChurnShare>,
    /// The folders with the most churned lines.
    pub folders: Vec<ChurnFolder>,
    /// Commits whose lines were read from git now.
    pub lines_scanned: u32,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChurnShare {
    pub name: String,
    pub email: String,
    pub me: bool,
    pub added: u64,
    pub churned: u64,
    pub by_others: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChurnFolder {
    pub repo: u32,
    pub path: String,
    pub added: u64,
    pub churned: u64,
}

/// A line added and still remembered: when, by whom (an index into the authors), in which
/// group of the buckets and under which folder (an index into the folders).
#[derive(Debug, Clone, Copy)]
struct Born {
    time: i64,
    author: u32,
    bucket: u32,
    folder: u32,
}

/// Path → line hash → the additions of it still remembered, oldest first.
type Recent = HashMap<String, HashMap<u32, Vec<Born>>>;

/// The counts being gathered.
struct Tally {
    authors: Vec<ChurnShare>,
    folders: Vec<ChurnFolder>,
    folder_ids: HashMap<(usize, String), u32>,
    added: u64,
    churned: u64,
    by_others: u64,
    per_bucket_added: Vec<u64>,
    per_bucket_churned: Vec<u64>,
}

impl Tally {
    fn folder(&mut self, repo: usize, path: &str) -> u32 {
        let dir = folder_of(path);
        if let Some(&id) = self.folder_ids.get(&(repo, dir.clone())) {
            return id;
        }
        let id = self.folders.len() as u32;
        self.folders.push(ChurnFolder {
            repo: repo as u32,
            path: dir.clone(),
            added: 0,
            churned: 0,
        });
        self.folder_ids.insert((repo, dir), id);
        id
    }
}

/// The commit being walked.
#[derive(Clone, Copy)]
struct Walk {
    repo: usize,
    time: i64,
    /// Lines added before this are too old to churn.
    since: i64,
    author: u32,
    bucket: u32,
}

/// The churn of the last `days` days (all time when 0) over one repo or a project's repos.
pub fn churn(
    store: &Store,
    repos: &[StatsRepo],
    days: u32,
    offset_minutes: i32,
    now: i64,
) -> Result<Churn, GitError> {
    let started = Instant::now();
    let p = period(store, repos, days, offset_minutes, now)?;
    let (unit, buckets) = p.weeks_or_months();
    let mut info = p.info(repos, &buckets, unit);

    // Each repo's commits, oldest first, and their lines (read in parallel per repo).
    let mut by_repo: Vec<Vec<usize>> = vec![Vec::new(); repos.len()];
    for (i, c) in p.commits.iter().enumerate() {
        by_repo[c.repo].push(i);
    }
    for list in &mut by_repo {
        list.sort_by(|&a, &b| {
            let (a, b) = (&p.commits[a].commit, &p.commits[b].commit);
            a.time.cmp(&b.time).then_with(|| a.oid.cmp(&b.oid))
        });
    }
    let reads = git::parallel_map(by_repo.iter().enumerate().collect(), |(r, list)| {
        let oids: Vec<String> = list
            .iter()
            .map(|&i| p.commits[i].commit.oid.clone())
            .collect();
        lines::lines(store, &repos[r].id, &repos[r].path, &oids)
    });

    let mut t = Tally {
        authors: Vec::new(),
        folders: Vec::new(),
        folder_ids: HashMap::new(),
        added: 0,
        churned: 0,
        by_others: 0,
        per_bucket_added: vec![0; buckets.0.len()],
        per_bucket_churned: vec![0; buckets.0.len()],
    };
    let mut author_ids: HashMap<&str, u32> = HashMap::new();
    let mut lines_scanned = 0;
    let window = i64::from(WINDOW_DAYS) * DAY;
    for ((r, list), read) in by_repo.iter().enumerate().zip(reads) {
        let read = match read {
            Ok(read) => read,
            Err(e) => {
                info.repos[r].error.get_or_insert(e.to_string());
                continue;
            }
        };
        lines_scanned += read.scanned as u32;
        if info.cache_error.is_none() {
            info.cache_error = read.cache_error;
        }
        let mut recent = Recent::new();
        for (walked, &i) in list.iter().enumerate() {
            let c = &p.commits[i];
            let author = *author_ids.entry(&c.person).or_insert_with(|| {
                t.authors.push(ChurnShare {
                    name: c.name.clone(),
                    email: c.email.clone(),
                    ..ChurnShare::default()
                });
                t.authors.len() as u32 - 1
            });
            t.authors[author as usize].me |= c.me;
            let since = c.commit.time - window;
            if walked > 0 && walked % SWEEP_EVERY == 0 {
                sweep(&mut recent, since);
            }
            let w = Walk {
                repo: r,
                time: c.commit.time,
                since,
                author,
                bucket: buckets.index(c.day) as u32,
            };
            for f in read.commits.get(&c.commit.oid).into_iter().flatten() {
                walk_file(f, &mut recent, w, &mut t);
            }
        }
    }

    let mut authors = t.authors;
    authors.retain(|a| a.added > 0 || a.churned > 0);
    authors.sort_by(|a, b| b.added.cmp(&a.added).then_with(|| a.name.cmp(&b.name)));
    let authors = authors
        .into_iter()
        .enumerate()
        .filter(|(i, a)| *i < AUTHORS_MAX || a.me)
        .map(|(_, a)| a)
        .collect();
    let mut folders = t.folders;
    folders.retain(|f| f.churned > 0);
    folders.sort_by(|a, b| {
        b.churned
            .cmp(&a.churned)
            .then_with(|| b.added.cmp(&a.added))
            .then_with(|| (a.repo, &a.path).cmp(&(b.repo, &b.path)))
    });
    folders.truncate(FOLDERS_MAX);
    info.elapsed_ms = started.elapsed().as_millis() as u64;
    Ok(Churn {
        period: info,
        window_days: WINDOW_DAYS,
        added: t.added,
        churned: t.churned,
        by_others: t.by_others,
        per_bucket_added: t.per_bucket_added,
        per_bucket_churned: t.per_bucket_churned,
        open_from: iso(p.cal.last() - i64::from(WINDOW_DAYS) + 1),
        authors,
        folders,
        lines_scanned,
    })
}

/// Applies one file of a commit: its removals first, each matched to the newest addition of the
/// same text in the window (which is then churn), then its additions, remembered.
fn walk_file(f: &FileLines, recent: &mut Recent, w: Walk, t: &mut Tally) {
    if let Some(from) = &f.from
        && let Some(moved) = recent.remove(from)
    {
        let to = recent.entry(f.path.clone()).or_default();
        for (h, mut born) in moved {
            to.entry(h).or_default().append(&mut born);
        }
    }
    let lines = recent.entry(f.path.clone()).or_default();
    for h in &f.removed {
        let Some(born) = lines.get_mut(h) else {
            continue;
        };
        born.retain(|b| b.time >= w.since);
        let Some(b) = born.pop() else { continue };
        let a = &mut t.authors[b.author as usize];
        a.churned += 1;
        if b.author != w.author {
            a.by_others += 1;
            t.by_others += 1;
        }
        t.folders[b.folder as usize].churned += 1;
        t.per_bucket_churned[b.bucket as usize] += 1;
        t.churned += 1;
    }
    if f.added.is_empty() {
        return;
    }
    let folder = t.folder(w.repo, &f.path);
    let n = f.added.len() as u64;
    t.folders[folder as usize].added += n;
    t.authors[w.author as usize].added += n;
    t.per_bucket_added[w.bucket as usize] += n;
    t.added += n;
    for &h in &f.added {
        lines.entry(h).or_default().push(Born {
            time: w.time,
            author: w.author,
            bucket: w.bucket,
            folder,
        });
    }
}

/// Forgets the lines added before `since`: they can no longer churn.
fn sweep(recent: &mut Recent, since: i64) {
    recent.retain(|_, lines| {
        lines.retain(|_, born| {
            born.retain(|b| b.time >= since);
            !born.is_empty()
        });
        !lines.is_empty()
    });
}

/// The folder (at most [`FOLDER_DEPTH`] deep) a path counts toward; "" at the top.
fn folder_of(path: &str) -> String {
    let parts: Vec<&str> = path.split('/').collect();
    if parts.len() < 2 {
        return String::new();
    }
    parts[..(parts.len() - 1).min(FOLDER_DEPTH)].join("/")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{Person, Sandbox, git_ok};

    const OLGA: Person = ("Olga", "olga@example.com");
    const IVAN: Person = ("Ivan", "ivan@example.com");
    /// Monday 2026-11-02 00:00 UTC.
    const MON: i64 = 1_793_577_600;

    #[test]
    fn counts_lines_rewritten_within_three_weeks_across_a_rename() {
        let sb = Sandbox::new();
        let origin = sb.bare("r.git");
        let repo = sb.repo("r");
        git_ok(
            &repo,
            &["remote", "add", "origin", origin.to_str().unwrap()],
        );
        let at = |day: i64| (MON + day * DAY + 36_000, "+0200");
        sb.commit_at(
            &repo,
            &[(
                "src/app/a.py",
                "alpha = 1\nbeta = 2\ngamma = 3\ndelta = 4\n}\n",
            )],
            "feat: a",
            at(0),
            Some(OLGA),
        );
        // Ivan rewrites one of her lines two days later, and moves another within the file.
        sb.commit_at(
            &repo,
            &[(
                "src/app/a.py",
                "alpha = 1\nbeta = 20\ndelta = 4\ngamma = 3\n}\n",
            )],
            "fix: beta",
            at(2),
            Some(IVAN),
        );
        // She renames the file, then removes a line of hers from it.
        git_ok(&repo, &["mv", "src/app/a.py", "src/app/b.py"]);
        sb.commit_at(&repo, &[], "refactor: rename", at(3), Some(OLGA));
        sb.commit_at(
            &repo,
            &[("src/app/b.py", "alpha = 1\nbeta = 20\ndelta = 4\n}\n")],
            "refactor: no gamma",
            at(5),
            Some(OLGA),
        );
        // A month later is no churn.
        sb.commit_at(
            &repo,
            &[("src/app/b.py", "alpha = 1\nbeta = 20\n}\n")],
            "refactor: no delta",
            at(30),
            Some(IVAN),
        );
        git_ok(&repo, &["push", "-q", "origin", "main"]);
        let store = Store::in_memory();
        let repos = [StatsRepo {
            id: "r".into(),
            name: "r".into(),
            path: repo.clone(),
        }];
        let c = churn(&store, &repos, 90, 120, MON + 40 * DAY).unwrap();
        assert_eq!(c.period.commits, 5);
        assert_eq!(c.lines_scanned, 5);
        assert_eq!(
            (c.added, c.churned, c.by_others),
            (5, 2, 1),
            "four lines of hers and Ivan's beta; the brace and the moved line are not counted"
        );
        let olga = c.authors.iter().find(|a| a.name == "Olga").unwrap();
        assert_eq!((olga.added, olga.churned, olga.by_others), (4, 2, 1));
        let ivan = c.authors.iter().find(|a| a.name == "Ivan").unwrap();
        assert_eq!((ivan.added, ivan.churned), (1, 0));
        assert_eq!(c.folders.len(), 1);
        assert_eq!(
            (
                c.folders[0].path.as_str(),
                c.folders[0].added,
                c.folders[0].churned
            ),
            ("src/app", 5, 2)
        );
        assert_eq!(c.per_bucket_churned.iter().sum::<u64>(), 2);
        assert_eq!(c.open_from, "2026-11-22");

        let again = churn(&store, &repos, 90, 120, MON + 40 * DAY).unwrap();
        assert_eq!(again.lines_scanned, 0, "the lines come from the cache");
        assert_eq!(again.churned, 2);
    }
}
