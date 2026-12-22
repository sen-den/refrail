//! The rail's arrangement (pinned repos, the order of the repos of no project, folded projects,
//! repos shown with their worktrees), each a list of ids or names by key. It lives in the store as
//! JSON under the app-wide preferences, since the webview's own storage loses its last writes when
//! refrail quits or an update replaces it. A project's own order is in the project.

use std::collections::BTreeMap;

use crate::APP_PREFS;
use crate::store::Store;

const KEY: &str = "rail";

pub type Lists = BTreeMap<String, Vec<String>>;

/// The kept lists; none when nothing (or nothing readable) is saved.
pub fn load(store: &Store) -> Lists {
    store
        .prefs(KEY)
        .ok()
        .and_then(|p| p.get(APP_PREFS).cloned())
        .and_then(|json| serde_json::from_str(&json).ok())
        .unwrap_or_default()
}

pub fn save(store: &Store, lists: &Lists) -> Result<(), String> {
    let json = serde_json::to_string(lists).map_err(|e| e.to_string())?;
    store
        .save_pref(APP_PREFS, KEY, &json)
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_the_lists_in_order() {
        let store = Store::in_memory();
        assert!(load(&store).is_empty());
        let lists = Lists::from([
            ("pinned".into(), vec!["b".into(), "a".into()]),
            ("order".into(), vec!["c".into(), "a".into(), "b".into()]),
        ]);
        save(&store, &lists).unwrap();
        assert_eq!(load(&store), lists, "each list keeps the user's order");
        // Something unreadable in the store reads as nothing kept.
        store.save_pref(APP_PREFS, KEY, "not json").unwrap();
        assert!(load(&store).is_empty());
    }
}
