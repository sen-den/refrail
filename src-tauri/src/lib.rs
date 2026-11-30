pub mod discovery;
pub mod git;
pub mod graph;
pub mod settings;
pub mod watch;

#[cfg(test)]
mod testutil;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Instant;

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager};

use crate::discovery::Repo;
use crate::graph::{Graph, GraphSummary, Row};
use crate::settings::Settings;
use crate::watch::RefWatcher;

/// Event sent to the UI with the ids of repos whose refs moved.
const REPO_CHANGED: &str = "repo-changed";

/// Graphs kept in memory; opening another repo drops the least recently loaded one.
const KEPT_GRAPHS: usize = 4;

struct AppState {
    settings: Settings,
    /// Loaded graphs by the path they were loaded from, least recently loaded first.
    graphs: Mutex<Vec<(String, Arc<Graph>)>>,
    watcher: RefWatcher,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Discovery {
    roots: Vec<String>,
    repos: Vec<Repo>,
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
        let repos = discovery::discover_quick(&state.settings.roots, &state.settings.scan);
        let watched: Vec<(String, PathBuf)> = repos
            .iter()
            .filter(|r| r.error.is_none())
            .map(|r| (r.id.clone(), PathBuf::from(&r.id)))
            .collect();
        let watch_errors = state.watcher.set(&watched);
        Ok(Discovery {
            roots: state
                .settings
                .roots
                .iter()
                .map(|r| r.to_string_lossy().into_owned())
                .collect(),
            repos,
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
        discovery::discover_one(Path::new(&path), &state.settings.roots).map_err(|e| e.to_string())
    })
    .await
}

/// Reads and lays out the whole history of the repo at `path`, replacing any earlier copy.
#[tauri::command]
async fn graph_load(app: AppHandle, path: String) -> Result<GraphSummary, String> {
    blocking(move || {
        let state = app.state::<AppState>();
        let (graph, summary) =
            graph::load(Path::new(&path), &state.settings.layout).map_err(|e| e.to_string())?;
        let mut graphs = state.graphs.lock().unwrap_or_else(PoisonError::into_inner);
        graphs.retain(|(p, _)| *p != path);
        graphs.push((path, Arc::new(graph)));
        let excess = graphs.len().saturating_sub(KEPT_GRAPHS);
        graphs.drain(..excess);
        Ok(summary)
    })
    .await
}

/// Rows `offset..offset + count` of a graph loaded with `graph_load`.
#[tauri::command]
async fn graph_rows(
    app: AppHandle,
    path: String,
    offset: usize,
    count: usize,
    show_long_edges: Option<bool>,
) -> Result<Vec<Row>, String> {
    blocking(move || {
        let state = app.state::<AppState>();
        let graph = state
            .graphs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .find(|(p, _)| *p == path)
            .map(|(_, g)| Arc::clone(g))
            .ok_or_else(|| format!("no graph loaded for {path}"))?;
        Ok(graph.rows(offset, count.min(2000), show_long_edges.unwrap_or(false)))
    })
    .await
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .setup(|app| {
            let handle = app.handle().clone();
            let watcher = RefWatcher::new(watch::QUIET, watch::MAX_DELAY, move |ids| {
                let _ = handle.emit(REPO_CHANGED, ids);
            });
            app.manage(AppState {
                settings: Settings::load(),
                graphs: Mutex::new(Vec::new()),
                watcher,
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            git_info,
            discover,
            refresh_repo,
            graph_load,
            graph_rows
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
