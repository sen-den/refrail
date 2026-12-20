//! The branch board: origin's branches with a commit in the last N days, how far each is
//! from the trunk, and the `time:` hours of its own commits, plus local branches with commits
//! no origin branch has. Each row's finalize (or push) button opens its plan, which checks
//! everything again (see `ops`).

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::time::Instant;

use serde::Serialize;

use super::{StatsRepo, is_me, scan, spent};
use crate::git::{self, GitError, git};
use crate::ops::plans;
use crate::refs;
use crate::schedule::rules::TRUNKS;
use crate::store::Store;

/// Own commits read per branch for its hours; a branch further from the trunk shows the hours
/// of its newest ones.
const OWN_MAX: usize = 1000;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Board {
    pub days: u32,
    /// The first of dev, main, master that origin has, and its tip.
    pub trunk: Option<String>,
    pub trunk_tip: Option<String>,
    /// When the trunk's tip was written (author date), milliseconds since the epoch.
    pub trunk_date: Option<i64>,
    /// Newest first.
    pub branches: Vec<BoardBranch>,
    /// Origin branches with no commit in the period, left off the board.
    pub quiet: u32,
    pub cache_error: Option<String>,
    pub elapsed_ms: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BoardBranch {
    /// Without `origin/`.
    pub name: String,
    pub tip: String,
    /// A local branch with commits no origin branch has, and no origin branch of its name on
    /// the board. Push makes it an origin branch, which Finalize then takes.
    pub local: bool,
    /// Commits of the local branch of this name that no origin branch has: for a local row
    /// all its new ones, for an origin row what the local namesake has not pushed yet.
    pub unpushed: u32,
    /// The tip's author, as `.mailmap` gives them.
    pub author: String,
    pub email: String,
    pub me: bool,
    /// When the tip was written (its author date, as the log shows it), milliseconds since the
    /// epoch.
    pub date: i64,
    /// When the tip was committed: a rebase or a cherry-pick moves this, not `date`.
    pub committed: i64,
    pub subject: String,
    /// Commits the trunk does not have, and trunk commits the branch does not have. Behind 0
    /// means the branch contains the trunk's tip; with ahead above 0 it can be finalized.
    pub ahead: u32,
    pub behind: u32,
    /// `time:` hours of the branch's own commits (merges left out), and how many of them have a
    /// readable `time:` line.
    pub hours: f64,
    pub timed: u32,
    /// Own commits read for the hours (at most [`OWN_MAX`]).
    pub own: u32,
}

/// One repo's board, in a project's Stats or a repo's own.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RepoBoard {
    pub id: String,
    pub name: String,
    pub board: Option<Board>,
    /// Why the repo's board could not be read; the others are shown all the same.
    pub error: Option<String>,
}

/// The boards of one repo or several (a project), read in parallel. Only when none can be read
/// is it an error.
pub fn boards(
    store: &Store,
    repos: &[StatsRepo],
    days: u32,
    now: i64,
) -> Result<Vec<RepoBoard>, GitError> {
    let read = git::parallel_map(repos.iter().collect(), |r| {
        board(store, &r.id, &r.path, days, now)
    });
    if !read.is_empty() && read.iter().all(Result::is_err) {
        let first = read.into_iter().find_map(Result::err);
        return Err(first.expect("every board failed"));
    }
    Ok(repos
        .iter()
        .zip(read)
        .map(|(r, b)| {
            let (board, error) = match b {
                Ok(b) => (Some(b), None),
                Err(e) => (None, Some(e.to_string())),
            };
            RepoBoard {
                id: r.id.clone(),
                name: r.name.clone(),
                board,
                error,
            }
        })
        .collect())
}

/// One branch as `for-each-ref` lists it.
struct Listed {
    name: String,
    tip: String,
    /// Committer date, seconds: what the period is counted by, so a rebased branch stays.
    date: i64,
    /// Author date, seconds: what the board shows.
    authored: i64,
    author: String,
    subject: String,
    ahead_behind: Option<(u32, u32)>,
    /// A local branch (`refs/heads/`), shown as a row of its own.
    local: bool,
}

/// The board of the last `days` days (every branch when `days` is 0); `key` names the repo in
/// the store's stats cache.
pub fn board(
    store: &Store,
    key: &str,
    repo: &Path,
    days: u32,
    now: i64,
) -> Result<Board, GitError> {
    let started = Instant::now();
    let days = if days == 0 {
        0
    } else {
        days.clamp(1, super::MAX_DAYS)
    };
    let trunk = plans::trunk(repo)?;
    let trunk_ref = trunk
        .as_ref()
        .map(|(t, _)| format!("refs/remotes/origin/{t}"));
    let listed = list_or_count(repo, ORIGIN, trunk_ref.as_deref())?;
    let since = if days == 0 {
        i64::MIN
    } else {
        now - i64::from(days) * 86_400
    };
    let trunk_date = trunk
        .as_ref()
        .and_then(|(t, _)| listed.iter().find(|l| &l.name == t))
        .map(|l| l.authored * 1000);
    // A branch's backup from a rebase as its authors (`adm3_backup_20261210T143000Z`) is not
    // work in progress.
    let work = |l: &Listed| {
        l.name != "HEAD" && !TRUNKS.contains(&l.name.as_str()) && !l.name.contains("_backup_")
    };
    let origin_tips: HashSet<String> = listed.iter().map(|l| l.tip.clone()).collect();
    let (mut active, quiet): (Vec<Listed>, Vec<Listed>) = listed
        .into_iter()
        .filter(|l| work(l))
        .partition(|l| l.date >= since);

    // Local branches with commits no origin branch has: work not pushed yet. One whose origin
    // namesake is on the board adds its count to that row; the rest get rows of their own.
    let locals: Vec<Listed> = list_or_count(repo, LOCAL, trunk_ref.as_deref())?
        .into_iter()
        .filter(|l| work(l) && l.date >= since && !origin_tips.contains(&l.tip))
        .collect();
    let counts = git::parallel_map(locals.iter().collect(), |l| {
        plans::on_no_origin_branch(repo, &l.tip)
    });
    let mut unpushed: HashMap<String, u32> = HashMap::new();
    for (l, n) in locals.into_iter().zip(counts) {
        let n = n?;
        if n == 0 {
            continue;
        }
        unpushed.insert(l.name.clone(), n);
        if !active.iter().any(|a| a.name == l.name) {
            active.push(Listed { local: true, ..l });
        }
    }

    let trunk_tip = trunk.as_ref().map(|(_, oid)| oid.clone());
    // Ahead and behind where for-each-ref could not say, and each branch's own commits.
    let counted = git::parallel_map(active.iter().collect(), |l| {
        let Some(base) = &trunk_tip else {
            return Ok((l.ahead_behind.unwrap_or((0, 0)), Vec::new()));
        };
        let ahead_behind = match l.ahead_behind {
            Some(ab) => ab,
            None => ahead_behind(repo, &l.tip, base)?,
        };
        let own = if ahead_behind.0 > 0 {
            own_commits(repo, &l.tip, base)?
        } else {
            Vec::new()
        };
        Ok::<_, GitError>((ahead_behind, own))
    });
    let counted = counted.into_iter().collect::<Result<Vec<_>, _>>()?;

    let all_own: Vec<String> = counted.iter().flat_map(|(_, own)| own.clone()).collect();
    let scanned = scan::commits(store, key, repo, &all_own)?;
    let hours: HashMap<&str, Option<f64>> = scanned
        .commits
        .iter()
        .map(|c| {
            let h = c.spent.as_deref().and_then(|s| {
                let (h, unread) = spent::total(s);
                (unread.len() < s.lines().count()).then_some(h)
            });
            (c.oid.as_str(), h)
        })
        .collect();

    let contacts: Vec<&str> = active.iter().map(|l| l.author.as_str()).collect();
    let mapped = scan::mailmap(repo, &contacts);
    let me = refs::identity(repo).unwrap_or_default();
    let mut branches: Vec<BoardBranch> = active
        .iter()
        .zip(&counted)
        .map(|(l, ((ahead, behind), own))| {
            let (author, email) = mapped
                .get(&l.author)
                .cloned()
                .unwrap_or_else(|| (l.author.clone(), String::new()));
            let times: Vec<f64> = own
                .iter()
                .filter_map(|o| hours.get(o.as_str()).copied().flatten())
                .collect();
            BoardBranch {
                name: l.name.clone(),
                tip: l.tip.clone(),
                local: l.local,
                unpushed: unpushed.get(&l.name).copied().unwrap_or(0),
                me: is_me(&me, &author, &email),
                author,
                email,
                date: l.authored * 1000,
                committed: l.date * 1000,
                subject: l.subject.clone(),
                ahead: *ahead,
                behind: *behind,
                // Summed from +0.0: an empty f64 sum is -0.0.
                hours: times.iter().fold(0.0, |sum, h| sum + h),
                timed: times.len() as u32,
                own: own.len() as u32,
            }
        })
        .collect();
    branches.sort_by(|a, b| b.date.cmp(&a.date).then_with(|| a.name.cmp(&b.name)));
    Ok(Board {
        days,
        trunk: trunk.as_ref().map(|(t, _)| t.clone()),
        trunk_tip,
        trunk_date,
        branches,
        quiet: quiet.len() as u32,
        cache_error: scanned.cache_error,
        elapsed_ms: started.elapsed().as_millis() as u64,
    })
}

const ORIGIN: &str = "refs/remotes/origin/";
const LOCAL: &str = "refs/heads/";

/// The branches under `prefix`, with ahead and behind the trunk when git can say.
fn list_or_count(repo: &Path, prefix: &str, trunk: Option<&str>) -> Result<Vec<Listed>, GitError> {
    match list(repo, prefix, trunk) {
        Ok(listed) => Ok(listed),
        // A git before 2.41 has no ahead-behind atom; count per branch instead.
        Err(_) if trunk.is_some() => list(repo, prefix, None),
        Err(e) => Err(e),
    }
}

/// The branches under `prefix`, with ahead and behind the trunk when `trunk` is given
/// (git 2.41+).
fn list(repo: &Path, prefix: &str, trunk: Option<&str>) -> Result<Vec<Listed>, GitError> {
    let mut format = String::from(
        "--format=%(refname)%00%(objectname)%00%(committerdate:unix)%00%(authordate:unix)%00\
         %(authorname) %(authoremail)%00%(subject)",
    );
    if let Some(t) = trunk {
        format.push_str(&format!("%00%(ahead-behind:{t})"));
    }
    let text = git(["for-each-ref", &format, prefix]).cwd(repo).text()?;
    Ok(text.lines().filter_map(|l| parse_line(l, prefix)).collect())
}

fn parse_line(line: &str, prefix: &str) -> Option<Listed> {
    let mut f = line.split('\0');
    let (name, tip, date, authored, author, subject) = (
        f.next()?,
        f.next()?,
        f.next()?,
        f.next()?,
        f.next()?,
        f.next()?,
    );
    let ahead_behind = f.next().and_then(|ab| {
        let (a, b) = ab.split_once(' ')?;
        Some((a.parse().ok()?, b.parse().ok()?))
    });
    Some(Listed {
        name: name.strip_prefix(prefix)?.to_string(),
        tip: tip.to_string(),
        date: date.parse().unwrap_or(0),
        authored: authored.parse().unwrap_or(0),
        author: author.to_string(),
        subject: subject.to_string(),
        ahead_behind,
        local: false,
    })
}

fn ahead_behind(repo: &Path, tip: &str, base: &str) -> Result<(u32, u32), GitError> {
    // Full commit ids from git, so neither can be read as an option.
    let range = format!("{tip}...{base}");
    let command = git(["rev-list", "--left-right", "--count", &range]).cwd(repo);
    let describe = command.describe();
    let text = command.text()?;
    let mut counts = text.split_whitespace().map(str::parse::<u32>);
    match (counts.next(), counts.next()) {
        (Some(Ok(a)), Some(Ok(b))) => Ok((a, b)),
        _ => Err(GitError::Output {
            command: describe,
            message: format!("expected two counts, got {text:?}"),
        }),
    }
}

/// The branch's own non-merge commits: on its tip, not on the trunk's.
fn own_commits(repo: &Path, tip: &str, base: &str) -> Result<Vec<String>, GitError> {
    let max = format!("--max-count={OWN_MAX}");
    let not = format!("^{base}");
    let text = git(["rev-list", "--no-merges", &max, tip, &not])
        .cwd(repo)
        .timeout(git::SLOW)
        .text()?;
    Ok(text.lines().map(str::to_string).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{Sandbox, git_ok};

    const OLGA: (&str, &str) = ("Olga", "olga@example.com");

    #[test]
    fn parses_for_each_ref_lines() {
        let line = "refs/remotes/origin/feature/x\0abc\x001700000000\x001600000000\0Olga <olga@x>\0feat: x\x003 1";
        let l = parse_line(line, ORIGIN).unwrap();
        assert_eq!((l.date, l.authored), (1_700_000_000, 1_600_000_000));
        assert_eq!(l.name, "feature/x");
        assert_eq!(l.author, "Olga <olga@x>");
        assert_eq!(l.ahead_behind, Some((3, 1)));
        let without = parse_line("refs/heads/b\0abc\x001\x001\0A <a@x>\0s", LOCAL).unwrap();
        assert_eq!(without.name, "b");
        assert_eq!(without.ahead_behind, None);
    }

    #[test]
    fn lists_active_branches_against_the_trunk() {
        let sb = Sandbox::new();
        let origin = sb.bare("origin.git");
        let repo = sb.repo("r");
        git_ok(&repo, &["config", "user.name", "Test"]);
        git_ok(&repo, &["config", "user.email", "test@example.com"]);
        git_ok(
            &repo,
            &["remote", "add", "origin", origin.to_str().unwrap()],
        );
        git_ok(&repo, &["branch", "dev"]);
        // An old branch, then a ready one, a stale one and one already in dev.
        git_ok(&repo, &["checkout", "-q", "-b", "old"]);
        sb.commit(&repo, "old.txt", "feat: old");
        git_ok(&repo, &["checkout", "-q", "-b", "ready", "dev"]);
        sb.commit(&repo, "r1.txt", "feat: r1\n\ntime: 0.5h");
        sb.commit_by(&repo, "r2.txt", "feat: r2\n\ntime: 1h", OLGA);
        git_ok(&repo, &["checkout", "-q", "-b", "stale", "dev"]);
        sb.commit(&repo, "s.txt", "feat: s");
        git_ok(&repo, &["checkout", "-q", "-b", "merged", "dev"]);
        git_ok(&repo, &["checkout", "-q", "dev"]);
        sb.commit(&repo, "d.txt", "feat: dev moves");
        git_ok(&repo, &["branch", "-f", "merged", "dev"]);
        // And the backup a rebase as its authors leaves, which the board does not list.
        git_ok(
            &repo,
            &[
                "push",
                "-q",
                "origin",
                "dev",
                "old",
                "ready",
                "stale",
                "merged",
                "stale:refs/heads/stale_backup_20261210T143000Z",
            ],
        );
        let ready_tip = git_ok(&repo, &["rev-parse", "ready"]).trim().to_string();
        let now = git_ok(&repo, &["log", "-1", "--format=%ct", "dev"])
            .trim()
            .parse::<i64>()
            .unwrap();

        let store = Store::in_memory();
        let b = board(&store, "r", &repo, 7, now).unwrap();
        assert_eq!(b.trunk.as_deref(), Some("dev"));
        let names: Vec<&str> = b.branches.iter().map(|x| x.name.as_str()).collect();
        assert_eq!(
            names,
            vec!["merged", "stale", "ready", "old"],
            "newest first"
        );
        let ready = &b.branches[2];
        assert_eq!(ready.tip, ready_tip);
        assert_eq!((ready.ahead, ready.behind), (2, 1));
        assert_eq!(ready.author, "Olga");
        assert!(!ready.me);
        assert!((ready.hours - 1.5).abs() < 1e-9);
        assert_eq!((ready.own, ready.timed), (2, 2));
        let stale = &b.branches[1];
        assert_eq!((stale.ahead, stale.behind), (1, 1));
        assert!(stale.me);
        assert_eq!(stale.timed, 0);
        let merged = &b.branches[0];
        assert_eq!((merged.ahead, merged.behind), (0, 0));

        // Seen from 7 days and a bit after "old" was committed, only the newer ones are left.
        let old_date = b.branches[3].date / 1000;
        let later = old_date + 7 * 86_400 + 1;
        let b = board(&store, "r", &repo, 7, later).unwrap();
        assert!(b.branches.iter().all(|x| x.name != "old"));
        assert_eq!(b.quiet, 1);
        // All time leaves none out.
        let all = board(&store, "r", &repo, 0, later).unwrap();
        assert_eq!(all.days, 0);
        assert_eq!(all.quiet, 0);
        assert!(all.branches.iter().any(|x| x.name == "old"));

        // Several repos: each board under its repo, an unreadable one named.
        let repos = [
            StatsRepo {
                id: "r".into(),
                name: "r".into(),
                path: repo.clone(),
            },
            StatsRepo {
                id: "gone".into(),
                name: "gone".into(),
                path: sb.path().join("gone"),
            },
        ];
        let both = boards(&store, &repos, 0, later).unwrap();
        assert_eq!(both.len(), 2);
        assert_eq!(both[0].board.as_ref().unwrap().branches.len(), 4);
        assert!(both[0].error.is_none());
        assert!(both[1].board.is_none() && both[1].error.is_some());
        assert!(boards(&store, &repos[1..], 0, later).is_err());
    }

    #[test]
    fn local_branches_with_unpushed_commits_get_rows_or_counts() {
        let sb = Sandbox::new();
        let origin = sb.bare("origin.git");
        let repo = sb.repo("r");
        git_ok(&repo, &["config", "user.name", "Test"]);
        git_ok(&repo, &["config", "user.email", "test@example.com"]);
        git_ok(
            &repo,
            &["remote", "add", "origin", origin.to_str().unwrap()],
        );
        git_ok(&repo, &["branch", "dev"]);
        // "shared" is on origin, with one more commit here; "mine" is only here, one commit on
        // top of dev; "pushed" is here and on origin alike; "behind" is an old dev, nothing new.
        git_ok(&repo, &["checkout", "-q", "-b", "shared", "dev"]);
        sb.commit(&repo, "s1.txt", "feat: s1");
        git_ok(&repo, &["checkout", "-q", "-b", "pushed", "dev"]);
        sb.commit(&repo, "p.txt", "feat: p");
        git_ok(&repo, &["checkout", "-q", "dev"]);
        git_ok(&repo, &["branch", "behind"]);
        sb.commit(&repo, "d.txt", "feat: dev moves");
        git_ok(&repo, &["push", "-q", "origin", "dev", "shared", "pushed"]);
        git_ok(&repo, &["checkout", "-q", "shared"]);
        sb.commit(&repo, "s2.txt", "feat: s2 not pushed");
        git_ok(&repo, &["checkout", "-q", "-b", "mine", "dev"]);
        sb.commit(&repo, "m.txt", "feat: m not pushed");
        let mine_tip = git_ok(&repo, &["rev-parse", "mine"]).trim().to_string();
        let now = git_ok(&repo, &["log", "-1", "--format=%ct", "mine"])
            .trim()
            .parse::<i64>()
            .unwrap();

        let store = Store::in_memory();
        let b = board(&store, "r", &repo, 7, now).unwrap();
        let rows: Vec<(&str, bool, u32)> = b
            .branches
            .iter()
            .map(|x| (x.name.as_str(), x.local, x.unpushed))
            .collect();
        assert!(rows.contains(&("mine", true, 1)), "{rows:?}");
        assert!(rows.contains(&("shared", false, 1)), "{rows:?}");
        assert!(rows.contains(&("pushed", false, 0)), "{rows:?}");
        assert_eq!(
            rows.len(),
            3,
            "nothing new on behind, dev is the trunk: {rows:?}"
        );
        let mine = b.branches.iter().find(|x| x.name == "mine").unwrap();
        assert_eq!(mine.tip, mine_tip);
        assert_eq!((mine.ahead, mine.behind), (1, 0));
        let shared = b.branches.iter().find(|x| x.name == "shared").unwrap();
        assert_eq!(
            (shared.ahead, shared.behind),
            (1, 1),
            "an origin row counts origin's tip, not the local one"
        );
    }

    #[test]
    fn the_board_shows_when_a_commit_was_written() {
        let sb = Sandbox::new();
        let origin = sb.bare("origin.git");
        let repo = sb.repo("r");
        git_ok(&repo, &["config", "user.name", "Test"]);
        git_ok(&repo, &["config", "user.email", "test@example.com"]);
        git_ok(
            &repo,
            &["remote", "add", "origin", origin.to_str().unwrap()],
        );
        git_ok(&repo, &["branch", "dev"]);
        git_ok(&repo, &["checkout", "-q", "-b", "rebased", "dev"]);
        sb.commit(&repo, "r.txt", "feat: r");
        // Written long ago, committed again now, as a rebase does.
        git_ok(
            &repo,
            &[
                "commit",
                "-q",
                "--amend",
                "--no-edit",
                "--date=2000-01-01T00:00:00Z",
            ],
        );
        git_ok(&repo, &["push", "-q", "origin", "dev", "rebased"]);
        let now = git_ok(&repo, &["log", "-1", "--format=%ct", "rebased"])
            .trim()
            .parse::<i64>()
            .unwrap();
        let b = board(&Store::in_memory(), "r", &repo, 7, now).unwrap();
        let r = b.branches.iter().find(|x| x.name == "rebased").unwrap();
        assert_eq!(
            r.date, 946_684_800_000,
            "the author date, as the log shows it"
        );
        assert_eq!(r.committed, now * 1000);
        // The period counts the commit date, so a branch rebased today stays on the board.
        assert_eq!(b.quiet, 0);
    }
}
