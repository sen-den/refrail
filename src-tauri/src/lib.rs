pub mod blame;
pub mod blob;
pub mod ci;
pub mod cilog;
pub mod claude;
pub mod code;
pub mod commit;
pub mod console;
pub mod dbview;
pub mod deploy;
pub mod diff;
pub mod discovery;
pub mod encoding;
pub mod files;
pub mod git;
pub mod github;
pub mod graph;
pub mod grep;
pub mod history;
pub mod ignored;
pub mod merge;
pub mod open;
pub mod ops;
pub mod panes;
mod picture;
pub mod projects;
pub mod rail;
pub mod refs;
pub mod schedule;
pub mod settings;
pub mod stats;
pub mod store;
pub mod tray;
pub mod unread;
pub mod watch;
pub mod woodpecker;
pub mod worktree;

#[cfg(test)]
mod testutil;

use std::cell::Cell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager, RunEvent, WindowEvent};
use tauri_plugin_notification::NotificationExt;

use crate::cilog::{CiLog, CiLogs, LogError, LogRef, LogSource};
use crate::claude::ClaudeStatus;
use crate::claude::digest::DigestState;
use crate::claude::review::ReviewState;
use crate::code::map::CodeMap;
use crate::code::{Code, CodeInsights};
use crate::commit::{CommitDetails, FileChange};
use crate::console::{Console, ConsoleEntry, EntryKind};
use crate::diff::{DiffSpec, FileDiff};
use crate::discovery::Repo;
use crate::github::{Check, Ci, CiSource, Github, GithubStatus, PullRequest, RepoId, ReviewThread};
use crate::graph::{Author, Graph, GraphSummary, LogFilter, Neighbors, Row};
use crate::ops::{Ops, Plan, Request, RunResult};
use crate::projects::Project;
use crate::refs::{Identity, Refs};
use crate::schedule::{RepoStatus, Schedule, ScheduleInfo, Sink, Target, Totals};
use crate::settings::Settings;
use crate::stats::board::RepoBoard;
use crate::stats::churn::Churn;
use crate::stats::patterns::Patterns;
use crate::stats::{StatsRepo, Summary};
use crate::store::Store;
use crate::watch::RefWatcher;

/// The folders scanned for repos and where they come from.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct Roots {
    roots: Vec<String>,
    /// "env" (REFRAIL_ROOTS, which the app cannot change), "saved", or "default".
    source: &'static str,
    default: Vec<String>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The store keeps app-wide preferences under this repo key.
const APP_PREFS: &str = "*";

fn paths(list: &[PathBuf]) -> Vec<String> {
    list.iter()
        .map(|p| p.to_string_lossy().into_owned())
        .collect()
}

fn initial_roots(settings: &Settings, store: &Store) -> Roots {
    let default = paths(&settings::default_roots());
    if settings.roots_from_env {
        return Roots {
            roots: paths(&settings.roots),
            source: "env",
            default,
        };
    }
    let saved: Option<Vec<String>> = store
        .prefs("roots")
        .ok()
        .and_then(|p| p.get(APP_PREFS).cloned())
        .and_then(|json| serde_json::from_str(&json).ok())
        .filter(|r: &Vec<String>| !r.is_empty());
    match saved {
        Some(roots) => Roots {
            roots,
            source: "saved",
            default,
        },
        None => Roots {
            roots: default.clone(),
            source: "default",
            default,
        },
    }
}

/// Event sent to the UI with the ids of repos whose refs moved.
const REPO_CHANGED: &str = "repo-changed";
/// Event with one repo's unread count and fetch state.
const REPO_STATUS: &str = "repo-status";
/// Event with the background fetch's schedule.
const SCHEDULE: &str = "schedule";
/// Event with a new Console line.
const CONSOLE_ENTRY: &str = "console-entry";
/// Event with the progress of an operation's step.
const OP_STEP: &str = "op-step";
/// Event with how many commits a search of the code has found so far.
const GRAPH_SEARCH: &str = "graph-search";
/// Least time between two progress events of one search.
const SEARCH_TICK: Duration = Duration::from_millis(200);

/// Graphs kept in memory (the full history and filtered views alike); loading another drops
/// the least recently used one.
const KEPT_GRAPHS: usize = 4;

struct AppState {
    settings: Settings,
    /// The folders scanned for repos (see `roots_info`).
    roots: Mutex<Roots>,
    graphs: Mutex<GraphStore>,
    searches: Searches,
    watcher: RefWatcher,
    schedule: Schedule,
    console: Arc<Console>,
    ops: Ops,
    store: Arc<Store>,
    github: Arc<Github>,
    ci_logs: CiLogs,
    code: Code,
}

/// The schedule reports to the webview (events), the tray (tooltip) and the OS (notifications).
struct AppSink {
    app: AppHandle,
}

impl Sink for AppSink {
    fn status(&self, status: &RepoStatus, totals: Totals) {
        let _ = self.app.emit(REPO_STATUS, status);
        tray::set_unread(&self.app, totals);
    }

    fn refs_changed(&self, ids: &[String]) {
        let _ = self.app.emit(REPO_CHANGED, ids);
    }

    fn notify(&self, title: &str, body: &str) {
        let _ = self
            .app
            .notification()
            .builder()
            .title(title)
            .body(body)
            .show();
    }

    fn schedule(&self, info: &ScheduleInfo) {
        let _ = self.app.emit(SCHEDULE, info);
    }
}

/// Loaded views by key, least recently used first.
#[derive(Default)]
struct GraphStore {
    views: Vec<View>,
}

struct View {
    key: String,
    path: String,
    graph: Arc<Graph>,
    summary: GraphSummary,
}

impl GraphStore {
    fn get(&mut self, key: &str) -> Option<(Arc<Graph>, GraphSummary)> {
        let index = self.views.iter().position(|v| v.key == key)?;
        let view = self.views.remove(index);
        let found = (Arc::clone(&view.graph), view.summary.clone());
        self.views.push(view);
        Some(found)
    }

    fn put(
        &mut self,
        path: &str,
        key: String,
        graph: Graph,
        mut summary: GraphSummary,
    ) -> Arc<Graph> {
        summary.key = key.clone();
        let graph = Arc::new(graph);
        self.views.retain(|v| v.key != key);
        self.views.push(View {
            key,
            path: path.to_string(),
            graph: Arc::clone(&graph),
            summary,
        });
        let excess = self.views.len().saturating_sub(KEPT_GRAPHS);
        self.views.drain(..excess);
        graph
    }

    fn forget(&mut self, path: &str) {
        self.views.retain(|v| v.path != path);
    }
}

/// The key of a view: the repo path and the filter, as the UI passes them back.
fn view_key(path: &str, filter: &LogFilter) -> String {
    format!(
        "{path}\n{}",
        serde_json::to_string(filter).unwrap_or_default()
    )
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Discovery {
    roots: Vec<String>,
    repos: Vec<Repo>,
    /// Ids of the repos found that are hidden from the rail.
    hidden: Vec<String>,
    /// Every saved project, also with repos this scan did not find.
    projects: Vec<Project>,
    elapsed_ms: u64,
    /// Repos whose refs cannot be watched, with the reason.
    watch_errors: Vec<(String, String)>,
}

/// Runs blocking work (git, file walks) off the async runtime.
async fn blocking<T, F>(work: F) -> Result<T, String>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T, String> + Send + 'static,
{
    tauri::async_runtime::spawn_blocking(work)
        .await
        .map_err(|e| e.to_string())?
}

/// Version of the git on PATH and whether replay-based operations are available.
#[tauri::command]
async fn git_info() -> Result<git::GitInfo, String> {
    blocking(|| git::info().map_err(|e| e.to_string())).await
}

/// Scans the root folders and starts watching every repo found. Dirty flags are left empty
/// (`git status` is the slow part); `refresh_repo` fills them in per repo.
#[tauri::command]
async fn discover(app: AppHandle) -> Result<Discovery, String> {
    blocking(move || {
        let state = app.state::<AppState>();
        let started = Instant::now();
        let roots: Vec<PathBuf> = lock(&state.roots).roots.iter().map(PathBuf::from).collect();
        let repos = discovery::discover_quick(&roots, &state.settings.scan);
        let watched: Vec<(String, PathBuf)> = repos
            .iter()
            .filter(|r| r.error.is_none())
            .map(|r| (r.id.clone(), PathBuf::from(&r.id)))
            .collect();
        let watch_errors = state.watcher.set(&watched);
        state.schedule.set_repos(
            repos
                .iter()
                .filter(|r| r.error.is_none())
                .map(|r| Target {
                    id: r.id.clone(),
                    name: r.name.clone(),
                    path: PathBuf::from(&r.path),
                })
                .collect(),
        );
        let hidden = state.store.prefs(schedule::HIDDEN).unwrap_or_default();
        let hidden = repos
            .iter()
            .filter(|r| hidden.contains_key(&r.id))
            .map(|r| r.id.clone())
            .collect();
        Ok(Discovery {
            roots: paths(&roots),
            repos,
            hidden,
            projects: projects::load(&state.store),
            elapsed_ms: started.elapsed().as_millis() as u64,
            watch_errors,
        })
    })
    .await
}

/// Re-reads one repo (worktrees, branches, dirty flags), given any folder inside it.
#[tauri::command]
async fn refresh_repo(app: AppHandle, path: String) -> Result<Repo, String> {
    blocking(move || {
        let state = app.state::<AppState>();
        let roots: Vec<PathBuf> = lock(&state.roots).roots.iter().map(PathBuf::from).collect();
        discovery::discover_one(Path::new(&path), &roots).map_err(|e| e.to_string())
    })
    .await
}

/// The matching passes running (users, dates, text), by view key, so one whose search the
/// user has since changed can be stopped.
#[derive(Default)]
struct Searches(Mutex<HashMap<String, Arc<AtomicBool>>>);

/// How far a search of the code has got.
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct SearchProgress {
    path: String,
    text: String,
    search: graph::SearchIn,
    /// Commits found so far.
    found: usize,
}

/// Reads and lays out the history of the repo at `path` as the filter narrows it, and returns
/// its summary with the key the other graph commands take. A view already loaded is reused
/// unless `reload` is set (refs moved), which drops every view of the repo. A search of the
/// code reports the commits found so far as `graph-search` events.
#[tauri::command]
async fn graph_load(
    app: AppHandle,
    path: String,
    filter: Option<LogFilter>,
    reload: Option<bool>,
) -> Result<GraphSummary, String> {
    blocking(move || {
        let state = app.state::<AppState>();
        let filter = filter.unwrap_or_default();
        let last = Cell::new(None::<Instant>);
        let found = |found: usize| {
            if !filter.searches_code() || last.get().is_some_and(|t| t.elapsed() < SEARCH_TICK) {
                return;
            }
            last.set(Some(Instant::now()));
            let progress = SearchProgress {
                path: path.clone(),
                text: filter.text.clone().unwrap_or_default(),
                search: filter.search,
                found,
            };
            let _ = app.emit(GRAPH_SEARCH, progress);
        };
        load_view(
            &state.graphs,
            &state.searches,
            &path,
            &filter,
            reload.unwrap_or(false),
            &state.settings.layout,
            &found,
        )
    })
    .await
}

/// Stops the matching pass a `graph_load` of this view is running, if any: the user has
/// changed the search since. That load then fails, and its result is not wanted.
#[tauri::command]
fn graph_cancel(app: AppHandle, path: String, filter: Option<LogFilter>) {
    let key = view_key(&path, &filter.unwrap_or_default());
    if let Some(flag) = lock(&app.state::<AppState>().searches.0).get(&key) {
        flag.store(true, Ordering::SeqCst);
    }
}

/// The body of `graph_load`. The store is locked only around each lookup and insert, never
/// while git runs, so other views stay readable during a load.
fn load_view(
    graphs: &Mutex<GraphStore>,
    searches: &Searches,
    path: &str,
    filter: &LogFilter,
    reload: bool,
    layout: &graph::LayoutOptions,
    found: &dyn Fn(usize),
) -> Result<GraphSummary, String> {
    filter.validate()?;
    let store = || graphs.lock().unwrap_or_else(PoisonError::into_inner);
    if reload {
        store().forget(path);
    }
    let key = view_key(path, filter);
    let cached = store().get(&key);
    if let Some((_, summary)) = cached {
        return Ok(summary);
    }
    let base_filter = filter.structural();
    let base_key = view_key(path, &base_filter);
    // Bound first: a guard taken in a match scrutinee would live through the arms.
    let cached = store().get(&base_key);
    let base = match cached {
        Some((graph, _)) => graph,
        None => {
            let (graph, summary) =
                graph::load(Path::new(path), &base_filter, layout).map_err(|e| e.to_string())?;
            store().put(path, base_key.clone(), graph, summary)
        }
    };
    if key != base_key {
        let flag = Arc::new(AtomicBool::new(false));
        lock(&searches.0).insert(key.clone(), Arc::clone(&flag));
        let narrowed = graph::narrow_watched(
            &base,
            Path::new(path),
            filter,
            layout,
            Some(Arc::clone(&flag)),
            found,
        );
        {
            let mut running = lock(&searches.0);
            if running.get(&key).is_some_and(|f| Arc::ptr_eq(f, &flag)) {
                running.remove(&key);
            }
        }
        let (graph, summary) = narrowed.map_err(|e| e.to_string())?;
        store().put(path, key.clone(), graph, summary);
    }
    let loaded = store().get(&key);
    loaded
        .map(|(_, summary)| summary)
        .ok_or_else(|| "the view was dropped while loading".to_string())
}

fn loaded(app: &AppHandle, key: &str) -> Result<Arc<Graph>, String> {
    app.state::<AppState>()
        .graphs
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(key)
        .map(|(graph, _)| graph)
        .ok_or_else(|| "this view is no longer loaded".to_string())
}

/// Rows `offset..offset + count` of a view loaded with `graph_load`. In the open repo,
/// commits that arrived since it was last opened are marked `unseen`.
#[tauri::command]
async fn graph_rows(
    app: AppHandle,
    key: String,
    offset: usize,
    count: usize,
    show_long_edges: Option<bool>,
) -> Result<Vec<Row>, String> {
    blocking(move || {
        let graph = loaded(&app, &key)?;
        let mut rows = graph.rows(offset, count.min(2000), show_long_edges.unwrap_or(false));
        let path = key.split_once('\n').map_or(key.as_str(), |(path, _)| path);
        if let Some(unseen) = app.state::<AppState>().schedule.unseen_in(Path::new(path)) {
            for row in &mut rows {
                row.unseen = unseen.contains(&row.oid);
            }
        }
        Ok(rows)
    })
    .await
}

/// The rows of commits in a view (None for a commit the view does not show), so the UI can
/// keep its selection across a reload and jump to a branch.
#[tauri::command]
async fn graph_find(
    app: AppHandle,
    key: String,
    oids: Vec<String>,
) -> Result<Vec<Option<u32>>, String> {
    blocking(move || {
        let graph = loaded(&app, &key)?;
        Ok(oids
            .iter()
            .map(|oid| {
                graph.commits.find(oid).or_else(|| {
                    let rows = graph.commits.find_prefix(oid);
                    (rows.len() == 1).then(|| rows[0])
                })
            })
            .collect())
    })
    .await
}

/// A row's first parent and nearest child in a view, for the log's ← and →.
#[tauri::command]
async fn graph_neighbors(app: AppHandle, key: String, row: u32) -> Result<Neighbors, String> {
    blocking(move || {
        let graph = loaded(&app, &key)?;
        if row as usize >= graph.commits.len() {
            return Err("that row is no longer in the view".into());
        }
        Ok(graph.commits.neighbors(row as usize))
    })
    .await
}

/// A dotted edge of a collapsed view, as a click on it opens it: its two commits, and which of
/// the collapsed runs (`collapse_runs`) lie on it.
#[derive(Serialize)]
struct Gap {
    up: String,
    down: String,
    runs: Vec<String>,
}

/// The gap between rows `up` and `down` of a view. The runs are looked up in the view's full
/// history (its branches and paths), where the hidden commits still are.
#[tauri::command]
async fn graph_gap(
    app: AppHandle,
    key: String,
    up: u32,
    down: u32,
    runs: Vec<String>,
) -> Result<Gap, String> {
    blocking(move || {
        let view = loaded(&app, &key)?;
        let rows = view.commits.len();
        if up as usize >= rows || down as usize >= rows {
            return Err("that edge is no longer in the view".into());
        }
        let up = view.commits.oid(up as usize).to_string();
        let down = view.commits.oid(down as usize).to_string();
        let (path, filter) = key.split_once('\n').ok_or("not a view key")?;
        let filter: LogFilter = serde_json::from_str(filter).map_err(|e| e.to_string())?;
        let state = app.state::<AppState>();
        let base = load_view(
            &state.graphs,
            &state.searches,
            path,
            &filter.structural(),
            false,
            &state.settings.layout,
            &|_| {},
        )?;
        let runs = loaded(&app, &base.key)?.commits.on_gap(&up, &down, &runs);
        Ok(Gap { up, down, runs })
    })
    .await
}

/// Authors of a view with their commit counts, for the User filter.
#[tauri::command]
async fn graph_authors(app: AppHandle, key: String) -> Result<Vec<Author>, String> {
    blocking(move || Ok(loaded(&app, &key)?.commits.authors())).await
}

/// Branches and tags for the branch tree.
#[tauri::command]
async fn repo_refs(path: String) -> Result<Refs, String> {
    blocking(move || refs::list(Path::new(&path)).map_err(|e| e.to_string())).await
}

/// The user's names and emails in this repo, `.mailmap` applied, to mark their own commits.
#[tauri::command]
async fn repo_identity(path: String) -> Result<Identity, String> {
    blocking(move || refs::identity(Path::new(&path)).map_err(|e| e.to_string())).await
}

/// Messages, authors and dates of the selected commits.
#[tauri::command]
async fn commit_details(path: String, oids: Vec<String>) -> Result<Vec<CommitDetails>, String> {
    blocking(move || commit::details(Path::new(&path), &oids).map_err(|e| e.to_string())).await
}

/// The commits as one patch, in the order given, for the clipboard.
#[tauri::command]
async fn commit_patch(path: String, oids: Vec<String>) -> Result<commit::PatchText, String> {
    blocking(move || commit::patch(Path::new(&path), &oids).map_err(|e| e.to_string())).await
}

/// Which hex strings of a message are this repo's commits (their full ids).
#[tauri::command]
async fn commit_resolve(path: String, ids: Vec<String>) -> Result<Vec<Option<String>>, String> {
    blocking(move || commit::resolve(Path::new(&path), &ids).map_err(|e| e.to_string())).await
}

/// Files changed by the selected commits, merged into one list.
#[tauri::command]
async fn commit_files(path: String, oids: Vec<String>) -> Result<Vec<FileChange>, String> {
    blocking(move || commit::changed_files(Path::new(&path), &oids).map_err(|e| e.to_string()))
        .await
}

/// Lines added and removed by the selected commits, per file, as their Diff tab counts them.
#[tauri::command]
async fn commit_lines(path: String, oids: Vec<String>) -> Result<diff::LineCounts, String> {
    blocking(move || diff::commit_lines(Path::new(&path), &oids).map_err(|e| e.to_string())).await
}

/// Branches containing a commit ("In N branches").
#[tauri::command]
async fn commit_branches(path: String, oid: String) -> Result<Vec<String>, String> {
    blocking(move || refs::containing(Path::new(&path), &oid).map_err(|e| e.to_string())).await
}

/// The files of a repo's HEAD, for "Go to anything" (Ctrl+K).
#[tauri::command]
async fn repo_files(path: String) -> Result<files::RepoFiles, String> {
    blocking(move || files::repo_files(Path::new(&path)).map_err(|e| e.to_string())).await
}

/// The files of a revision (a branch, tag or commit), for the Files tab.
#[tauri::command]
async fn repo_tree(path: String, rev: String) -> Result<files::RepoTree, String> {
    blocking(move || files::repo_tree(Path::new(&path), &rev).map_err(|e| e.to_string())).await
}

/// Find in files at a commit (`git grep`); a new search stops the one before it.
#[tauri::command]
async fn files_grep(
    path: String,
    commit: String,
    query: grep::GrepQuery,
) -> Result<grep::GrepAnswer, String> {
    blocking(move || grep::grep(Path::new(&path), &commit, &query).map_err(|e| e.to_string())).await
}

/// An encoding the viewer asked for by name; none means "guess".
fn asked_encoding(name: Option<String>) -> Result<Option<encoding::Encoding>, String> {
    match name {
        None => Ok(None),
        Some(name) => encoding::Encoding::named(&name)
            .map(Some)
            .ok_or_else(|| format!("refrail does not read {name}")),
    }
}

/// A file's text at a commit: its first 2 MB with long lines cut, or with `whole` all of it, in
/// `encoding` or the one its bytes suggest.
#[tauri::command]
async fn file_text(
    path: String,
    commit: String,
    file: String,
    whole: bool,
    encoding: Option<String>,
) -> Result<files::FileText, String> {
    let encoding = asked_encoding(encoding)?;
    blocking(move || {
        files::file_text(Path::new(&path), &commit, &file, whole, encoding)
            .map_err(|e| e.to_string())
    })
    .await
}

/// A picture's bytes at a commit, for the Files tab: empty when the commit has no such file.
#[tauri::command]
async fn file_picture(
    path: String,
    commit: String,
    file: String,
) -> Result<tauri::ipc::Response, String> {
    blocking(move || {
        match picture::at_commit(Path::new(&path), &commit, &file).map_err(|e| e.to_string())? {
            picture::Picture::Bytes(bytes) => Ok(tauri::ipc::Response::new(bytes)),
            picture::Picture::Absent => Ok(tauri::ipc::Response::new(Vec::new())),
            picture::Picture::TooBig(size) => Err(picture::too_big(size)),
        }
    })
    .await
}

/// What git ignores in a checkout, shown in the Files tab beside the checked-out revision.
#[tauri::command]
async fn ignored_files(path: String) -> Result<ignored::Ignored, String> {
    blocking(move || ignored::listing(Path::new(&path)).map_err(|e| e.to_string())).await
}

/// An ignored folder's entries, read from disk when the Files tab opens it.
#[tauri::command]
async fn ignored_folder(path: String, folder: String) -> Result<ignored::Ignored, String> {
    blocking(move || ignored::folder(Path::new(&path), &folder).map_err(|e| e.to_string())).await
}

/// An ignored file's text as it is on disk.
#[tauri::command]
async fn ignored_text(
    path: String,
    file: String,
    whole: bool,
    encoding: Option<String>,
) -> Result<files::FileText, String> {
    let encoding = asked_encoding(encoding)?;
    blocking(move || {
        ignored::text(Path::new(&path), &file, whole, encoding).map_err(|e| e.to_string())
    })
    .await
}

/// An ignored picture's bytes as they are on disk.
#[tauri::command]
async fn ignored_picture(path: String, file: String) -> Result<tauri::ipc::Response, String> {
    blocking(move || {
        match ignored::picture(Path::new(&path), &file).map_err(|e| e.to_string())? {
            picture::Picture::Bytes(bytes) => Ok(tauri::ipc::Response::new(bytes)),
            picture::Picture::Absent => Ok(tauri::ipc::Response::new(Vec::new())),
            picture::Picture::TooBig(size) => Err(picture::too_big(size)),
        }
    })
    .await
}

/// What a refusal of refrail's own says, without the "`refrail`:" a git error starts with.
fn said(e: git::GitError) -> String {
    match e {
        git::GitError::Output { command, message } if command == "refrail" => message,
        e => e.to_string(),
    }
}

/// A file's bytes for a viewer that is not text (a PDF, `kind`): at `commit`, or from disk when
/// `commit` is None and git ignores the file.
#[tauri::command]
async fn file_bytes(
    path: String,
    commit: Option<String>,
    file: String,
    kind: String,
) -> Result<tauri::ipc::Response, String> {
    let kind = blob::Kind::named(&kind).ok_or_else(|| format!("not a kind of file: {kind}"))?;
    blocking(move || {
        blob::read(Path::new(&path), commit.as_deref(), &file, kind)
            .map(tauri::ipc::Response::new)
            .map_err(said)
    })
    .await
}

/// Open: `file` handed to the app the system opens it with. With `checkout` (the checked-out
/// revision, or a file git ignores) the checkout's own file; otherwise a read-only copy of the
/// file at `commit`. Documents only (`open::OPENABLE`). Logged to the Console.
#[tauri::command]
async fn file_open(
    app: AppHandle,
    path: String,
    commit: String,
    file: String,
    checkout: bool,
) -> Result<String, String> {
    blocking(move || {
        let repo = Path::new(&path);
        let name = repo.file_name().map(|n| n.to_string_lossy().into_owned());
        let result = open::target(repo, &commit, &file, checkout).and_then(|target| {
            if open::dry() {
                return Ok(target);
            }
            tauri_plugin_opener::open_path(&target, None::<&str>)
                .map(|()| target)
                .map_err(|e| ignored::refused(format!("the system could not open {file}: {e}")))
        });
        let copy = result.as_ref().is_ok_and(|t| open::is_copy(t));
        let entry = ConsoleEntry::new(
            EntryKind::Info,
            name.as_deref(),
            if copy {
                format!(
                    "Opened a read-only copy of {file} at {} in its app",
                    &commit[..commit.len().min(8)]
                )
            } else {
                format!("Opened {file} in its app")
            },
        );
        let state = app.state::<AppState>();
        match result {
            Ok(target) => {
                let shown = target.display().to_string();
                state.console.push(entry.output(open::logged(&target)));
                Ok(shown)
            }
            Err(e) => {
                let message = said(e);
                state
                    .console
                    .push(entry.failed(true).output(message.clone()));
                Err(message)
            }
        }
    })
    .await
}

/// Show in folder: the file manager opened at the checkout's `file`, selected. Logged to the
/// Console.
#[tauri::command]
async fn file_reveal(app: AppHandle, path: String, file: String) -> Result<(), String> {
    blocking(move || {
        let repo = Path::new(&path);
        let name = repo.file_name().map(|n| n.to_string_lossy().into_owned());
        let result = open::on_disk(repo, &file).and_then(|target| {
            if open::dry() {
                return Ok(target);
            }
            tauri_plugin_opener::reveal_item_in_dir(&target)
                .map(|()| target)
                .map_err(|e| ignored::refused(format!("the system could not show {file}: {e}")))
        });
        let entry = ConsoleEntry::new(
            EntryKind::Info,
            name.as_deref(),
            format!("Showed {file} in its folder"),
        );
        let state = app.state::<AppState>();
        match result {
            Ok(target) => {
                state.console.push(entry.output(open::logged(&target)));
                Ok(())
            }
            Err(e) => {
                let message = said(e);
                state
                    .console
                    .push(entry.failed(true).output(message.clone()));
                Err(message)
            }
        }
    })
    .await
}

/// A SQLite database of the Files tab opened read only (`dbview`): at `commit`, or from disk when
/// `commit` is None and git ignores it; `mode` is "auto", "copy" or "inplace".
#[tauri::command]
async fn db_open(
    path: String,
    commit: Option<String>,
    file: String,
    mode: String,
) -> Result<dbview::DbInfo, String> {
    let mode = dbview::Mode::named(&mode).ok_or_else(|| format!("not a mode: {mode}"))?;
    blocking(move || dbview::open(Path::new(&path), commit.as_deref(), &file, mode).map_err(said))
        .await
}

/// A page of a table's rows.
#[tauri::command]
async fn db_rows(
    id: u64,
    table: String,
    offset: u64,
    limit: u64,
) -> Result<dbview::DbRows, String> {
    blocking(move || dbview::rows(id, &table, offset, limit).map_err(said)).await
}

/// A table's row count, which may take a while on a big one.
#[tauri::command]
async fn db_count(id: u64, table: String) -> Result<u64, String> {
    blocking(move || dbview::count(id, &table).map_err(said)).await
}

/// A statement of the query box: one, read-only.
#[tauri::command]
async fn db_query(id: u64, sql: String) -> Result<dbview::DbRows, String> {
    blocking(move || dbview::query(id, &sql).map_err(said)).await
}

/// The viewer left the database.
#[tauri::command]
fn db_close(id: u64) {
    dbview::close(id);
}

/// Who wrote each line of a file at a commit, for the Files tab's blame column.
#[tauri::command]
async fn file_blame(
    path: String,
    commit: String,
    file: String,
) -> Result<blame::FileBlame, String> {
    blocking(move || {
        blame::at(Path::new(&path), &commit, &file, false)
            .map(|b| blame::FileBlame::clone(&b))
            .map_err(|e| e.to_string())
    })
    .await
}

/// A line followed back past the commit that wrote it, for "Blame before this change".
#[tauri::command]
async fn blame_previous(
    path: String,
    commit: String,
    file: String,
    line: u32,
) -> Result<Option<blame::Previous>, String> {
    blocking(move || {
        blame::previous(Path::new(&path), &commit, &file, line).map_err(|e| e.to_string())
    })
    .await
}

/// Files a diff tab lists: the selection's changes, or a branch's since it left its base.
#[tauri::command]
async fn diff_files(path: String, spec: DiffSpec) -> Result<Vec<FileChange>, String> {
    blocking(move || diff::files(Path::new(&path), &spec).map_err(|e| e.to_string())).await
}

/// Lines added and removed per file under a spec, as the Diff tab counts them.
#[tauri::command]
async fn diff_lines(path: String, spec: DiffSpec) -> Result<diff::LineCounts, String> {
    blocking(move || diff::lines(Path::new(&path), &spec).map_err(|e| e.to_string())).await
}

/// One file's unified diff under a spec (with its old name when it was renamed), with the
/// whole file or the changes, and whitespace kept or left out, as the viewer asks.
#[tauri::command]
async fn diff_file(
    path: String,
    spec: DiffSpec,
    file: String,
    old_path: Option<String>,
    options: Option<diff::Options>,
) -> Result<FileDiff, String> {
    blocking(move || {
        diff::file_diff(
            Path::new(&path),
            &spec,
            &file,
            old_path.as_deref(),
            options.unwrap_or_default(),
        )
        .map_err(|e| e.to_string())
    })
    .await
}

/// The commit each side of each section of a file's diff is read at, for a link to a line.
#[tauri::command]
async fn diff_sides(
    path: String,
    spec: DiffSpec,
    sections: Vec<blame::SectionFile>,
) -> Result<Vec<(Option<String>, Option<String>)>, String> {
    blocking(move || {
        blame::diff_sides(Path::new(&path), &spec, &sections).map_err(|e| e.to_string())
    })
    .await
}

/// The commits that changed a file up to `rev`, following renames, each with its path then.
#[tauri::command]
async fn file_history(
    path: String,
    rev: String,
    file: String,
) -> Result<history::FileHistory, String> {
    blocking(move || {
        history::file_history(Path::new(&path), &rev, &file).map_err(|e| e.to_string())
    })
    .await
}

/// The commits that changed lines `start` to `end` of a file as they are at `rev`, each with only
/// that part of its diff (`git log -L`).
#[tauri::command]
async fn line_history(
    path: String,
    rev: String,
    file: String,
    start: u32,
    end: u32,
) -> Result<history::LineHistory, String> {
    blocking(move || {
        history::line_history(Path::new(&path), &rev, &file, start, end).map_err(|e| e.to_string())
    })
    .await
}

/// A picture at one side of a section of a file's diff, as raw bytes (an ArrayBuffer in the UI,
/// no JSON): empty when the side has no commit, refused with a message over the size cap.
#[tauri::command]
async fn diff_picture(
    path: String,
    spec: DiffSpec,
    sections: Vec<blame::SectionFile>,
    section: usize,
    left: bool,
    file: String,
) -> Result<tauri::ipc::Response, String> {
    blocking(move || {
        match picture::at_side(Path::new(&path), &spec, &sections, section, left, &file)
            .map_err(|e| e.to_string())?
        {
            picture::Picture::Bytes(bytes) => Ok(tauri::ipc::Response::new(bytes)),
            picture::Picture::Absent => Ok(tauri::ipc::Response::new(Vec::new())),
            picture::Picture::TooBig(size) => Err(picture::too_big(size)),
        }
    })
    .await
}

/// Whether origin has a commit, so a GitHub link to it opens.
#[tauri::command]
async fn commit_on_origin(path: String, oid: String) -> Result<bool, String> {
    blocking(move || blame::on_origin(Path::new(&path), &oid).map_err(|e| e.to_string())).await
}

/// Whether each branch tip merges into the trunk's tip without conflicts, for the branch board:
/// `git merge-tree` with its objects in a throwaway folder, at most 4 at once.
#[tauri::command]
async fn merge_checks(
    path: String,
    trunk: String,
    branches: Vec<String>,
) -> Result<Vec<Result<merge::MergeCheck, String>>, String> {
    blocking(move || Ok(merge::check_all(Path::new(&path), &trunk, &branches))).await
}

/// How a worktree stands, for its Changes tab: a fingerprint that changes with anything the
/// tab shows, the number of files, the branch and its distance from origin's trunk.
#[tauri::command]
async fn worktree_status(
    path: String,
    worktree: String,
) -> Result<worktree::WorktreeStatus, String> {
    blocking(move || worktree::status(Path::new(&path), &worktree).map_err(|e| e.to_string())).await
}

/// Who wrote each line of both sides of each section of a file's diff, for the viewers'
/// blame column, blamed with `-w` when the viewer ignores whitespace.
#[tauri::command]
async fn diff_blame(
    path: String,
    spec: DiffSpec,
    sections: Vec<blame::SectionFile>,
    whitespace: Option<diff::Whitespace>,
) -> Result<Vec<blame::SideBlame>, String> {
    blocking(move || {
        blame::diff_blame(
            Path::new(&path),
            &spec,
            &sections,
            whitespace.unwrap_or_default(),
        )
        .map_err(|e| e.to_string())
    })
    .await
}

/// Unread counts and fetch state of every repo counted so far.
#[tauri::command]
async fn repo_statuses(app: AppHandle) -> Vec<RepoStatus> {
    app.state::<AppState>().schedule.statuses()
}

/// When the background fetch runs next and how the last round went.
#[tauri::command]
async fn schedule_info(app: AppHandle) -> ScheduleInfo {
    app.state::<AppState>().schedule.info()
}

/// The user opened a repo: commits since the previous open get "new" marks in the log, and a
/// new snapshot of the origin tips clears its badge.
#[tauri::command]
async fn unread_open(app: AppHandle, id: String, path: String) -> Result<RepoStatus, String> {
    blocking(move || app.state::<AppState>().schedule.open(&id, Path::new(&path))).await
}

/// Clears a repo's badge without opening it: a new snapshot of its origin tips.
#[tauri::command]
async fn unread_mark_read(app: AppHandle, id: String, path: String) -> Result<RepoStatus, String> {
    blocking(move || {
        app.state::<AppState>()
            .schedule
            .mark_read(&id, Path::new(&path))
    })
    .await
}

/// Which moves on origin a repo notifies about: rules, everything, or off.
#[tauri::command]
async fn set_notify(app: AppHandle, id: String, level: schedule::Notify) {
    app.state::<AppState>().schedule.set_notify(&id, level);
}

/// Hides a repo from the rail, the background fetch, the notifications and the tray's count,
/// or shows it again.
#[tauri::command]
async fn set_hidden(app: AppHandle, id: String, hidden: bool) {
    app.state::<AppState>().schedule.set_hidden(&id, hidden);
}

/// Fetches these repos now, or every repo but the hidden ones with None (`git fetch --prune
/// origin` in each).
#[tauri::command]
async fn fetch_repos(app: AppHandle, ids: Option<Vec<String>>) {
    app.state::<AppState>().schedule.fetch_now(ids);
}

/// The Console tab's lines so far.
#[tauri::command]
async fn console_entries(app: AppHandle) -> Vec<ConsoleEntry> {
    app.state::<AppState>().console.entries()
}

/// Plans an operation: what it would do, the exact git commands, or why it cannot run. Only
/// read-only git runs here.
#[tauri::command]
async fn op_plan(
    app: AppHandle,
    name: String,
    path: String,
    request: Request,
) -> Result<Plan, String> {
    blocking(move || {
        app.state::<AppState>()
            .ops
            .plan(
                Path::new(&path),
                &name,
                &request,
                &*app.state::<AppState>().github,
            )
            .map_err(|e| e.to_string())
    })
    .await
}

/// Runs a plan the user confirmed, step by step (`op-step` events), logging each command to
/// the Console. `id` names the repo, so its own pushes do not come back as notifications.
/// `typed` is what the user typed for a plan that asks for a phrase (rebase as its authors).
#[tauri::command]
async fn op_run(
    app: AppHandle,
    id: String,
    path: String,
    plan: u64,
    typed: Option<String>,
) -> Result<RunResult, String> {
    blocking(move || {
        let state = app.state::<AppState>();
        let emitter = app.clone();
        let result = state
            .ops
            .run(plan, typed.as_deref(), &state.console, |event| {
                let _ = emitter.emit(OP_STEP, event);
            });
        // What the operation pushed is the user's own: no notification about it, and once it
        // succeeded, nothing on the badge either.
        state.schedule.absorb(&id, Path::new(&path));
        if matches!(&result, Ok(r) if r.ok) {
            let _ = state.schedule.mark_read(&id, Path::new(&path));
        }
        result
    })
    .await
}

/// Seconds since the epoch.
fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

/// Activity, `time:` totals and hotspots of the last `days` days (all time when 0), ending
/// today in the viewer's time zone (`offset` minutes east of UTC), over one repo or a project's
/// repos. Each repo's id keys its stats cache.
#[tauri::command]
async fn stats_summary(
    app: AppHandle,
    repos: Vec<StatsRepo>,
    days: u32,
    offset: i32,
) -> Result<Summary, String> {
    blocking(move || {
        let state = app.state::<AppState>();
        stats::summary(&state.store, &repos, days, offset, now()).map_err(|e| e.to_string())
    })
    .await
}

/// Patterns in the last `days` days (all time when 0): commit types and scopes, change
/// coupling, reverts and quick fixes, tests alongside code, and the weekday-by-hour rhythm.
/// `zone` lists when the viewer's clock changes its offset, (seconds, minutes east of UTC), so
/// the rhythm keeps daylight saving time.
#[tauri::command]
async fn stats_patterns(
    app: AppHandle,
    repos: Vec<StatsRepo>,
    days: u32,
    offset: i32,
    zone: Vec<(i64, i32)>,
) -> Result<Patterns, String> {
    blocking(move || {
        let state = app.state::<AppState>();
        stats::patterns::patterns(&state.store, &repos, days, offset, &zone, now())
            .map_err(|e| e.to_string())
    })
    .await
}

/// The churn of the last `days` days (all time when 0): the lines added that were removed or
/// rewritten within three weeks. The first read of a commit's lines runs `git log -p`.
#[tauri::command]
async fn stats_churn(
    app: AppHandle,
    repos: Vec<StatsRepo>,
    days: u32,
    offset: i32,
) -> Result<Churn, String> {
    blocking(move || {
        let state = app.state::<AppState>();
        stats::churn::churn(&state.store, &repos, days, offset, now()).map_err(|e| e.to_string())
    })
    .await
}

/// The branch board of each repo: origin's branches with a commit in the last `days` days (all
/// of them when 0).
#[tauri::command]
async fn stats_board(
    app: AppHandle,
    repos: Vec<StatsRepo>,
    days: u32,
) -> Result<Vec<RepoBoard>, String> {
    blocking(move || {
        let state = app.state::<AppState>();
        stats::board::boards(&state.store, &repos, days, now()).map_err(|e| e.to_string())
    })
    .await
}

/// Insights from the code at the trunk's tip of one repo or a project's: survival, ownership and
/// growth from what has been read so far. Reading the rest (`git blame`, a file at a time) goes
/// on in the background; the UI asks again until every repo says it is done.
#[tauri::command]
async fn code_insights(app: AppHandle, repos: Vec<StatsRepo>) -> Result<CodeInsights, String> {
    blocking(move || {
        app.state::<AppState>()
            .code
            .insights(&repos, now())
            .map_err(|e| e.to_string())
    })
    .await
}

/// The code map of a repo or a project's repos: the trunk's tree with its lines alive by person
/// and month, and the history as what each commit changed. It starts the same background reading
/// as the Code insights.
#[tauri::command]
async fn code_map(app: AppHandle, repos: Vec<StatsRepo>) -> Result<CodeMap, String> {
    blocking(move || {
        app.state::<AppState>()
            .code
            .map(&repos, now())
            .map_err(|e| e.to_string())
    })
    .await
}

/// Saves the projects (named groups of repos) and returns them as kept.
#[tauri::command]
async fn save_projects(app: AppHandle, projects: Vec<Project>) -> Result<Vec<Project>, String> {
    blocking(move || projects::save(&app.state::<AppState>().store, projects)).await
}

/// The sizes of the panes the user dragged, by pane name.
#[tauri::command]
async fn pane_sizes(app: AppHandle) -> Result<panes::Sizes, String> {
    blocking(move || Ok(panes::load(&app.state::<AppState>().store))).await
}

#[tauri::command]
async fn save_pane_sizes(app: AppHandle, sizes: panes::Sizes) -> Result<(), String> {
    blocking(move || panes::save(&app.state::<AppState>().store, &sizes)).await
}

/// The rail's arrangement: pinned repos, the order of the repos of no project, folded projects
/// and repos shown with their worktrees, by key.
#[tauri::command]
async fn rail_lists(app: AppHandle) -> Result<rail::Lists, String> {
    blocking(move || Ok(rail::load(&app.state::<AppState>().store))).await
}

#[tauri::command]
async fn save_rail_lists(app: AppHandle, lists: rail::Lists) -> Result<(), String> {
    blocking(move || rail::save(&app.state::<AppState>().store, &lists)).await
}

/// Whether GitHub is connected, with which token and as whom.
#[tauri::command]
async fn github_status(app: AppHandle) -> Result<GithubStatus, String> {
    blocking(move || Ok(app.state::<AppState>().github.status())).await
}

/// Checks a personal access token with GitHub and saves it in the OS keychain.
#[tauri::command]
async fn github_save_token(app: AppHandle, token: String) -> Result<GithubStatus, String> {
    blocking(move || app.state::<AppState>().github.save_token(&token)).await
}

/// Removes the token saved in refrail.
#[tauri::command]
async fn github_forget_token(app: AppHandle) -> Result<GithubStatus, String> {
    blocking(move || Ok(app.state::<AppState>().github.forget_token())).await
}

/// Looks for a token again (after `gh auth login`, say).
#[tauri::command]
async fn github_rediscover(app: AppHandle) -> Result<GithubStatus, String> {
    blocking(move || Ok(app.state::<AppState>().github.rediscover())).await
}

/// The GitHub repo behind a checkout, or None when origin is not on github.com.
#[tauri::command]
async fn github_repo(app: AppHandle, path: String) -> Result<Option<RepoId>, String> {
    blocking(move || Ok(app.state::<AppState>().github.repo(Path::new(&path)))).await
}

/// The CI of these commits (the log's check column), from the cache where it cannot change.
#[tauri::command]
async fn github_checks(
    app: AppHandle,
    path: String,
    oids: Vec<String>,
) -> Result<HashMap<String, Option<Ci>>, String> {
    blocking(move || {
        let state = app.state::<AppState>();
        let repo = state
            .github
            .repo(Path::new(&path))
            .ok_or("origin is not on GitHub")?;
        let mut found = state
            .github
            .checks(&repo, &oids, false)
            .map_err(|e| e.to_string())?;
        ci::refresh_marks(state.ci_logs.woodpecker(), &mut found);
        Ok(found)
    })
    .await
}

/// What the branch board shows from GitHub: the open pull requests and the CI of the tips.
#[derive(Serialize)]
struct GithubBoard {
    prs: Vec<PullRequest>,
    ci: HashMap<String, Option<Ci>>,
}

#[tauri::command]
async fn github_board(
    app: AppHandle,
    path: String,
    tips: Vec<String>,
    fresh: bool,
) -> Result<GithubBoard, String> {
    blocking(move || {
        let state = app.state::<AppState>();
        let github = &state.github;
        let repo = github
            .repo(Path::new(&path))
            .ok_or("origin is not on GitHub")?;
        let prs = github
            .pull_requests(&repo, fresh)
            .map_err(|e| e.to_string())?;
        let mut ci = github
            .checks(&repo, &tips, fresh)
            .map_err(|e| e.to_string())?;
        ci::refresh_marks(state.ci_logs.woodpecker(), &mut ci);
        Ok(GithubBoard {
            prs: prs.as_ref().clone(),
            ci,
        })
    })
    .await
}

/// A compare tab's pull request and its review threads.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ReviewAnswer {
    number: u32,
    title: String,
    url: String,
    /// The commit the threads' lines belong to: the pull request's head.
    head_oid: String,
    /// The tab's head is that commit, so the threads sit at their lines.
    at_head: bool,
    threads: Vec<ReviewThread>,
}

/// The review threads of the open pull request of `head`'s branch (a full ref or a name); None
/// when the repo is not on GitHub or the branch has no open pull request.
#[tauri::command]
async fn github_review_threads(
    app: AppHandle,
    path: String,
    head: String,
) -> Result<Option<ReviewAnswer>, String> {
    blocking(move || {
        let github = &app.state::<AppState>().github;
        let Some(repo) = github.repo(Path::new(&path)) else {
            return Ok(None);
        };
        let branch = ["refs/heads/", "refs/remotes/origin/", "origin/"]
            .iter()
            .find_map(|p| head.strip_prefix(p))
            .unwrap_or(&head);
        let prs = github
            .pull_requests(&repo, false)
            .map_err(|e| e.to_string())?;
        let Some(pr) = prs.iter().find(|p| p.head == branch) else {
            return Ok(None);
        };
        let (head_oid, threads) = github
            .review_threads(&repo, pr, false)
            .map_err(|e| e.to_string())?;
        let tip = ops::plans::rev(Path::new(&path), &format!("{head}^{{commit}}"))
            .map_err(|e| e.to_string())?;
        Ok(Some(ReviewAnswer {
            number: pr.number,
            title: pr.title.clone(),
            url: pr.url.clone(),
            at_head: tip.as_deref() == Some(head_oid.as_str()),
            head_oid,
            threads: threads.as_ref().clone(),
        }))
    })
    .await
}

/// A failed or running check's log, the failing step first; a finished one from memory
/// unless `fresh`.
#[tauri::command]
async fn ci_log(app: AppHandle, log: LogRef, fresh: bool) -> Result<CiLog, LogError> {
    let answer = tauri::async_runtime::spawn_blocking(move || {
        app.state::<AppState>()
            .ci_logs
            .read(&log, fresh)
            .map(|l| l.as_ref().clone())
    })
    .await;
    answer.unwrap_or_else(|e| {
        Err(LogError {
            message: e.to_string(),
            token_for: None,
        })
    })
}

/// What the CI popover says about each check's log: whether refrail can read it, and whether a
/// Woodpecker server still needs a token.
#[tauri::command]
async fn ci_log_sources(app: AppHandle, checks: Vec<Check>) -> Result<Vec<LogSource>, String> {
    blocking(move || {
        let logs = &app.state::<AppState>().ci_logs;
        Ok(checks.iter().map(|c| logs.describe(c)).collect())
    })
    .await
}

/// Checks a Woodpecker token with its server and saves it in the OS keychain for that host;
/// returns whose token it is.
#[tauri::command]
async fn woodpecker_save_token(
    app: AppHandle,
    base: String,
    token: String,
) -> Result<String, String> {
    blocking(move || {
        app.state::<AppState>()
            .ci_logs
            .woodpecker()
            .save_token(&base, &token)
    })
    .await
}

/// Whether a Woodpecker token is saved for a host.
#[tauri::command]
async fn woodpecker_token_saved(app: AppHandle, host: String) -> Result<bool, String> {
    blocking(move || {
        Ok(app
            .state::<AppState>()
            .ci_logs
            .woodpecker()
            .has_token(&host.to_ascii_lowercase()))
    })
    .await
}

/// Removes the Woodpecker token saved for a host.
#[tauri::command]
async fn woodpecker_forget_token(app: AppHandle, host: String) -> Result<(), String> {
    blocking(move || {
        app.state::<AppState>()
            .ci_logs
            .woodpecker()
            .forget_token(&host);
        Ok(())
    })
    .await
}

/// The CI tab's repo: its CI as set by hand, turned off, or found in its commits' cached checks.
#[tauri::command]
async fn ci_info(app: AppHandle, id: String, path: String) -> Result<ci::CiInfo, String> {
    blocking(move || {
        let state = app.state::<AppState>();
        let github = state.github.repo(Path::new(&path)).map(|r| r.key());
        Ok(ci::info(
            &state.store,
            state.ci_logs.woodpecker(),
            &id,
            github,
        ))
    })
    .await
}

/// What the author chose for a repo's CI: `detect` again, `off`, or a Woodpecker server and the
/// repo's name there (looked up with the saved token).
#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
enum CiChoice {
    Detect,
    Off,
    Woodpecker { base: String, name: String },
}

#[tauri::command]
async fn ci_set(
    app: AppHandle,
    id: String,
    path: String,
    choice: CiChoice,
) -> Result<ci::CiInfo, String> {
    blocking(move || {
        let state = app.state::<AppState>();
        let setting = match choice {
            CiChoice::Detect => None,
            CiChoice::Off => Some(ci::Setting::Off),
            CiChoice::Woodpecker { base, name } => Some(ci::Setting::Set(ci::set_by_hand(
                state.ci_logs.woodpecker(),
                &base,
                &name,
            )?)),
        };
        ci::save_setting(&state.store, &id, setting.as_ref())?;
        let github = state.github.repo(Path::new(&path)).map(|r| r.key());
        Ok(ci::info(
            &state.store,
            state.ci_logs.woodpecker(),
            &id,
            github,
        ))
    })
    .await
}

/// A page of the repo's pipelines, newest first.
#[tauri::command]
async fn ci_runs(
    app: AppHandle,
    ci: ci::RepoCi,
    filter: ci::Filter,
) -> Result<ci::RunPage, String> {
    blocking(move || ci::runs(app.state::<AppState>().ci_logs.woodpecker(), &ci, &filter)).await
}

/// One pipeline with its workflows and steps.
#[tauri::command]
async fn ci_run(app: AppHandle, ci: ci::RepoCi, number: u64) -> Result<ci::RunDetail, String> {
    blocking(move || ci::detail(app.state::<AppState>().ci_logs.woodpecker(), &ci, number)).await
}

#[tauri::command]
async fn ci_crons(app: AppHandle, ci: ci::RepoCi) -> Result<Vec<woodpecker::Cron>, String> {
    blocking(move || ci::crons(app.state::<AppState>().ci_logs.woodpecker(), &ci)).await
}

/// An action's confirmation: its exact request, and for a build the commit it should take.
/// Nothing is sent.
#[tauri::command]
async fn ci_preview(
    path: String,
    ci: ci::RepoCi,
    action: ci::Action,
) -> Result<ci::Preview, String> {
    blocking(move || ci::preview(&ci, &action, Path::new(&path))).await
}

/// Sends a confirmed action (invariant 5) and logs it to the Console with the answer.
#[tauri::command]
async fn ci_act(
    app: AppHandle,
    name: String,
    ci: ci::RepoCi,
    action: ci::Action,
) -> Result<ci::Outcome, String> {
    blocking(move || {
        let state = app.state::<AppState>();
        let req = action.request(ci.repo);
        let started = Instant::now();
        let result = ci::act(state.ci_logs.woodpecker(), &ci, &action);
        let mut output = action.title();
        if let Some(body) = &req.body {
            output.push('\n');
            output.push_str(&body.to_string());
        }
        output.push_str("\n→ ");
        output.push_str(match &result {
            Ok(o) => &o.message,
            Err(e) => e,
        });
        state.console.push(
            ConsoleEntry::new(
                EntryKind::Request,
                Some(&name),
                format!("POST {}{}", ci.base, req.path),
            )
            .failed(result.is_err())
            .took(started.elapsed().as_millis() as u64)
            .output(output),
        );
        result
    })
    .await
}

/// The repo's CI and its token, for the deploy commands: None when it has no Woodpecker or no
/// token, so the Log draws no labels and offers no deploy.
fn deploy_ci(state: &AppState, id: &str, path: &str) -> Option<ci::RepoCi> {
    let github = state.github.repo(Path::new(path)).map(|r| r.key());
    let info = ci::info(&state.store, state.ci_logs.woodpecker(), id, github);
    info.ci.filter(|_| info.token)
}

/// Where each deploy target is, for the Log's labels; None without a Woodpecker and a token.
/// `known` (the targets from an earlier read) skips reading the repo and its pipelines.
#[tauri::command]
async fn deploy_labels(
    app: AppHandle,
    id: String,
    path: String,
    known: Option<Vec<String>>,
) -> Result<Option<deploy::Labels>, String> {
    blocking(move || {
        let state = app.state::<AppState>();
        let Some(ci) = deploy_ci(&state, &id, &path) else {
            return Ok(None);
        };
        deploy::labels(
            &state.store,
            state.ci_logs.woodpecker(),
            &ci,
            &id,
            Path::new(&path),
            known,
        )
        .map(Some)
    })
    .await
}

/// What the deploy dialog shows for a commit: targets, variables, its passed build, where each
/// target is, and whether the repo allows deployments.
#[tauri::command]
async fn deploy_plan(
    app: AppHandle,
    id: String,
    path: String,
    ci: ci::RepoCi,
    commit: String,
) -> Result<deploy::Plan, String> {
    blocking(move || {
        let state = app.state::<AppState>();
        deploy::plan(
            &state.store,
            state.ci_logs.woodpecker(),
            &ci,
            &id,
            Path::new(&path),
            &commit,
        )
    })
    .await
}

/// What deploying `to` moves a target at `from`. When `from` is not here, origin is fetched
/// first (`git fetch --prune origin`, logged in the Console).
#[tauri::command]
async fn deploy_move(
    app: AppHandle,
    name: String,
    path: String,
    from: String,
    to: String,
) -> Result<deploy::Move, String> {
    blocking(move || {
        let state = app.state::<AppState>();
        let fetch = || {
            let command = git::git(["fetch", "--prune", "origin"])
                .cwd(&path)
                .network();
            let line = command.describe();
            let started = Instant::now();
            let result = command.output();
            let (ok, output) = match &result {
                Ok(out) => (
                    out.status.success(),
                    String::from_utf8_lossy(&out.stderr).trim().to_string(),
                ),
                Err(e) => (false, e.to_string()),
            };
            state.console.push(
                ConsoleEntry::new(EntryKind::Command, Some(&name), line)
                    .failed(!ok)
                    .took(started.elapsed().as_millis() as u64)
                    .output(format!(
                        "To find the commit a deploy target is at.\n{output}"
                    )),
            );
            if ok {
                Ok(())
            } else {
                Err(format!("git fetch failed: {output}"))
            }
        };
        deploy::movement(Path::new(&path), &from, &to, fetch)
    })
    .await
}

/// The exact request a deploy sends, or why it cannot be sent.
#[tauri::command]
async fn deploy_request(ci: ci::RepoCi, deploy: deploy::Deploy) -> Result<String, String> {
    deploy.check()?;
    let server = ci.server()?;
    Ok(format!("POST {}{}", server.base(), deploy.path(ci.repo)))
}

/// Sends a deploy the author confirmed, logs it to the Console, and keeps its variables for the
/// next deploy to the same target.
#[tauri::command]
async fn ci_deploy(
    app: AppHandle,
    id: String,
    name: String,
    ci: ci::RepoCi,
    deploy: deploy::Deploy,
) -> Result<ci::Outcome, String> {
    blocking(move || {
        let state = app.state::<AppState>();
        let started = Instant::now();
        let result = deploy::deploy(state.ci_logs.woodpecker(), &ci, &deploy);
        let base = ci
            .server()
            .map(|s| s.base())
            .unwrap_or_else(|_| ci.base.clone());
        state.console.push(
            ConsoleEntry::new(
                EntryKind::Request,
                Some(&name),
                format!("POST {base}{}", deploy.path(ci.repo)),
            )
            .failed(result.is_err())
            .took(started.elapsed().as_millis() as u64)
            .output(format!(
                "{}\n→ {}",
                deploy.title(),
                match &result {
                    Ok(o) => o.message.clone(),
                    Err(e) => e.clone(),
                }
            )),
        );
        if result.is_ok() {
            let _ = deploy::remember(&state.store, &id, &deploy);
        }
        result
    })
    .await
}

/// The repo's deploy settings: the usual target, hidden and added targets.
#[tauri::command]
async fn deploy_settings(app: AppHandle, id: String) -> deploy::Settings {
    deploy::settings(&app.state::<AppState>().store, &id)
}

#[tauri::command]
async fn deploy_settings_set(
    app: AppHandle,
    id: String,
    settings: deploy::Settings,
) -> Result<(), String> {
    deploy::save_settings(&app.state::<AppState>().store, &id, &settings)
}

/// Whether Claude Code is installed and signed in (`claude --version`, `claude auth status`).
#[tauri::command]
async fn claude_status() -> Result<ClaudeStatus, String> {
    blocking(|| Ok(claude::status())).await
}

/// Opens `claude auth login` in a terminal window.
#[tauri::command]
async fn claude_sign_in() -> Result<(), String> {
    blocking(claude::sign_in).await
}

/// Opens Claude Code in a terminal window in `dir`, starting on `prompt` (a hand-off).
#[tauri::command]
async fn claude_hand_off(app: AppHandle, dir: String, prompt: String) -> Result<(), String> {
    blocking(move || {
        let result = claude::hand_off(Path::new(&dir), &prompt);
        app.state::<AppState>().console.push(
            ConsoleEntry::new(
                EntryKind::Command,
                None,
                format!("claude \"…\" (a hand-off, in {dir})"),
            )
            .failed(result.is_err())
            .output(match &result {
                Ok(()) => prompt.clone(),
                Err(e) => e.clone(),
            }),
        );
        result
    })
    .await
}

/// Logs a headless Claude run in the Console: what it was for, how long, what it cost.
fn log_claude(
    console: &Console,
    repo: &str,
    what: &str,
    result: Result<Option<&claude::Answered>, &String>,
) {
    let entry = ConsoleEntry::new(
        EntryKind::Command,
        Some(repo),
        format!("claude -p --restricted --tools Read,Grep,Glob … ({what})"),
    );
    let entry = match result {
        Ok(Some(a)) => entry.took(a.ms).output(format!(
            "{}{}",
            a.model.as_deref().unwrap_or("default model"),
            a.cost_usd.map(|c| format!(", ${c:.3}")).unwrap_or_default()
        )),
        Ok(None) => return,
        Err(e) => entry.failed(true).output(e.clone()),
    };
    console.push(entry);
}

/// The catch-up digest of the open repo's new commits: cached, or asked of Claude when `run`.
#[tauri::command]
async fn claude_digest(
    app: AppHandle,
    id: String,
    path: String,
    name: String,
    run: bool,
) -> Result<DigestState, String> {
    blocking(move || {
        let state = app.state::<AppState>();
        let unseen = state.schedule.unseen_in(Path::new(&path));
        let result = claude::digest::digest(
            &state.store,
            &id,
            Path::new(&path),
            &name,
            unseen.as_deref(),
            run,
        );
        if run {
            let what = format!(
                "digest of {} new commits",
                unseen.as_ref().map_or(0, |u| u.len())
            );
            log_claude(
                &state.console,
                &name,
                &what,
                result.as_ref().map(|d| d.digest.as_ref()),
            );
        }
        result
    })
    .await
}

/// The pre-finalize review of `origin/<branch>`: cached, or asked of Claude when `run`.
#[tauri::command]
async fn claude_review(
    app: AppHandle,
    id: String,
    path: String,
    name: String,
    branch: String,
    run: bool,
) -> Result<ReviewState, String> {
    blocking(move || {
        let state = app.state::<AppState>();
        let result =
            claude::review::review(&state.store, &id, Path::new(&path), &name, &branch, run);
        if run {
            log_claude(
                &state.console,
                &name,
                &format!("review of {branch}"),
                result.as_ref().map(|r| r.review.as_ref()),
            );
        }
        result
    })
    .await
}

/// Summarizes the commits picked in a loaded view (`key` and its `rows`, in any order; the
/// topmost row is where its mark goes), or `oids` themselves, the first being where the mark
/// goes (to summarize a kept summary again). A set kept before answers at once unless `again`.
#[tauri::command]
#[allow(clippy::too_many_arguments)]
async fn claude_summarize(
    app: AppHandle,
    id: String,
    path: String,
    name: String,
    key: Option<String>,
    rows: Option<Vec<u32>>,
    oids: Option<Vec<String>>,
    again: bool,
) -> Result<claude::summary::Summary, String> {
    blocking(move || {
        let oids: Vec<String> = match (oids, key, rows) {
            (Some(oids), _, _) => {
                let hex = |o: &String| {
                    matches!(o.len(), 40 | 64) && o.bytes().all(|b| b.is_ascii_hexdigit())
                };
                if !oids.iter().all(hex) {
                    return Err("Not a commit id.".into());
                }
                oids
            }
            (None, Some(key), Some(mut rows)) => {
                let graph = loaded(&app, &key)?;
                rows.sort_unstable();
                rows.dedup();
                rows.iter()
                    .filter(|&&r| (r as usize) < graph.commits.len())
                    .map(|&r| graph.commits.oid(r as usize).to_string())
                    .collect()
            }
            _ => return Err("Nothing to summarize.".into()),
        };
        let state = app.state::<AppState>();
        let result =
            claude::summary::summarize(&state.store, &id, Path::new(&path), &name, &oids, again);
        let what = format!(
            "summary of {} picked {}",
            oids.len(),
            if oids.len() == 1 { "commit" } else { "commits" }
        );
        match &result {
            Ok((s, true)) => log_claude(&state.console, &name, &what, Ok(Some(&s.answer))),
            Err(e) => log_claude(&state.console, &name, &what, Err(e)),
            Ok((_, false)) => {}
        }
        result.map(|(s, _)| s)
    })
    .await
}

/// Where the repo's kept summaries show in a loaded view: a mark per summary with a commit in it.
#[tauri::command]
async fn claude_summaries(
    app: AppHandle,
    id: String,
    key: String,
) -> Result<Vec<claude::summary::Mark>, String> {
    blocking(move || {
        let graph = loaded(&app, &key)?;
        let kept = app
            .state::<AppState>()
            .store
            .summaries(&id)
            .map_err(|e| e.to_string())?;
        Ok(claude::summary::marks(kept, |oid| graph.commits.find(oid)))
    })
    .await
}

/// One kept summary, whole, for its popup.
#[tauri::command]
async fn claude_summary(
    app: AppHandle,
    id: String,
    summary: i64,
) -> Result<Option<claude::summary::Summary>, String> {
    blocking(move || {
        let kept = app
            .state::<AppState>()
            .store
            .summary(&id, summary)
            .map_err(|e| e.to_string())?;
        kept.map(claude::summary::Summary::from_stored).transpose()
    })
    .await
}

/// Deletes a kept summary; false when it was gone already.
#[tauri::command]
async fn claude_summary_delete(app: AppHandle, id: String, summary: i64) -> Result<bool, String> {
    blocking(move || {
        app.state::<AppState>()
            .store
            .delete_summary(&id, summary)
            .map_err(|e| e.to_string())
    })
    .await
}

/// The folders scanned for repos, and whether the app may change them.
#[tauri::command]
async fn roots_info(app: AppHandle) -> Roots {
    lock(&app.state::<AppState>().roots).clone()
}

/// Sets the folders scanned for repos (each must be a folder) and keeps them in the store; an
/// empty list goes back to the default. The UI scans again afterwards.
#[tauri::command]
async fn set_roots(app: AppHandle, roots: Vec<String>) -> Result<Roots, String> {
    blocking(move || {
        let state = app.state::<AppState>();
        if state.settings.roots_from_env {
            return Err(
                "REFRAIL_ROOTS sets the root folders; unset it to choose them here.".into(),
            );
        }
        let roots: Vec<String> = roots
            .into_iter()
            .map(|r| r.trim().to_string())
            .filter(|r| !r.is_empty())
            .collect();
        if let Some(missing) = roots.iter().find(|r| !Path::new(r).is_dir()) {
            return Err(format!("{missing} is not a folder."));
        }
        let json = serde_json::to_string(&roots).map_err(|e| e.to_string())?;
        state
            .store
            .save_pref(APP_PREFS, "roots", &json)
            .map_err(|e| e.to_string())?;
        let mut current = lock(&state.roots);
        if roots.is_empty() {
            current.roots = current.default.clone();
            current.source = "default";
        } else {
            current.roots = roots;
            current.source = "saved";
        }
        Ok(current.clone())
    })
    .await
}

/// Opens the store, falling back to one in memory (snapshots then last until quit).
fn open_store(app: &AppHandle, settings: &Settings, console: &Console) -> Store {
    let dir = settings
        .data_dir
        .clone()
        .map(Ok)
        .unwrap_or_else(|| app.path().app_data_dir());
    let opened = dir.map_err(|e| e.to_string()).and_then(|dir| {
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        Store::open(&dir.join("refrail.db")).map_err(|e| e.to_string())
    });
    opened.unwrap_or_else(|e| {
        console.push(
            ConsoleEntry::new(
                EntryKind::Info,
                None,
                "Could not open the store; unread snapshots last until refrail quits",
            )
            .failed(true)
            .output(e),
        );
        Store::in_memory()
    })
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let app = tauri::Builder::default()
        // First, so a second launch only brings the running refrail's window back.
        .plugin(tauri_plugin_single_instance::init(|app, _, _| {
            tray::show_window(app)
        }))
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_notification::init())
        .setup(|app| {
            let handle = app.handle().clone();
            let settings = Settings::load();
            let emitter = handle.clone();
            let console = Arc::new(Console::new(Box::new(move |entry| {
                let _ = emitter.emit(CONSOLE_ENTRY, entry);
            })));
            let store = Arc::new(open_store(&handle, &settings, &console));
            let github = Arc::new(Github::new(Arc::clone(&store)));
            let roots = Mutex::new(initial_roots(&settings, &store));
            let schedule = Schedule::start(
                Box::new(AppSink {
                    app: handle.clone(),
                }),
                Arc::clone(&store),
                Arc::clone(&console),
                schedule::Options {
                    every: settings.fetch_every,
                    first_after: settings::FIRST_FETCH_AFTER,
                    ci: Some(Arc::clone(&github) as Arc<dyn CiSource>),
                },
            );
            // The schedule tells the webview after it has marked the open repo's new commits.
            let moved = schedule.clone();
            let watcher = RefWatcher::new(watch::QUIET, watch::MAX_DELAY, move |ids| {
                moved.refs_moved(ids)
            });
            let fetcher = schedule.clone();
            tray::install(&handle, move |_| fetcher.fetch_now(None))?;
            let code = Code::new(Arc::clone(&store), Arc::clone(&console));
            app.manage(AppState {
                settings,
                roots,
                graphs: Mutex::new(GraphStore::default()),
                searches: Searches::default(),
                watcher,
                schedule,
                console,
                ops: Ops::default(),
                code,
                store,
                ci_logs: CiLogs::new(
                    Arc::clone(&github),
                    woodpecker::Woodpecker::new(Box::new(woodpecker::Keychain)),
                ),
                github,
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            git_info,
            discover,
            refresh_repo,
            graph_load,
            graph_cancel,
            worktree_status,
            merge_checks,
            graph_rows,
            graph_find,
            graph_neighbors,
            repo_files,
            repo_tree,
            file_text,
            file_picture,
            ignored_files,
            ignored_folder,
            ignored_text,
            ignored_picture,
            file_bytes,
            file_open,
            file_reveal,
            db_open,
            db_rows,
            db_count,
            db_query,
            db_close,
            files_grep,
            file_blame,
            blame_previous,
            graph_gap,
            graph_authors,
            repo_refs,
            repo_identity,
            commit_details,
            commit_patch,
            commit_resolve,
            commit_files,
            commit_lines,
            commit_branches,
            diff_files,
            diff_lines,
            diff_file,
            diff_blame,
            diff_sides,
            diff_picture,
            file_history,
            line_history,
            commit_on_origin,
            repo_statuses,
            schedule_info,
            unread_open,
            unread_mark_read,
            fetch_repos,
            set_notify,
            set_hidden,
            save_projects,
            pane_sizes,
            save_pane_sizes,
            rail_lists,
            save_rail_lists,
            console_entries,
            op_plan,
            op_run,
            stats_summary,
            stats_board,
            stats_patterns,
            stats_churn,
            code_insights,
            code_map,
            github_status,
            github_save_token,
            github_forget_token,
            github_rediscover,
            github_repo,
            github_checks,
            github_board,
            github_review_threads,
            ci_log,
            ci_log_sources,
            woodpecker_save_token,
            woodpecker_token_saved,
            woodpecker_forget_token,
            ci_info,
            ci_set,
            ci_runs,
            ci_run,
            ci_crons,
            ci_preview,
            ci_act,
            deploy_labels,
            deploy_plan,
            deploy_move,
            deploy_request,
            ci_deploy,
            deploy_settings,
            deploy_settings_set,
            claude_status,
            claude_sign_in,
            claude_hand_off,
            claude_digest,
            claude_review,
            claude_summarize,
            claude_summaries,
            claude_summary,
            claude_summary_delete,
            roots_info,
            set_roots
        ])
        .build(tauri::generate_context!())
        .expect("error while building tauri application");
    app.run(|app, event| match event {
        // The last window closed: keep running in the tray. Quit from the tray menu exits
        // with a code and is let through.
        RunEvent::ExitRequested {
            code: None, api, ..
        } => api.prevent_exit(),
        RunEvent::WindowEvent {
            label,
            event: WindowEvent::Destroyed,
            ..
        } if label == tray::WINDOW => {
            // The webview is gone: drop what only it was looking at.
            let state = app.state::<AppState>();
            state
                .graphs
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .views
                .clear();
            state.schedule.close();
        }
        _ => {}
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::Sandbox;

    #[test]
    fn loads_reuses_and_reloads_views() {
        let sb = Sandbox::new();
        let repo = sb.repo("repo");
        sb.commit(&repo, "a.txt", "fix: one");
        sb.commit(&repo, "b.txt", "feat: two");
        let path = repo.to_string_lossy().into_owned();
        let graphs = Mutex::new(GraphStore::default());
        let searches = Searches::default();
        let none = |_| {};
        let layout = graph::LayoutOptions::default();

        let all = load_view(
            &graphs,
            &searches,
            &path,
            &LogFilter::default(),
            false,
            &layout,
            &none,
        )
        .unwrap();
        assert_eq!(all.rows, 3);
        let fixes = LogFilter {
            text: Some("fix".into()),
            ..Default::default()
        };
        // The filtered view is built on the full one already loaded.
        let narrowed = load_view(&graphs, &searches, &path, &fixes, false, &layout, &none).unwrap();
        assert_eq!(narrowed.rows, 1);
        assert_ne!(narrowed.key, all.key);
        assert_eq!(graphs.lock().unwrap().views.len(), 2);

        // A cached view comes back as it was; a reload drops every view of the repo first.
        sb.commit(&repo, "c.txt", "fix: three");
        assert_eq!(
            load_view(&graphs, &searches, &path, &fixes, false, &layout, &none)
                .unwrap()
                .rows,
            1
        );
        assert_eq!(
            load_view(&graphs, &searches, &path, &fixes, true, &layout, &none)
                .unwrap()
                .rows,
            2
        );
        assert_eq!(graphs.lock().unwrap().views.len(), 2);

        let bad = LogFilter {
            branches: vec!["--all".into()],
            ..Default::default()
        };
        assert!(load_view(&graphs, &searches, &path, &bad, false, &layout, &none).is_err());
    }

    #[test]
    fn keeps_at_most_four_views() {
        let sb = Sandbox::new();
        let repo = sb.repo("repo");
        let path = repo.to_string_lossy().into_owned();
        let graphs = Mutex::new(GraphStore::default());
        let searches = Searches::default();
        let none = |_| {};
        let layout = graph::LayoutOptions::default();
        for text in ["a", "b", "c", "d", "e"] {
            let filter = LogFilter {
                text: Some(text.into()),
                ..Default::default()
            };
            load_view(&graphs, &searches, &path, &filter, false, &layout, &none).unwrap();
        }
        assert_eq!(graphs.lock().unwrap().views.len(), KEPT_GRAPHS);
    }
}
