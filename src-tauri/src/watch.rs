//! Watches each repo's `HEAD`, `refs/` and `packed-refs` (and each worktree's `HEAD`) and
//! reports which repos changed, debounced, so the UI can refresh as agents commit.
//!
//! One recursive watcher per shared git directory covers every worktree, because a linked
//! worktree keeps its `HEAD` in `<common>/worktrees/<name>/HEAD`. Events on everything else
//! in the git directory (objects, index, logs, lock files) are dropped.

use std::collections::{BTreeSet, HashMap};
use std::ffi::OsStr;
use std::path::{Component, Path, PathBuf};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher};

use crate::discovery::normalize;

/// Quiet time after the last event before a batch is reported.
pub const QUIET: Duration = Duration::from_millis(250);

/// Longest a change waits while events keep coming (a fetch writing many refs).
pub const MAX_DELAY: Duration = Duration::from_secs(1);

pub struct RefWatcher {
    watchers: Mutex<HashMap<String, (PathBuf, RecommendedWatcher)>>,
    events: Sender<String>,
}

impl RefWatcher {
    /// `on_change` receives the ids of the repos whose refs changed, once per quiet period.
    pub fn new<F>(quiet: Duration, max_delay: Duration, on_change: F) -> Self
    where
        F: Fn(Vec<String>) + Send + 'static,
    {
        let (events, rx) = mpsc::channel();
        thread::Builder::new()
            .name("ref-watch-debounce".into())
            .spawn(move || debounce(rx, quiet, max_delay, on_change))
            .expect("cannot start the watcher thread");
        RefWatcher {
            watchers: Mutex::new(HashMap::new()),
            events,
        }
    }

    /// Watches exactly these repos from now on: `(id, shared git directory)`. Repos already
    /// watched keep their watcher. Returns the repos that could not be watched, with why.
    pub fn set(&self, repos: &[(String, PathBuf)]) -> Vec<(String, String)> {
        let mut watchers = self.watchers.lock().unwrap_or_else(PoisonError::into_inner);
        watchers.retain(|id, (dir, _)| repos.iter().any(|(i, d)| i == id && d == dir));
        let mut failed = Vec::new();
        for (id, dir) in repos {
            if watchers.contains_key(id) {
                continue;
            }
            match self.watch(id, dir) {
                Ok(watcher) => {
                    watchers.insert(id.clone(), (dir.clone(), watcher));
                }
                Err(e) => failed.push((id.clone(), e.to_string())),
            }
        }
        failed
    }

    /// The ids being watched, sorted.
    pub fn watched(&self) -> Vec<String> {
        let watchers = self.watchers.lock().unwrap_or_else(PoisonError::into_inner);
        let mut ids: Vec<String> = watchers.keys().cloned().collect();
        ids.sort();
        ids
    }

    fn watch(&self, id: &str, dir: &Path) -> notify::Result<RecommendedWatcher> {
        let events = self.events.clone();
        let id = id.to_string();
        // Events carry the canonical path (macOS reports /private/var for /var).
        let root = normalize(dir);
        let filter_root = root.clone();
        let mut watcher =
            notify::recommended_watcher(move |result: notify::Result<notify::Event>| {
                let relevant = match result {
                    Ok(event) => {
                        event.need_rescan()
                            || (!matches!(event.kind, EventKind::Access(_))
                                && event.paths.iter().any(|p| is_ref_path(&filter_root, p)))
                    }
                    // The watcher lost track (buffer overflow and the like): assume refs moved.
                    Err(_) => true,
                };
                if relevant {
                    let _ = events.send(id.clone());
                }
            })?;
        watcher.watch(&root, RecursiveMode::Recursive)?;
        Ok(watcher)
    }
}

/// Whether `path` inside the git directory `git_dir` is one whose change moves a ref:
/// `HEAD`, `packed-refs`, anything under `refs/` or `reftable/`, or `worktrees/<name>/HEAD`.
/// Lock files are ignored; git renames them onto the real name when it is done.
pub fn is_ref_path(git_dir: &Path, path: &Path) -> bool {
    let Ok(relative) = path.strip_prefix(git_dir) else {
        return false;
    };
    let parts: Vec<&OsStr> = relative
        .components()
        .filter_map(|c| match c {
            Component::Normal(name) => Some(name),
            _ => None,
        })
        .collect();
    if parts
        .last()
        .is_some_and(|name| name.to_string_lossy().ends_with(".lock"))
    {
        return false;
    }
    match parts.as_slice() {
        [name] => {
            *name == "HEAD" || *name == "packed-refs" || *name == "refs" || *name == "reftable"
        }
        [first, ..] if *first == "refs" || *first == "reftable" => true,
        [dir, _, name] => *dir == "worktrees" && *name == "HEAD",
        _ => false,
    }
}

/// Collects ids until `quiet` passes with no new one (or `max_delay` since the first), then
/// reports them as one sorted batch.
fn debounce<F>(rx: Receiver<String>, quiet: Duration, max_delay: Duration, emit: F)
where
    F: Fn(Vec<String>),
{
    while let Ok(first) = rx.recv() {
        let started = Instant::now();
        let mut pending = BTreeSet::from([first]);
        loop {
            let left = max_delay.saturating_sub(started.elapsed());
            if left.is_zero() {
                break;
            }
            match rx.recv_timeout(quiet.min(left)) {
                Ok(id) => {
                    pending.insert(id);
                }
                Err(RecvTimeoutError::Timeout) => break,
                Err(RecvTimeoutError::Disconnected) => {
                    emit(pending.into_iter().collect());
                    return;
                }
            }
        }
        emit(pending.into_iter().collect());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{Sandbox, git_ok};
    use std::fs;

    #[test]
    fn recognizes_ref_paths() {
        let git_dir = Path::new("/r/.git");
        let yes = [
            "/r/.git/HEAD",
            "/r/.git/packed-refs",
            "/r/.git/refs",
            "/r/.git/refs/heads/main",
            "/r/.git/refs/remotes/origin/feature/x",
            "/r/.git/refs/tags/v1",
            "/r/.git/worktrees/wt1/HEAD",
            "/r/.git/reftable/tables.list",
        ];
        let no = [
            "/r/.git/index",
            "/r/.git/FETCH_HEAD",
            "/r/.git/ORIG_HEAD",
            "/r/.git/HEAD.lock",
            "/r/.git/refs/heads/main.lock",
            "/r/.git/packed-refs.lock",
            "/r/.git/objects/ab/cdef",
            "/r/.git/logs/HEAD",
            "/r/.git/worktrees/wt1/index",
            "/r/.git/modules/sub/HEAD",
            "/r/README.md",
            "/other/.git/HEAD",
        ];
        for p in yes {
            assert!(is_ref_path(git_dir, Path::new(p)), "{p} should count");
        }
        for p in no {
            assert!(!is_ref_path(git_dir, Path::new(p)), "{p} should not count");
        }
    }

    #[test]
    fn debounces_bursts_into_one_sorted_batch() {
        let (tx, rx) = mpsc::channel();
        let (out_tx, out_rx) = mpsc::channel();
        let worker = thread::spawn(move || {
            debounce(
                rx,
                Duration::from_millis(80),
                Duration::from_secs(5),
                move |batch| out_tx.send(batch).unwrap(),
            )
        });
        for id in ["b", "a", "b", "c"] {
            tx.send(id.to_string()).unwrap();
        }
        let batch = out_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(batch, ["a", "b", "c"]);
        tx.send("d".into()).unwrap();
        assert_eq!(out_rx.recv_timeout(Duration::from_secs(5)).unwrap(), ["d"]);
        drop(tx);
        worker.join().unwrap();
    }

    #[test]
    fn caps_the_delay_while_events_keep_coming() {
        let (tx, rx) = mpsc::channel();
        let (out_tx, out_rx) = mpsc::channel();
        thread::spawn(move || {
            debounce(
                rx,
                Duration::from_millis(200),
                Duration::from_millis(300),
                move |batch| {
                    let _ = out_tx.send(batch);
                },
            )
        });
        let started = Instant::now();
        let feeder = thread::spawn(move || {
            for _ in 0..40 {
                if tx.send("busy".into()).is_err() {
                    break;
                }
                thread::sleep(Duration::from_millis(50));
            }
        });
        out_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(
            started.elapsed() < Duration::from_millis(1500),
            "{:?}",
            started.elapsed()
        );
        feeder.join().unwrap();
    }

    #[test]
    fn reports_ref_changes_and_ignores_other_writes() {
        let sb = Sandbox::new();
        let repo = sb.repo("repo");
        let git_dir = normalize(&repo.join(".git"));
        let (tx, rx) = mpsc::channel();
        let watcher = RefWatcher::new(
            Duration::from_millis(100),
            Duration::from_secs(1),
            move |ids| {
                let _ = tx.send(ids);
            },
        );
        let failed = watcher.set(&[("repo".into(), git_dir.clone())]);
        assert!(failed.is_empty(), "{failed:?}");
        assert_eq!(watcher.watched(), ["repo"]);

        // Some backends report the watch setup itself; let that settle first.
        while rx.recv_timeout(Duration::from_millis(400)).is_ok() {}

        fs::write(git_dir.join("description"), "not a ref\n").unwrap();
        fs::write(repo.join("README.md"), "work tree edit\n").unwrap();
        assert!(
            rx.recv_timeout(Duration::from_millis(600)).is_err(),
            "non-ref writes must stay quiet"
        );

        git_ok(&repo, &["branch", "topic"]);
        let batch = rx
            .recv_timeout(Duration::from_secs(5))
            .expect("a new branch is reported");
        assert_eq!(batch, ["repo"]);

        // A linked worktree's HEAD lives in the shared git dir and is covered too.
        let wt = sb.path().join("wt");
        git_ok(
            &repo,
            &["worktree", "add", "-q", wt.to_str().unwrap(), "topic"],
        );
        while rx.recv_timeout(Duration::from_millis(400)).is_ok() {}
        sb.commit(&wt, "f.txt", "on topic");
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(5))
                .expect("a commit is reported"),
            ["repo"]
        );

        watcher.set(&[]);
        assert!(watcher.watched().is_empty());
    }
}
