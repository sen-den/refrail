//! The sizes of the panes the user dragged (phase 62), by pane name, in px. They live in the store
//! as JSON under the app-wide preferences, since the webview's own storage loses its last writes
//! when refrail quits.

use std::collections::BTreeMap;

use crate::APP_PREFS;
use crate::store::Store;

const KEY: &str = "panes";

pub type Sizes = BTreeMap<String, u32>;

/// The kept sizes; none when nothing (or nothing readable) is saved.
pub fn load(store: &Store) -> Sizes {
    store
        .prefs(KEY)
        .ok()
        .and_then(|p| p.get(APP_PREFS).cloned())
        .and_then(|json| serde_json::from_str(&json).ok())
        .unwrap_or_default()
}

pub fn save(store: &Store, sizes: &Sizes) -> Result<(), String> {
    let json = serde_json::to_string(sizes).map_err(|e| e.to_string())?;
    store
        .save_pref(APP_PREFS, KEY, &json)
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_the_sizes_and_drops_a_reset_one() {
        let store = Store::in_memory();
        assert!(load(&store).is_empty());
        let mut sizes = Sizes::from([("digest".into(), 240), ("rail".into(), 210)]);
        save(&store, &sizes).unwrap();
        assert_eq!(load(&store), sizes);
        sizes.remove("digest");
        save(&store, &sizes).unwrap();
        assert_eq!(load(&store), sizes);
        // Something unreadable in the store reads as nothing kept.
        store.save_pref(APP_PREFS, KEY, "not json").unwrap();
        assert!(load(&store).is_empty());
    }
}
