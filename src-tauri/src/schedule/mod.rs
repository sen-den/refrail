//! Background fetch and the per-repo status the rail shows.
//!
//! Two threads do the work:
//! - The status worker reads a repo's origin tips whenever its refs may have moved (the
//!   watcher, a fetch, a scan), recounts what is unread since the snapshot, and sends a
//!   notification when [`rules`] say so. For the open repo it first brings the "new" commits
//!   up to date and only then tells the webview the refs moved, so the reloaded log has its
//!   marks.
//! - The fetch loop runs `git fetch --prune origin` in every repo, 4 at a time under git's
//!   network limiter: shortly after start, then every N minutes, and when asked. A fetch that
//!   fails on credentials marks the repo, and background rounds skip it until a fetch started
//!   by hand succeeds; nothing ever prompts.
//!
//! A hidden repo is left alone: no fetch round includes it, its unread count is not read, it
//! never notifies, and the tray's total leaves it out, until it is shown again.

pub mod rules;

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::Serialize;

use crate::console::{Console, ConsoleEntry, EntryKind};
use crate::git::{self, GitError, git};
use crate::github::{CiSource, CiState};
use crate::refs::{self, Identity};
use crate::store::{FetchRecord, Snapshot, Store, Tips};
use crate::unread::{self, Ancestry, Unread};

/// A repo the schedule looks after.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    /// The shared git directory, as discovery and the watcher name the repo.
    pub id: String,
    pub name: String,
    /// Where git runs: the main worktree, or the git directory of a bare repo.
    pub path: PathBuf,
}

#[derive(Debug, Clone, Default, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct FetchState {
    pub running: bool,
    /// Milliseconds since the epoch.
    pub last_ok: Option<i64>,
    pub last_try: Option<i64>,
    /// What git said when the last fetch failed.
    pub error: Option<String>,
    /// The last fetch failed on credentials; background fetches skip the repo until a fetch
    /// started by hand.
    pub auth_failed: bool,
    /// The repo has no `origin` remote: nothing to fetch and nothing unread.
    pub no_origin: bool,
}

/// Which moves on origin a repo notifies about.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Notify {
    /// The rules: the trunk moved by someone else, pushes to your branches, force-pushes, CI
    /// failing on your branch.
    #[default]
    Rules,
    /// The rules, and a line for anything new at all.
    Everything,
    /// Nothing; the badge still counts.
    Off,
}

impl Notify {
    fn key(self) -> &'static str {
        match self {
            Notify::Rules => "rules",
            Notify::Everything => "everything",
            Notify::Off => "off",
        }
    }

    fn parse(s: &str) -> Notify {
        match s {
            "everything" => Notify::Everything,
            "off" => Notify::Off,
            _ => Notify::Rules,
        }
    }
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct RepoStatus {
    pub id: String,
    /// Which moves on origin notify.
    pub notify: Notify,
    /// Out of the rail and of the schedule's work.
    pub hidden: bool,
    /// None until counted.
    pub unread: Option<Unread>,
    /// Why the unread count could not be read.
    pub unread_error: Option<String>,
    pub fetch: FetchState,
}

impl RepoStatus {
    fn new(id: &str) -> Self {
        RepoStatus {
            id: id.to_string(),
            notify: Notify::Rules,
            hidden: false,
            unread: None,
            unread_error: None,
            fetch: FetchState::default(),
        }
    }
}

/// Unread commits over all repos but the hidden ones, for the tray.
#[derive(Debug, Clone, Copy, Default, Serialize, PartialEq, Eq)]
pub struct Totals {
    pub commits: u32,
    /// Repos with anything unread (commits or branch changes).
    pub repos: u32,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleInfo {
    /// None when background fetch is off.
    pub every_minutes: Option<u64>,
    /// When the next background round starts, milliseconds since the epoch.
    pub next_at: Option<i64>,
    pub running: bool,
    pub last_round: Option<Round>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Round {
    pub started: i64,
    pub ms: u64,
    pub fetched: u32,
    pub failed: u32,
    /// Repos a background round left alone after a sign-in failure.
    pub paused: u32,
    pub manual: bool,
}

/// Where the schedule reports to: the webview, the tray and the OS notifications.
pub trait Sink: Send + Sync + 'static {
    fn status(&self, status: &RepoStatus, totals: Totals);
    fn refs_changed(&self, ids: &[String]);
    fn notify(&self, title: &str, body: &str);
    fn schedule(&self, info: &ScheduleInfo);
}

/// A repo's branches as the CI rule last saw them: branch → (tip, its CI state).
type CiSeen = HashMap<String, (String, Option<CiState>)>;

/// Your branches whose CI is read per repo, at most.
const MAX_CI_BRANCHES: usize = 30;

pub struct Options {
    /// None: no background fetch.
    pub every: Option<Duration>,
    /// The first round waits this long after the repos are known, so the app starts quietly.
    pub first_after: Duration,
    /// Where the CI of your branches' tips is read after each fetch (GitHub), if anywhere.
    pub ci: Option<Arc<dyn CiSource>>,
}

/// The open repo's commits that were not there when it was last opened.
struct Unseen {
    id: String,
    path: PathBuf,
    /// The previous snapshot's tips: what was seen.
    boundary: Vec<String>,
    commits: Arc<HashSet<String>>,
}

enum Job {
    /// The watcher saw the refs move: tell the webview, then count.
    Changed(Vec<String>),
    /// Count again (after a fetch or a scan).
    Check(Vec<String>),
}

enum Wake {
    /// The repos are known: schedule the first round.
    Repos,
    /// Fetch everything now (by hand).
    All,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Outcome {
    Fetched,
    Failed,
    NoOrigin,
    /// A fetch of the repo was already running.
    Busy,
}

/// Lines a notification shows before "and N more".
const NOTICE_LINES: usize = 4;

/// The store's key for a hidden repo.
pub const HIDDEN: &str = "hidden";

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

/// Whether a failed fetch's stderr says the credentials were refused or missing, as opposed to
/// a network that is down.
pub fn is_auth_failure(stderr: &str) -> bool {
    const SIGNS: [&str; 11] = [
        "authentication failed",
        "could not read username",
        "could not read password",
        "terminal prompts disabled",
        "permission denied (publickey",
        "host key verification failed",
        "invalid username or password",
        "bad credentials",
        "returned error: 401",
        "returned error: 403",
        "repository not found",
    ];
    let text = stderr.to_lowercase();
    SIGNS.iter().any(|s| text.contains(s))
}

/// For a repo that notifies about everything: "In all: 12 new commits on dev, feature-x and 2
/// more; 1 branch deleted." None when nothing new arrived.
fn everything_line(repo: &Path, before: &Tips, after: &Tips) -> Result<Option<String>, GitError> {
    let m = unread::moves(before, after);
    let commits = unread::count_unseen(repo, after, before.values().map(String::as_str))?;
    let mut branches: Vec<&str> = m
        .moved
        .iter()
        .map(|(b, _, _)| b.as_str())
        .chain(m.created.iter().map(|(b, _)| b.as_str()))
        .collect();
    branches.sort_unstable();
    if commits == 0 && m.deleted.is_empty() && branches.is_empty() {
        return Ok(None);
    }
    let named = match branches.len() {
        0 => String::new(),
        1 => format!(" on {}", branches[0]),
        2 => format!(" on {} and {}", branches[0], branches[1]),
        n => format!(" on {}, {} and {} more", branches[0], branches[1], n - 2),
    };
    let mut line = format!(
        "In all: {} new {}{named}",
        commits,
        if commits == 1 { "commit" } else { "commits" }
    );
    if !m.deleted.is_empty() {
        let n = m.deleted.len();
        line.push_str(&format!(
            "; {n} {} deleted",
            if n == 1 { "branch" } else { "branches" }
        ));
    }
    line.push('.');
    Ok(Some(line))
}

fn notice_body(lines: &[String]) -> String {
    let mut body = lines[..lines.len().min(NOTICE_LINES)].join("\n");
    if lines.len() > NOTICE_LINES {
        body.push_str(&format!("\nand {} more", lines.len() - NOTICE_LINES));
    }
    body
}

#[derive(Clone)]
pub struct Schedule {
    shared: Arc<Shared>,
}

struct Shared {
    sink: Box<dyn Sink>,
    store: Arc<Store>,
    console: Arc<Console>,
    options: Options,
    targets: Mutex<Vec<Target>>,
    status: Mutex<HashMap<String, RepoStatus>>,
    /// The origin tips last read per repo: what the notification rules compare with.
    known: Mutex<HashMap<String, Tips>>,
    /// The (snapshot time, tips) each repo's unread count was last computed from.
    counted: Mutex<HashMap<String, (i64, Tips)>>,
    unseen: Mutex<Option<Unseen>>,
    identities: Mutex<HashMap<String, Identity>>,
    ancestry: Ancestry,
    fetching: Mutex<HashSet<String>>,
    /// Per repo, your branches' tips and their CI as last read: the CI rule compares with it.
    ci_seen: Mutex<HashMap<String, CiSeen>>,
    info: Mutex<ScheduleInfo>,
    jobs: Sender<Job>,
    wake: Sender<Wake>,
}

impl Schedule {
    /// Starts the status worker and the fetch loop.
    pub fn start(
        sink: Box<dyn Sink>,
        store: Arc<Store>,
        console: Arc<Console>,
        options: Options,
    ) -> Self {
        let (shared, jobs, wake) = Shared::new(sink, store, console, options);
        let worker = Arc::clone(&shared);
        thread::Builder::new()
            .name("repo-status".into())
            .spawn(move || worker.status_loop(jobs))
            .expect("cannot start the status thread");
        let fetcher = Arc::clone(&shared);
        thread::Builder::new()
            .name("fetch-schedule".into())
            .spawn(move || fetcher.fetch_loop(wake))
            .expect("cannot start the fetch thread");
        Schedule { shared }
    }

    /// Sets which moves on a repo notify, and keeps it in the store.
    pub fn set_notify(&self, id: &str, level: Notify) {
        let s = &self.shared;
        if let Err(e) = s.store.save_pref(id, "notify", level.key()) {
            s.report(None, "Could not store the notification level", &e);
        }
        s.update(id, |st| st.notify = level);
    }

    /// Hides a repo or shows it again, and keeps that in the store. A repo shown again is
    /// counted at once; what moved on its origin while it was hidden does not notify.
    pub fn set_hidden(&self, id: &str, hidden: bool) {
        let s = &self.shared;
        let stored = if hidden {
            s.store.save_pref(id, HIDDEN, "1")
        } else {
            s.store.delete_pref(id, HIDDEN)
        };
        if let Err(e) = stored {
            s.report(None, "Could not store which repos are hidden", &e);
        }
        if !hidden {
            lock(&s.known).remove(id);
        }
        s.update(id, |st| st.hidden = hidden);
        if !hidden {
            let _ = s.jobs.send(Job::Check(vec![id.to_string()]));
        }
    }

    /// The repos to look after from now on (after a scan). Their unread counts are read again,
    /// and the first background round is scheduled if it was not.
    pub fn set_repos(&self, targets: Vec<Target>) {
        let s = &self.shared;
        let levels = s.store.prefs("notify").unwrap_or_default();
        let hidden = s.store.prefs(HIDDEN).unwrap_or_default();
        for t in &targets {
            let level = levels.get(&t.id).map(|l| Notify::parse(l));
            let hide = hidden.contains_key(&t.id);
            s.update(&t.id, |st| {
                if let Some(level) = level {
                    st.notify = level;
                }
                st.hidden = hide;
            });
        }
        let records = s.store.fetch_states().unwrap_or_else(|e| {
            s.console.push(
                ConsoleEntry::new(EntryKind::Info, None, "Could not read the fetch state")
                    .failed(true)
                    .output(e.to_string()),
            );
            HashMap::new()
        });
        for t in &targets {
            if let Some(r) = records.get(&t.id) {
                let record = r.clone();
                s.update(&t.id, move |st| {
                    st.fetch.last_ok = record.last_ok;
                    st.fetch.last_try = record.last_try;
                    st.fetch.error = record.error;
                    st.fetch.auth_failed = record.auth_failed;
                });
            }
        }
        let ids = targets.iter().map(|t| t.id.clone()).collect();
        *lock(&s.targets) = targets;
        let _ = s.jobs.send(Job::Check(ids));
        let _ = s.wake.send(Wake::Repos);
    }

    /// The watcher saw these repos' refs move.
    pub fn refs_moved(&self, ids: Vec<String>) {
        let _ = self.shared.jobs.send(Job::Changed(ids));
    }

    pub fn statuses(&self) -> Vec<RepoStatus> {
        lock(&self.shared.status).values().cloned().collect()
    }

    pub fn info(&self) -> ScheduleInfo {
        lock(&self.shared.info).clone()
    }

    /// Fetches these repos now (all of them with None), sign-in failures or not.
    pub fn fetch_now(&self, ids: Option<Vec<String>>) {
        let Some(ids) = ids else {
            let _ = self.shared.wake.send(Wake::All);
            return;
        };
        let targets: Vec<Target> = lock(&self.shared.targets)
            .iter()
            .filter(|t| ids.contains(&t.id))
            .cloned()
            .collect();
        let shared = Arc::clone(&self.shared);
        thread::spawn(move || {
            git::parallel_map(targets, |t| shared.fetch_one(&t, true));
        });
    }

    /// The repo was opened: its "new" marks are the commits since the previous snapshot, and a
    /// new snapshot clears its badge.
    pub fn open(&self, id: &str, path: &Path) -> Result<RepoStatus, String> {
        self.shared.open(id, path).map_err(|e| e.to_string())
    }

    /// Clears a repo's badge without opening it (its "new" marks, if open, stay).
    pub fn mark_read(&self, id: &str, path: &Path) -> Result<RepoStatus, String> {
        self.shared.mark_read(id, path).map_err(|e| e.to_string())
    }

    /// The open repo's unseen commits, if `path` is the open repo.
    pub fn unseen_in(&self, path: &Path) -> Option<Arc<HashSet<String>>> {
        lock(&self.shared.unseen)
            .as_ref()
            .filter(|u| u.path == path)
            .map(|u| Arc::clone(&u.commits))
    }

    /// refrail itself just moved this repo's origin refs (an operation pushed or fetched): take
    /// them as known, so the notification rules do not report the user's own push back to them.
    pub fn absorb(&self, id: &str, path: &Path) {
        if let Ok(tips) = unread::origin_tips(path) {
            lock(&self.shared.known).insert(id.to_string(), tips);
        }
    }

    /// The window closed: no repo is open any more.
    pub fn close(&self) {
        *lock(&self.shared.unseen) = None;
    }
}

impl Shared {
    fn new(
        sink: Box<dyn Sink>,
        store: Arc<Store>,
        console: Arc<Console>,
        options: Options,
    ) -> (Arc<Shared>, Receiver<Job>, Receiver<Wake>) {
        let (jobs, job_rx) = mpsc::channel();
        let (wake, wake_rx) = mpsc::channel();
        let info = ScheduleInfo {
            every_minutes: options.every.map(|e| e.as_secs() / 60),
            ..Default::default()
        };
        let shared = Arc::new(Shared {
            sink,
            store,
            console,
            options,
            targets: Mutex::new(Vec::new()),
            status: Mutex::new(HashMap::new()),
            known: Mutex::new(HashMap::new()),
            counted: Mutex::new(HashMap::new()),
            unseen: Mutex::new(None),
            identities: Mutex::new(HashMap::new()),
            ancestry: Ancestry::default(),
            fetching: Mutex::new(HashSet::new()),
            ci_seen: Mutex::new(HashMap::new()),
            info: Mutex::new(info),
            jobs,
            wake,
        });
        (shared, job_rx, wake_rx)
    }

    /// Changes a repo's status and reports it if anything changed.
    fn update(&self, id: &str, change: impl FnOnce(&mut RepoStatus)) {
        let (status, totals) = {
            let mut all = lock(&self.status);
            let entry = all
                .entry(id.to_string())
                .or_insert_with(|| RepoStatus::new(id));
            let before = entry.clone();
            change(entry);
            if *entry == before {
                return;
            }
            let status = entry.clone();
            let mut totals = Totals::default();
            for s in all.values().filter(|s| !s.hidden) {
                if let Some(u) = &s.unread
                    && (u.commits > 0
                        || !u.created.is_empty()
                        || !u.deleted.is_empty()
                        || !u.forced.is_empty())
                {
                    totals.commits += u.commits;
                    totals.repos += 1;
                }
            }
            (status, totals)
        };
        self.sink.status(&status, totals);
    }

    fn report(&self, repo: Option<&str>, what: &str, error: &dyn std::fmt::Display) {
        self.console.push(
            ConsoleEntry::new(EntryKind::Info, repo, what)
                .failed(true)
                .output(error.to_string()),
        );
    }

    // -----------------------------------------------------------------------------------------
    // Unread counts and notifications

    fn status_loop(self: Arc<Self>, rx: Receiver<Job>) {
        while let Ok(first) = rx.recv() {
            let mut changed = Vec::new();
            let mut check = Vec::new();
            let mut take = |job: Job| match job {
                Job::Changed(ids) => changed.extend(ids),
                Job::Check(ids) => check.extend(ids),
            };
            take(first);
            while let Ok(more) = rx.try_recv() {
                take(more);
            }
            changed.sort();
            changed.dedup();
            if !changed.is_empty() {
                self.refresh_unseen(&changed);
                self.sink.refs_changed(&changed);
            }
            let mut ids = changed;
            ids.extend(check);
            ids.sort();
            ids.dedup();
            let targets: Vec<Target> = {
                let all = lock(&self.targets);
                ids.iter()
                    .filter_map(|id| all.iter().find(|t| &t.id == id).cloned())
                    .collect()
            };
            git::parallel_map(targets, |t| self.observe(&t));
        }
    }

    fn is_hidden(&self, id: &str) -> bool {
        lock(&self.status).get(id).is_some_and(|s| s.hidden)
    }

    /// Reads the repo's origin tips, notifies about what moved since the last read, and counts
    /// what is unread since the snapshot. A hidden repo is left alone.
    fn observe(&self, t: &Target) {
        if self.is_hidden(&t.id) {
            return;
        }
        let tips = match unread::origin_tips(&t.path) {
            Ok(tips) => tips,
            Err(e) => {
                let error = e.to_string();
                self.update(&t.id, |s| s.unread_error = Some(error));
                return;
            }
        };
        self.notify_moves(t, &tips);
        // Twice at most: once more if the repo is opened while it is being counted.
        for _ in 0..2 {
            let snapshot = match self.store.snapshot(&t.id) {
                Ok(Some(s)) => s,
                Ok(None) => {
                    // Never seen before: what origin has now is the starting point.
                    let s = Snapshot {
                        taken: now_ms(),
                        tips: tips.clone(),
                    };
                    if let Err(e) = self.store.save_snapshot(&t.id, &s) {
                        self.report(Some(&t.name), "Could not store the snapshot", &e);
                    }
                    s
                }
                Err(e) => {
                    let error = e.to_string();
                    self.update(&t.id, |s| s.unread_error = Some(error));
                    return;
                }
            };
            let inputs = (snapshot.taken, tips.clone());
            if lock(&self.counted).get(&t.id) == Some(&inputs) {
                return;
            }
            match unread::unread(&t.path, &snapshot, &tips, &self.ancestry) {
                Ok(u) => {
                    let current = self.store.snapshot(&t.id).ok().flatten().map(|s| s.taken);
                    if current != Some(snapshot.taken) {
                        continue;
                    }
                    lock(&self.counted).insert(t.id.clone(), inputs);
                    self.update(&t.id, |s| {
                        s.unread = Some(u);
                        s.unread_error = None;
                    });
                }
                Err(e) => {
                    let error = e.to_string();
                    self.update(&t.id, |s| s.unread_error = Some(error));
                }
            }
            return;
        }
    }

    fn notify_level(&self, id: &str) -> Notify {
        lock(&self.status)
            .get(id)
            .map_or(Notify::Rules, |s| s.notify)
    }

    /// Sends a notification (unless the repo's notifications are off) and logs it.
    fn tell(&self, t: &Target, level: Notify, lines: &[String]) {
        let body = notice_body(lines);
        if level == Notify::Off {
            self.console.push(ConsoleEntry::new(
                EntryKind::Notice,
                Some(&t.name),
                format!("{body}\n(not shown: notifications are off for this repo)"),
            ));
            return;
        }
        self.sink.notify(&t.name, &body);
        self.console
            .push(ConsoleEntry::new(EntryKind::Notice, Some(&t.name), body));
    }

    fn identity(&self, t: &Target) -> Result<Identity, GitError> {
        if let Some(me) = lock(&self.identities).get(&t.id) {
            return Ok(me.clone());
        }
        let me = refs::identity(&t.path)?;
        lock(&self.identities).insert(t.id.clone(), me.clone());
        Ok(me)
    }

    fn notify_moves(&self, t: &Target, tips: &Tips) {
        let before = lock(&self.known).insert(t.id.clone(), tips.clone());
        let Some(before) = before.filter(|b| b != tips) else {
            return;
        };
        let level = self.notify_level(&t.id);
        let lines = self
            .identity(t)
            .and_then(|me| rules::evaluate(&t.path, &before, tips, &me, &self.ancestry))
            .and_then(|mut lines| {
                if level == Notify::Everything {
                    lines.extend(everything_line(&t.path, &before, tips)?);
                }
                Ok(lines)
            });
        match lines {
            Ok(lines) if lines.is_empty() => {}
            Ok(lines) => self.tell(t, level, &lines),
            Err(e) => self.report(Some(&t.name), "Could not tell what moved on origin", &e),
        }
    }

    /// Snapshots the origin tips as they are now, which clears the badge. Returns the
    /// previous snapshot's tips (what had been seen) and the current ones.
    fn retake(
        &self,
        id: &str,
        path: &Path,
    ) -> Result<(Vec<String>, Tips), Box<dyn std::error::Error>> {
        let tips = unread::origin_tips(path)?;
        let previous = self.store.snapshot(id)?;
        let seen: BTreeSet<String> = match previous {
            Some(s) => s.tips.into_values().collect(),
            None => tips.values().cloned().collect(),
        };
        let snapshot = Snapshot {
            taken: now_ms(),
            tips: tips.clone(),
        };
        self.store.save_snapshot(id, &snapshot)?;
        lock(&self.counted).insert(id.to_string(), (snapshot.taken, tips.clone()));
        lock(&self.known)
            .entry(id.to_string())
            .or_insert_with(|| tips.clone());
        self.update(id, |s| {
            s.unread = Some(Unread {
                since: snapshot.taken,
                ..Default::default()
            });
            s.unread_error = None;
        });
        Ok((seen.into_iter().collect(), tips))
    }

    fn status_of(&self, id: &str) -> RepoStatus {
        lock(&self.status)
            .get(id)
            .cloned()
            .unwrap_or_else(|| RepoStatus::new(id))
    }

    fn open(&self, id: &str, path: &Path) -> Result<RepoStatus, Box<dyn std::error::Error>> {
        let (boundary, tips) = self.retake(id, path)?;
        let commits = unread::list_unseen(path, &tips, boundary.iter().map(String::as_str))?;
        *lock(&self.unseen) = Some(Unseen {
            id: id.to_string(),
            path: path.to_path_buf(),
            boundary,
            commits: Arc::new(commits),
        });
        Ok(self.status_of(id))
    }

    fn mark_read(&self, id: &str, path: &Path) -> Result<RepoStatus, Box<dyn std::error::Error>> {
        self.retake(id, path)?;
        Ok(self.status_of(id))
    }

    /// Recounts the open repo's unseen commits if its refs moved.
    fn refresh_unseen(&self, changed: &[String]) {
        let (id, path, boundary) = match &*lock(&self.unseen) {
            Some(u) if changed.contains(&u.id) => {
                (u.id.clone(), u.path.clone(), u.boundary.clone())
            }
            _ => return,
        };
        let commits = unread::origin_tips(&path).and_then(|tips| {
            unread::list_unseen(&path, &tips, boundary.iter().map(String::as_str))
        });
        match commits {
            Ok(commits) => {
                if let Some(u) = lock(&self.unseen).as_mut()
                    && u.id == id
                {
                    u.commits = Arc::new(commits);
                }
            }
            Err(e) => self.report(None, "Could not mark the new commits", &e),
        }
    }

    // -----------------------------------------------------------------------------------------
    // Fetching

    fn fetch_loop(self: Arc<Self>, rx: Receiver<Wake>) {
        let mut next: Option<Instant> = None;
        loop {
            let wake = match next {
                Some(at) => match rx.recv_timeout(at.saturating_duration_since(Instant::now())) {
                    Ok(w) => Some(w),
                    Err(RecvTimeoutError::Timeout) => None,
                    Err(RecvTimeoutError::Disconnected) => return,
                },
                None => match rx.recv() {
                    Ok(w) => Some(w),
                    Err(_) => return,
                },
            };
            match wake {
                Some(Wake::Repos) => {
                    if next.is_none() && self.options.every.is_some() {
                        next = Some(Instant::now() + self.options.first_after);
                    }
                }
                Some(Wake::All) => {
                    self.round(true);
                    next = self.options.every.map(|e| Instant::now() + e);
                }
                None => {
                    self.round(false);
                    next = self.options.every.map(|e| Instant::now() + e);
                }
            }
            let next_at = next.map(|at| {
                now_ms() + at.saturating_duration_since(Instant::now()).as_millis() as i64
            });
            let info = {
                let mut info = lock(&self.info);
                info.next_at = next_at;
                info.clone()
            };
            self.sink.schedule(&info);
        }
    }

    /// Origin branches that are yours: a local branch has their name or tracks them, or you
    /// wrote their tip. Trunks are left out.
    fn my_branches(&self, t: &Target) -> Result<Vec<(String, String)>, GitError> {
        let me = self.identity(t)?;
        let local = rules::local_branches(&t.path)?;
        let text = git([
            "for-each-ref",
            "--format=%(refname:lstrip=3)%00%(objectname)%00%(authorname)%00%(authoremail:trim)",
            "refs/remotes/origin/",
        ])
        .cwd(&t.path)
        .text()?;
        let mut mine = Vec::new();
        for line in text.lines() {
            let mut f = line.split('\0');
            let (Some(name), Some(oid), Some(author), Some(email)) =
                (f.next(), f.next(), f.next(), f.next())
            else {
                continue;
            };
            if name == "HEAD" || rules::TRUNKS.contains(&name) {
                continue;
            }
            if local.contains(name) || rules::is_me(&me, author, email) {
                mine.push((name.to_string(), oid.to_string()));
            }
        }
        mine.truncate(MAX_CI_BRANCHES);
        Ok(mine)
    }

    /// Reads the CI of your branches' tips and notifies about a tip whose CI failed since the
    /// last read. What failed before refrail first looked does not notify.
    fn watch_ci(&self, t: &Target) {
        let Some(source) = &self.options.ci else {
            return;
        };
        let mine = match self.my_branches(t) {
            Ok(mine) => mine,
            Err(e) => {
                self.report(Some(&t.name), "Could not list your branches for CI", &e);
                return;
            }
        };
        let oids: Vec<String> = mine.iter().map(|(_, oid)| oid.clone()).collect();
        // Not on GitHub, or GitHub cannot be asked: the rail and the status bar say so.
        let Some(Ok(found)) = source.ci(&t.path, &oids, false) else {
            return;
        };
        let mut lines = Vec::new();
        {
            let mut seen = lock(&self.ci_seen);
            let first = !seen.contains_key(&t.id);
            let repo = seen.entry(t.id.clone()).or_default();
            for (branch, oid) in &mine {
                let ci = found.get(oid).cloned().flatten();
                let state = ci.as_ref().map(|c| c.state);
                let before = repo.insert(branch.clone(), (oid.clone(), state));
                let known = before == Some((oid.clone(), Some(CiState::Failure)));
                if first || known || state != Some(CiState::Failure) {
                    continue;
                }
                let failed = ci
                    .as_ref()
                    .map(|c| c.named(CiState::Failure))
                    .unwrap_or_default();
                lines.push(if failed.is_empty() {
                    format!("CI failed on {branch}")
                } else {
                    format!("CI failed on {branch}: {}", failed.join(", "))
                });
            }
        }
        if !lines.is_empty() {
            self.tell(t, self.notify_level(&t.id), &lines);
        }
    }

    /// Fetches every repo but the hidden ones; a background round also skips those whose last
    /// fetch failed to sign in.
    fn round(&self, manual: bool) {
        let targets = lock(&self.targets).clone();
        let (run, paused): (Vec<Target>, Vec<Target>) = {
            let status = lock(&self.status);
            targets
                .into_iter()
                .filter(|t| !status.get(&t.id).is_some_and(|s| s.hidden))
                .partition(|t| manual || !status.get(&t.id).is_some_and(|s| s.fetch.auth_failed))
        };
        let info = {
            let mut info = lock(&self.info);
            info.running = true;
            info.clone()
        };
        self.sink.schedule(&info);
        let started_at = now_ms();
        let started = Instant::now();
        let outcomes = git::parallel_map(run, |t| self.fetch_one(&t, manual));
        let round = Round {
            started: started_at,
            ms: started.elapsed().as_millis() as u64,
            fetched: outcomes.iter().filter(|o| **o == Outcome::Fetched).count() as u32,
            failed: outcomes.iter().filter(|o| **o == Outcome::Failed).count() as u32,
            paused: paused.len() as u32,
            manual,
        };
        let mut summary = format!(
            "{} {} repos in {:.1} s",
            if manual {
                "Fetched"
            } else {
                "Background fetch:"
            },
            round.fetched,
            round.ms as f64 / 1000.0
        );
        if round.failed > 0 {
            summary.push_str(&format!(", {} failed", round.failed));
        }
        if round.paused > 0 {
            summary.push_str(&format!(
                ", {} paused after a sign-in failure (fetch them by hand)",
                round.paused
            ));
        }
        self.console.push(
            ConsoleEntry::new(EntryKind::Info, None, summary)
                .failed(round.failed > 0)
                .took(round.ms),
        );
        let info = {
            let mut info = lock(&self.info);
            info.running = false;
            info.last_round = Some(round);
            info.clone()
        };
        self.sink.schedule(&info);
    }

    fn fetch_one(&self, t: &Target, manual: bool) -> Outcome {
        if !lock(&self.fetching).insert(t.id.clone()) {
            return Outcome::Busy;
        }
        let outcome = self.fetch_inner(t, manual);
        lock(&self.fetching).remove(&t.id);
        outcome
    }

    fn fetch_inner(&self, t: &Target, manual: bool) -> Outcome {
        let has_origin = git(["remote"])
            .cwd(&t.path)
            .text()
            .map(|text| text.lines().any(|l| l.trim() == "origin"));
        if let Ok(false) = has_origin {
            self.update(&t.id, |s| {
                s.fetch.no_origin = true;
                s.fetch.running = false;
            });
            return Outcome::NoOrigin;
        }
        self.update(&t.id, |s| {
            s.fetch.running = true;
            s.fetch.no_origin = false;
        });
        let command = git(["fetch", "--prune", "origin"]).cwd(&t.path).network();
        let line = command.describe();
        let started = Instant::now();
        let result = command.output();
        let ms = started.elapsed().as_millis() as u64;
        let (ok, output) = match result {
            Ok(out) => {
                let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
                let output = if out.status.success() || !stderr.is_empty() {
                    stderr
                } else {
                    format!("git exited with {}", out.status)
                };
                (out.status.success(), output)
            }
            Err(e) => (false, e.to_string()),
        };
        let now = now_ms();
        let previous = lock(&self.status)
            .get(&t.id)
            .map(|s| s.fetch.clone())
            .unwrap_or_default();
        let record = FetchRecord {
            last_ok: if ok { Some(now) } else { previous.last_ok },
            last_try: Some(now),
            error: (!ok).then(|| output.clone()),
            auth_failed: !ok && is_auth_failure(&output),
        };
        if let Err(e) = self.store.save_fetch(&t.id, &record) {
            self.report(Some(&t.name), "Could not store the fetch state", &e);
        }
        self.update(&t.id, |s| {
            s.fetch = FetchState {
                running: false,
                last_ok: record.last_ok,
                last_try: record.last_try,
                error: record.error.clone(),
                auth_failed: record.auth_failed,
                no_origin: false,
            };
        });
        let mut entry = ConsoleEntry::new(EntryKind::Command, Some(&t.name), line)
            .failed(!ok)
            .took(ms)
            .output(output);
        if !manual {
            entry.text.push_str("  (background)");
        }
        self.console.push(entry);
        if ok {
            self.watch_ci(t);
        }
        // The watcher reports the moved refs too; this covers a repo it could not watch.
        let _ = self.jobs.send(Job::Check(vec![t.id.clone()]));
        if ok {
            Outcome::Fetched
        } else {
            Outcome::Failed
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{Person, Sandbox, git_ok};

    const OLGA: Person = ("Olga", "olga@example.com");

    #[derive(Default)]
    struct Recorded {
        statuses: Vec<RepoStatus>,
        totals: Vec<Totals>,
        notices: Vec<(String, String)>,
        changed: Vec<Vec<String>>,
    }

    struct Recorder(Arc<Mutex<Recorded>>);

    /// CI that a test sets commit by commit.
    #[derive(Default)]
    struct Board(Mutex<HashMap<String, crate::github::Ci>>);

    impl CiSource for Board {
        fn ci(
            &self,
            _: &Path,
            oids: &[String],
            _: bool,
        ) -> Option<Result<HashMap<String, Option<crate::github::Ci>>, String>> {
            let board = lock(&self.0);
            Some(Ok(oids
                .iter()
                .map(|o| (o.clone(), board.get(o).cloned()))
                .collect()))
        }
    }

    fn ci(state: CiState, name: &str) -> crate::github::Ci {
        crate::github::Ci {
            state,
            checks: vec![crate::github::Check {
                name: name.into(),
                state,
                url: None,
                id: None,
                since: None,
            }],
            total: 1,
        }
    }

    impl Sink for Recorder {
        fn status(&self, status: &RepoStatus, totals: Totals) {
            let mut seen = lock(&self.0);
            seen.statuses.push(status.clone());
            seen.totals.push(totals);
        }
        fn refs_changed(&self, ids: &[String]) {
            lock(&self.0).changed.push(ids.to_vec());
        }
        fn notify(&self, title: &str, body: &str) {
            lock(&self.0).notices.push((title.into(), body.into()));
        }
        fn schedule(&self, _: &ScheduleInfo) {}
    }

    struct Setup {
        sb: Sandbox,
        team: PathBuf,
        target: Target,
        shared: Arc<Shared>,
        seen: Arc<Mutex<Recorded>>,
        console: Arc<Console>,
        // Kept so the channels stay open.
        _rx: (Receiver<Job>, Receiver<Wake>),
    }

    impl Setup {
        fn new() -> Setup {
            Setup::with_ci(None)
        }

        fn with_ci(ci: Option<Arc<dyn CiSource>>) -> Setup {
            let sb = Sandbox::new();
            let origin = sb.bare("origin.git");
            let url = origin.to_string_lossy().into_owned();
            let team = sb.repo("team");
            git_ok(&team, &["remote", "add", "origin", &url]);
            git_ok(&team, &["checkout", "-q", "-b", "dev"]);
            git_ok(&team, &["push", "-q", "origin", "main", "dev"]);
            git_ok(sb.path(), &["clone", "-q", &url, "mine"]);
            let path = sb.path().join("mine");
            let target = Target {
                id: path.join(".git").to_string_lossy().into_owned(),
                name: "mine".into(),
                path,
            };
            let seen = Arc::new(Mutex::new(Recorded::default()));
            let console = Arc::new(Console::new(Box::new(|_| {})));
            let (shared, jobs, wake) = Shared::new(
                Box::new(Recorder(Arc::clone(&seen))),
                Arc::new(Store::in_memory()),
                Arc::clone(&console),
                Options {
                    every: None,
                    first_after: Duration::ZERO,
                    ci,
                },
            );
            *lock(&shared.targets) = vec![target.clone()];
            Setup {
                sb,
                team,
                target,
                shared,
                seen,
                console,
                _rx: (jobs, wake),
            }
        }

        fn push_by(&self, who: Person, files: &[&str]) {
            for f in files {
                self.sb.commit_by(&self.team, f, &format!("feat: {f}"), who);
            }
            git_ok(&self.team, &["push", "-q", "origin", "dev"]);
        }

        fn status(&self) -> RepoStatus {
            lock(&self.shared.status)
                .get(&self.target.id)
                .cloned()
                .unwrap()
        }
    }

    #[test]
    fn a_fetch_counts_unread_commits_notifies_and_opening_marks_them() {
        let s = Setup::new();
        // First look: the snapshot starts here, nothing is unread.
        s.shared.observe(&s.target);
        assert_eq!(s.status().unread.unwrap().commits, 0);

        s.push_by(OLGA, &["a.txt", "b.txt"]);
        assert_eq!(s.shared.fetch_one(&s.target, false), Outcome::Fetched);
        assert!(s.status().fetch.last_ok.is_some());
        s.shared.observe(&s.target);
        assert_eq!(s.status().unread.unwrap().commits, 2);
        assert_eq!(
            lock(&s.seen).notices,
            vec![(
                "mine".to_string(),
                "origin/dev moved: 2 commits by Olga".to_string()
            )]
        );

        // Opening clears the badge and marks the two commits as new.
        let opened = s.shared.open(&s.target.id, &s.target.path).unwrap();
        assert_eq!(opened.unread.unwrap().commits, 0);
        let path = s.target.path.clone();
        let schedule = Schedule {
            shared: Arc::clone(&s.shared),
        };
        assert_eq!(schedule.unseen_in(&path).unwrap().len(), 2);

        // A commit fetched while the repo is open is new too, and unread until the next open.
        s.push_by(OLGA, &["c.txt"]);
        s.shared.fetch_one(&s.target, false);
        s.shared.refresh_unseen(std::slice::from_ref(&s.target.id));
        s.shared.observe(&s.target);
        assert_eq!(schedule.unseen_in(&path).unwrap().len(), 3);
        assert_eq!(s.status().unread.unwrap().commits, 1);
        schedule.close();
        assert!(schedule.unseen_in(&path).is_none());
        assert!(
            s.console
                .entries()
                .iter()
                .any(|e| e.text.starts_with("git fetch --prune origin") && e.ok)
        );
    }

    #[test]
    fn background_rounds_skip_a_repo_whose_sign_in_failed() {
        let s = Setup::new();
        s.shared
            .update(&s.target.id, |st| st.fetch.auth_failed = true);
        let fetches = |console: &Console| {
            console
                .entries()
                .iter()
                .filter(|e| e.kind == EntryKind::Command)
                .count()
        };
        s.shared.round(false);
        assert_eq!(fetches(&s.console), 0);
        let round = lock(&s.shared.info).last_round.clone().unwrap();
        assert_eq!((round.fetched, round.paused), (0, 1));

        // By hand it is fetched, and a success lifts the pause.
        s.shared.round(true);
        assert_eq!(fetches(&s.console), 1);
        assert!(!s.status().fetch.auth_failed);
    }

    #[test]
    fn a_failed_fetch_is_shown_and_a_repo_without_origin_is_left_alone() {
        let s = Setup::new();
        git_ok(
            &s.target.path,
            &["remote", "set-url", "origin", "file:///nowhere/at/all.git"],
        );
        assert_eq!(s.shared.fetch_one(&s.target, false), Outcome::Failed);
        let fetch = s.status().fetch;
        assert!(fetch.error.is_some() && !fetch.auth_failed, "{fetch:?}");

        git_ok(&s.target.path, &["remote", "remove", "origin"]);
        assert_eq!(s.shared.fetch_one(&s.target, false), Outcome::NoOrigin);
        assert!(s.status().fetch.no_origin);
    }

    #[test]
    fn tells_sign_in_failures_from_network_trouble() {
        assert!(is_auth_failure(
            "remote: Invalid username or password.\nfatal: Authentication failed for 'https://github.com/x/y.git/'"
        ));
        assert!(is_auth_failure(
            "fatal: could not read Username for 'https://github.com': terminal prompts disabled"
        ));
        assert!(is_auth_failure(
            "git@github.com: Permission denied (publickey).\nfatal: Could not read from remote repository."
        ));
        assert!(!is_auth_failure(
            "fatal: unable to access 'https://github.com/x/y.git/': Could not resolve host: github.com"
        ));
    }

    #[test]
    fn a_long_notice_ends_with_how_many_more() {
        let lines: Vec<String> = (1..=6).map(|i| format!("line {i}")).collect();
        assert_eq!(
            notice_body(&lines),
            "line 1\nline 2\nline 3\nline 4\nand 2 more"
        );
    }

    #[test]
    fn notifies_when_ci_fails_on_your_branch_after_refrail_first_looked() {
        let board = Arc::new(Board::default());
        let s = Setup::with_ci(Some(Arc::clone(&board) as Arc<dyn CiSource>));
        let push = |branch: &str, file: &str| {
            git_ok(&s.team, &["checkout", "-q", "-B", branch, "dev"]);
            let tip =
                s.sb.commit_by(&s.team, file, &format!("feat: {file}"), OLGA);
            git_ok(&s.team, &["push", "-q", "-f", "origin", branch]);
            git_ok(&s.target.path, &["fetch", "-q", "origin"]);
            tip
        };
        // "feature" is yours (you have it locally); "other" is Olga's alone.
        let first = push("feature", "a.txt");
        git_ok(
            &s.target.path,
            &["branch", "-q", "--track", "feature", "origin/feature"],
        );
        let other = push("other", "o.txt");
        lock(&board.0).insert(first.clone(), ci(CiState::Failure, "tests"));
        lock(&board.0).insert(other.clone(), ci(CiState::Failure, "tests"));
        s.shared.watch_ci(&s.target);
        assert!(
            lock(&s.seen).notices.is_empty(),
            "what failed before refrail looked"
        );

        let second = push("feature", "b.txt");
        lock(&board.0).insert(second.clone(), ci(CiState::Pending, "tests"));
        s.shared.watch_ci(&s.target);
        assert!(lock(&s.seen).notices.is_empty(), "still running");

        lock(&board.0).insert(second, ci(CiState::Failure, "tests"));
        s.shared.watch_ci(&s.target);
        s.shared.watch_ci(&s.target);
        assert_eq!(
            lock(&s.seen).notices,
            vec![(
                "mine".to_string(),
                "CI failed on feature: tests".to_string()
            )],
            "once, and only for your branch"
        );
    }

    #[test]
    fn a_repo_notifies_about_everything_or_nothing_as_set() {
        let s = Setup::new();
        let schedule = Schedule {
            shared: Arc::clone(&s.shared),
        };
        s.shared.observe(&s.target);

        schedule.set_notify(&s.target.id, Notify::Everything);
        assert_eq!(s.status().notify, Notify::Everything);
        s.push_by(OLGA, &["a.txt", "b.txt"]);
        s.shared.fetch_one(&s.target, false);
        s.shared.observe(&s.target);
        assert_eq!(
            lock(&s.seen).notices,
            vec![(
                "mine".to_string(),
                "origin/dev moved: 2 commits by Olga
In all: 2 new commits on dev."
                    .to_string()
            )]
        );

        schedule.set_notify(&s.target.id, Notify::Off);
        s.push_by(OLGA, &["c.txt"]);
        s.shared.fetch_one(&s.target, false);
        s.shared.observe(&s.target);
        assert_eq!(lock(&s.seen).notices.len(), 1, "off: no new notification");
        assert!(
            s.console
                .entries()
                .iter()
                .any(|e| e.text.contains("notifications are off for this repo")),
            "it still shows in the Console"
        );
        // The level is kept for the next run.
        assert_eq!(s.shared.store.prefs("notify").unwrap()[&s.target.id], "off");
    }

    #[test]
    fn a_hidden_repo_is_left_alone_until_shown_again() {
        let s = Setup::new();
        let schedule = Schedule {
            shared: Arc::clone(&s.shared),
        };
        let fetches = || {
            s.console
                .entries()
                .iter()
                .filter(|e| e.kind == EntryKind::Command)
                .count()
        };
        let last_totals = || lock(&s.seen).totals.last().copied().unwrap_or_default();
        s.shared.observe(&s.target);
        s.push_by(OLGA, &["a.txt"]);
        s.shared.fetch_one(&s.target, false);
        s.shared.observe(&s.target);
        assert_eq!(s.status().unread.unwrap().commits, 1);
        assert_eq!(
            last_totals(),
            Totals {
                commits: 1,
                repos: 1
            }
        );
        let notices = lock(&s.seen).notices.len();
        assert_eq!(notices, 1);

        schedule.set_hidden(&s.target.id, true);
        assert!(s.status().hidden);
        assert_eq!(last_totals(), Totals::default(), "the tray leaves it out");
        // A scan keeps it hidden.
        schedule.set_repos(vec![s.target.clone()]);
        assert!(s.status().hidden);
        // No round fetches it, in the background or by hand.
        s.push_by(OLGA, &["b.txt"]);
        s.shared.round(false);
        s.shared.round(true);
        assert_eq!(fetches(), 1);
        // A fetch from elsewhere moves its refs: nothing is counted or told.
        git_ok(&s.target.path, &["fetch", "-q", "origin"]);
        s.shared.observe(&s.target);
        assert_eq!(s.status().unread.unwrap().commits, 1);
        assert_eq!(lock(&s.seen).notices.len(), notices);
        assert_eq!(s.shared.store.prefs(HIDDEN).unwrap()[&s.target.id], "1");

        // Shown again: counted at once, and what moved while it was hidden does not notify.
        schedule.set_hidden(&s.target.id, false);
        s.shared.observe(&s.target);
        assert!(!s.status().hidden);
        assert_eq!(s.status().unread.unwrap().commits, 2);
        assert_eq!(
            last_totals(),
            Totals {
                commits: 2,
                repos: 1
            }
        );
        assert_eq!(lock(&s.seen).notices.len(), notices);
        assert!(s.shared.store.prefs(HIDDEN).unwrap().is_empty());
        s.shared.round(false);
        assert_eq!(fetches(), 2, "rounds fetch it again");
    }
}
