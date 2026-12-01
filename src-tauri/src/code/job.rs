//! The background reading of a repo's code: the growth steps first (a diff per month), then the
//! blame of every file not cached yet. Two workers per repo, so the log and the other git work
//! keep their share of the app's four git processes. A newer tip stops the older reading; a
//! file whose blame fails is not tried again for that tip.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::Instant;

use super::blame::{self, TipFile};
use super::growth;
use crate::console::{Console, ConsoleEntry, EntryKind};
use crate::stats::StatsRepo;
use crate::store::Store;

/// Files or steps read at once per repo.
const WORKERS: usize = 2;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// How a failed growth step is named among the failed files (no path has two dots and a
/// 40-character id on each side).
pub fn step_key(base: &str, head: &str) -> String {
    format!("{base}..{head}")
}

#[derive(Default)]
struct State {
    tip: String,
    running: bool,
    /// Bumped by every start: a worker of an older one stops.
    generation: u64,
    /// Files whose blame failed for this tip.
    failed: HashSet<String>,
}

pub struct Jobs {
    store: Arc<Store>,
    console: Arc<Console>,
    states: Arc<Mutex<HashMap<String, State>>>,
}

enum Work {
    Step(String, String),
    File(TipFile),
}

impl Jobs {
    pub fn new(store: Arc<Store>, console: Arc<Console>) -> Jobs {
        Jobs {
            store,
            console,
            states: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    pub fn running(&self, id: &str, tip: &str) -> bool {
        lock(&self.states)
            .get(id)
            .is_some_and(|s| s.running && s.tip == tip)
    }

    /// Files whose blame failed for this tip, and growth steps ([`step_key`]) that failed.
    pub fn failed(&self, id: &str, tip: &str) -> HashSet<String> {
        lock(&self.states)
            .get(id)
            .filter(|s| s.tip == tip)
            .map(|s| s.failed.clone())
            .unwrap_or_default()
    }

    /// Reads what is missing of `tip` in the background, unless that is under way already.
    pub fn start(
        &self,
        repo: &StatsRepo,
        tip: &str,
        steps: Vec<(String, String)>,
        files: Vec<TipFile>,
    ) {
        let generation = {
            let mut states = lock(&self.states);
            let state = states.entry(repo.id.clone()).or_default();
            if state.running && state.tip == tip {
                return;
            }
            if state.tip != tip {
                state.failed.clear();
            }
            state.tip = tip.to_string();
            state.running = true;
            state.generation += 1;
            state.generation
        };
        let short = &tip[..8.min(tip.len())];
        self.console.push(ConsoleEntry::new(
            EntryKind::Info,
            Some(&repo.name),
            format!(
                "Reading the code at {short} in the background: {} months of growth (git diff --numstat --no-renames <month> <next month>), then {} files (git blame --incremental -w {short} -- <file>)",
                steps.len(),
                files.len()
            ),
        ));
        let work: Vec<Work> = steps
            .into_iter()
            .map(|(b, h)| Work::Step(b, h))
            .chain(files.into_iter().map(Work::File))
            .collect();
        let queue = Arc::new(Mutex::new(work.into_iter()));
        let failed = Arc::new(AtomicUsize::new(0));
        let done = Arc::new(AtomicUsize::new(0));
        let started = Instant::now();
        let mut workers = Vec::new();
        for _ in 0..WORKERS {
            let (queue, failed, done) =
                (Arc::clone(&queue), Arc::clone(&failed), Arc::clone(&done));
            let (store, states) = (Arc::clone(&self.store), Arc::clone(&self.states));
            let (repo, tip) = (repo.clone(), tip.to_string());
            workers.push(thread::spawn(move || {
                loop {
                    let current = lock(&states).get(&repo.id).map(|s| s.generation);
                    if current != Some(generation) {
                        return;
                    }
                    let Some(item) = lock(&queue).next() else {
                        return;
                    };
                    let (ok, name) = match item {
                        Work::Step(base, head) => {
                            let saved = growth::step(&repo.path, &base, &head)
                                .ok()
                                .and_then(|d| serde_json::to_string(&d).ok())
                                .and_then(|json| {
                                    store.save_growth_step(&repo.id, &base, &head, &json).ok()
                                })
                                .is_some();
                            (saved, step_key(&base, &head))
                        }
                        Work::File(file) => {
                            let saved = blame::blame(&repo.path, &tip, &file.path)
                                .ok()
                                .and_then(|runs| serde_json::to_string(&runs).ok())
                                .and_then(|json| {
                                    store
                                        .save_blame(&repo.id, &file.path, &file.blob, &json)
                                        .ok()
                                })
                                .is_some();
                            (saved, file.path)
                        }
                    };
                    if !ok
                        && let Some(s) = lock(&states).get_mut(&repo.id)
                        && s.generation == generation
                    {
                        s.failed.insert(name);
                    }
                    if ok {
                        done.fetch_add(1, Ordering::Relaxed);
                    } else {
                        failed.fetch_add(1, Ordering::Relaxed);
                    }
                }
            }));
        }
        let (states, console, repo) = (
            Arc::clone(&self.states),
            Arc::clone(&self.console),
            repo.clone(),
        );
        thread::spawn(move || {
            for w in workers {
                let _ = w.join();
            }
            let current = {
                let mut states = lock(&states);
                match states.get_mut(&repo.id) {
                    Some(s) if s.generation == generation => {
                        s.running = false;
                        true
                    }
                    _ => false,
                }
            };
            let (done, failed) = (done.load(Ordering::Relaxed), failed.load(Ordering::Relaxed));
            let text = if current {
                format!("Read the code: {done} steps and files, {failed} failed")
            } else {
                format!("Stopped reading the code after {done} steps and files: the trunk moved")
            };
            console.push(
                ConsoleEntry::new(EntryKind::Info, Some(&repo.name), text)
                    .failed(failed > 0)
                    .took(started.elapsed().as_millis() as u64),
            );
        });
    }
}
