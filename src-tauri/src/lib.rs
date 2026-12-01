pub mod commit;
pub mod diff;
pub mod discovery;
pub mod git;
pub mod graph;
pub mod refs;
pub mod settings;
pub mod watch;

#[cfg(test)]
mod testutil;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Instant;

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager};

use crate::commit::{CommitDetails, FileChange};
use crate::diff::{DiffSpec, FileDiff};
use crate::discovery::Repo;
use crate::graph::{Author, Graph, GraphSummary, LogFilter, Row};
use crate::refs::{Identity, Refs};
use crate::settings::Settings;
use crate::watch::RefWatcher;

/// Event sent to the UI with the ids of repos whose refs moved.
const REPO_CHANGED: &str = "repo-changed";

/// Graphs kept in memory (the full history and filtered views alike); loading another drops
/// the least recently used one.
const KEPT_GRAPHS: usize = 4;

struct AppState {
    settings: Settings,
    graphs: Mutex<GraphStore>,
    watcher: RefWatcher,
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

/// Reads and lays out the history of the repo at `path` as the filter narrows it, and returns
/// its summary with the key the other graph commands take. A view already loaded is reused
/// unless `reload` is set (refs moved), which drops every view of the repo.
#[tauri::command]
async fn graph_load(
    app: AppHandle,
    path: String,
    filter: Option<LogFilter>,
    reload: Option<bool>,
) -> Result<GraphSummary, String> {
    blocking(move || {
        let state = app.state::<AppState>();
        load_view(
            &state.graphs,
            &path,
            &filter.unwrap_or_default(),
            reload.unwrap_or(false),
            &state.settings.layout,
        )
    })
    .await
}

/// The body of `graph_load`. The store is locked only around each lookup and insert, never
/// while git runs, so other views stay readable during a load.
fn load_view(
    graphs: &Mutex<GraphStore>,
    path: &str,
    filter: &LogFilter,
    reload: bool,
    layout: &graph::LayoutOptions,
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
        let (graph, summary) =
            graph::narrow(&base, Path::new(path), filter, layout).map_err(|e| e.to_string())?;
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

/// Rows `offset..offset + count` of a view loaded with `graph_load`.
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
        Ok(graph.rows(offset, count.min(2000), show_long_edges.unwrap_or(false)))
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

/// Files changed by the selected commits, merged into one list.
#[tauri::command]
async fn commit_files(path: String, oids: Vec<String>) -> Result<Vec<FileChange>, String> {
    blocking(move || commit::changed_files(Path::new(&path), &oids).map_err(|e| e.to_string()))
        .await
}

/// Branches containing a commit ("In N branches").
#[tauri::command]
async fn commit_branches(path: String, oid: String) -> Result<Vec<String>, String> {
    blocking(move || refs::containing(Path::new(&path), &oid).map_err(|e| e.to_string())).await
}

/// Files a diff tab lists: the selection's changes, or a branch's since it left its base.
#[tauri::command]
async fn diff_files(path: String, spec: DiffSpec) -> Result<Vec<FileChange>, String> {
    blocking(move || diff::files(Path::new(&path), &spec).map_err(|e| e.to_string())).await
}

/// One file's unified diff under a spec (with its old name when it was renamed).
#[tauri::command]
async fn diff_file(
    path: String,
    spec: DiffSpec,
    file: String,
    old_path: Option<String>,
) -> Result<FileDiff, String> {
    blocking(move || {
        diff::file_diff(Path::new(&path), &spec, &file, old_path.as_deref())
            .map_err(|e| e.to_string())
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
                graphs: Mutex::new(GraphStore::default()),
                watcher,
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            git_info,
            discover,
            refresh_repo,
            graph_load,
            graph_rows,
            graph_find,
            graph_authors,
            repo_refs,
            repo_identity,
            commit_details,
            commit_files,
            commit_branches,
            diff_files,
            diff_file
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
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
        let layout = graph::LayoutOptions::default();

        let all = load_view(&graphs, &path, &LogFilter::default(), false, &layout).unwrap();
        assert_eq!(all.rows, 3);
        let fixes = LogFilter {
            text: Some("fix".into()),
            ..Default::default()
        };
        // The filtered view is built on the full one already loaded.
        let narrowed = load_view(&graphs, &path, &fixes, false, &layout).unwrap();
        assert_eq!(narrowed.rows, 1);
        assert_ne!(narrowed.key, all.key);
        assert_eq!(graphs.lock().unwrap().views.len(), 2);

        // A cached view comes back as it was; a reload drops every view of the repo first.
        sb.commit(&repo, "c.txt", "fix: three");
        assert_eq!(
            load_view(&graphs, &path, &fixes, false, &layout)
                .unwrap()
                .rows,
            1
        );
        assert_eq!(
            load_view(&graphs, &path, &fixes, true, &layout)
                .unwrap()
                .rows,
            2
        );
        assert_eq!(graphs.lock().unwrap().views.len(), 2);

        let bad = LogFilter {
            branches: vec!["--all".into()],
            ..Default::default()
        };
        assert!(load_view(&graphs, &path, &bad, false, &layout).is_err());
    }

    #[test]
    fn keeps_at_most_four_views() {
        let sb = Sandbox::new();
        let repo = sb.repo("repo");
        let path = repo.to_string_lossy().into_owned();
        let graphs = Mutex::new(GraphStore::default());
        let layout = graph::LayoutOptions::default();
        for text in ["a", "b", "c", "d", "e"] {
            let filter = LogFilter {
                text: Some(text.into()),
                ..Default::default()
            };
            load_view(&graphs, &path, &filter, false, &layout).unwrap();
        }
        assert_eq!(graphs.lock().unwrap().views.len(), KEPT_GRAPHS);
    }
}
