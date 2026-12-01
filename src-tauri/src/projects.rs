//! Projects: named groups of repos picked by hand (phase 13). The rail folds a project's repos
//! under its name, and the project's Stats count them together.
//!
//! The list lives in the store as JSON under the app-wide preferences, in the order the user
//! keeps it. A repo belongs to one project at most; a project keeps the ids of repos a scan does
//! not find (another root folder may bring them back).

use serde::{Deserialize, Serialize};

use crate::APP_PREFS;
use crate::store::Store;

const KEY: &str = "projects";
/// Longest name kept, in characters.
const NAME_MAX: usize = 60;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Project {
    pub name: String,
    /// Repo ids (shared git directories), in the order they were added.
    pub repos: Vec<String>,
}

/// Cleans a list as the UI sent it: names trimmed and cut to [`NAME_MAX`], empty names dropped,
/// projects of the same name (any case) joined, a repo kept only in the first project that has
/// it, and projects left with no repo dropped.
pub fn normalize(projects: Vec<Project>) -> Vec<Project> {
    let mut out: Vec<Project> = Vec::new();
    let mut taken = std::collections::HashSet::new();
    for p in projects {
        let name: String = p.name.trim().chars().take(NAME_MAX).collect();
        let name = name.trim_end().to_string();
        if name.is_empty() {
            continue;
        }
        let index = match out
            .iter()
            .position(|o| o.name.to_lowercase() == name.to_lowercase())
        {
            Some(i) => i,
            None => {
                out.push(Project {
                    name,
                    repos: Vec::new(),
                });
                out.len() - 1
            }
        };
        for repo in p.repos {
            if !repo.is_empty() && taken.insert(repo.clone()) {
                out[index].repos.push(repo);
            }
        }
    }
    out.retain(|p| !p.repos.is_empty());
    out
}

/// The saved projects; none when nothing (or nothing readable) is saved.
pub fn load(store: &Store) -> Vec<Project> {
    store
        .prefs(KEY)
        .ok()
        .and_then(|p| p.get(APP_PREFS).cloned())
        .and_then(|json| serde_json::from_str(&json).ok())
        .map(normalize)
        .unwrap_or_default()
}

/// Saves the list, cleaned, and returns what was saved.
pub fn save(store: &Store, projects: Vec<Project>) -> Result<Vec<Project>, String> {
    let projects = normalize(projects);
    let json = serde_json::to_string(&projects).map_err(|e| e.to_string())?;
    store
        .save_pref(APP_PREFS, KEY, &json)
        .map_err(|e| e.to_string())?;
    Ok(projects)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project(name: &str, repos: &[&str]) -> Project {
        Project {
            name: name.into(),
            repos: repos.iter().map(|r| r.to_string()).collect(),
        }
    }

    #[test]
    fn cleans_names_joins_duplicates_and_keeps_a_repo_in_one_project() {
        let cleaned = normalize(vec![
            project("  ksu24 ", &["back", "front"]),
            project("", &["lost"]),
            project("KSU24", &["docker", "back"]),
            project("tools", &["front", "refrail"]),
            project("empty", &[]),
            project("only taken", &["back"]),
            project(&"x".repeat(80), &["long"]),
        ]);
        assert_eq!(
            cleaned,
            vec![
                project("ksu24", &["back", "front", "docker"]),
                project("tools", &["refrail"]),
                project(&"x".repeat(NAME_MAX), &["long"]),
            ]
        );
    }

    #[test]
    fn saves_and_loads_in_order() {
        let store = Store::in_memory();
        assert!(load(&store).is_empty());
        let saved = save(
            &store,
            vec![project("b", &["2"]), project("a", &["1", "3"])],
        )
        .unwrap();
        assert_eq!(load(&store), saved);
        assert_eq!(saved[0].name, "b", "the user's order is kept");
        // Something unreadable in the store reads as no projects.
        store.save_pref(APP_PREFS, KEY, "not json").unwrap();
        assert!(load(&store).is_empty());
    }
}
