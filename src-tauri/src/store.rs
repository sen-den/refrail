//! The SQLite store in the app data directory. Phase 4 keeps the unread snapshots and the
//! background-fetch state there; the stats, CI and digest caches come later.
//!
//! A failure to write is reported and otherwise ignored: losing a snapshot only makes a badge
//! count from an older one.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::{Mutex, MutexGuard, PoisonError};

use rusqlite::{Connection, OptionalExtension, params};

/// Branch name under `refs/remotes/origin/` → the commit it points at.
pub type Tips = BTreeMap<String, String>;

/// The origin tips as they were when the repo was last opened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snapshot {
    /// When it was taken, milliseconds since the epoch.
    pub taken: i64,
    pub tips: Tips,
}

/// How the last background or manual fetch of a repo went.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FetchRecord {
    /// Last fetch that succeeded, milliseconds since the epoch.
    pub last_ok: Option<i64>,
    /// Last fetch tried, whatever came of it.
    pub last_try: Option<i64>,
    /// Why the last fetch failed; None when it succeeded.
    pub error: Option<String>,
    /// The last fetch failed on credentials: background fetches skip the repo until a fetch
    /// started by hand.
    pub auth_failed: bool,
}

const SCHEMA_VERSION: i32 = 1;

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS snapshot (
    repo  TEXT PRIMARY KEY,
    taken INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS snapshot_tip (
    repo   TEXT NOT NULL,
    branch TEXT NOT NULL,
    oid    TEXT NOT NULL,
    PRIMARY KEY (repo, branch)
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS fetch_state (
    repo        TEXT PRIMARY KEY,
    last_ok     INTEGER,
    last_try    INTEGER,
    error       TEXT,
    auth_failed INTEGER NOT NULL DEFAULT 0
);
";

pub struct Store {
    conn: Mutex<Connection>,
}

impl Store {
    /// Opens (or creates) the store at `path`.
    pub fn open(path: &Path) -> rusqlite::Result<Store> {
        Store::init(Connection::open(path)?)
    }

    /// A store that lives only as long as the process: for tests, and as the fallback when
    /// the file cannot be opened.
    pub fn in_memory() -> Store {
        Store::init(Connection::open_in_memory().expect("an in-memory database always opens"))
            .expect("the schema applies to an empty database")
    }

    fn init(conn: Connection) -> rusqlite::Result<Store> {
        // Another refrail (or a crashed one) may hold the file a moment; wait rather than fail.
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        let version: i32 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if version < SCHEMA_VERSION {
            conn.execute_batch(SCHEMA)?;
            conn.pragma_update(None, "user_version", SCHEMA_VERSION)?;
        }
        Ok(Store {
            conn: Mutex::new(conn),
        })
    }

    fn conn(&self) -> MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn snapshot(&self, repo: &str) -> rusqlite::Result<Option<Snapshot>> {
        let conn = self.conn();
        let taken: Option<i64> = conn
            .query_row(
                "SELECT taken FROM snapshot WHERE repo = ?1",
                params![repo],
                |r| r.get(0),
            )
            .optional()?;
        let Some(taken) = taken else {
            return Ok(None);
        };
        let mut stmt = conn.prepare("SELECT branch, oid FROM snapshot_tip WHERE repo = ?1")?;
        let tips = stmt
            .query_map(params![repo], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<Tips>>()?;
        Ok(Some(Snapshot { taken, tips }))
    }

    /// Replaces the repo's snapshot.
    pub fn save_snapshot(&self, repo: &str, snapshot: &Snapshot) -> rusqlite::Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        tx.execute(
            "INSERT INTO snapshot (repo, taken) VALUES (?1, ?2)
             ON CONFLICT (repo) DO UPDATE SET taken = excluded.taken",
            params![repo, snapshot.taken],
        )?;
        tx.execute("DELETE FROM snapshot_tip WHERE repo = ?1", params![repo])?;
        {
            let mut insert =
                tx.prepare("INSERT INTO snapshot_tip (repo, branch, oid) VALUES (?1, ?2, ?3)")?;
            for (branch, oid) in &snapshot.tips {
                insert.execute(params![repo, branch, oid])?;
            }
        }
        tx.commit()
    }

    pub fn fetch_states(&self) -> rusqlite::Result<HashMap<String, FetchRecord>> {
        let conn = self.conn();
        let mut stmt =
            conn.prepare("SELECT repo, last_ok, last_try, error, auth_failed FROM fetch_state")?;
        stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                FetchRecord {
                    last_ok: r.get(1)?,
                    last_try: r.get(2)?,
                    error: r.get(3)?,
                    auth_failed: r.get::<_, i64>(4)? != 0,
                },
            ))
        })?
        .collect()
    }

    pub fn save_fetch(&self, repo: &str, record: &FetchRecord) -> rusqlite::Result<()> {
        self.conn().execute(
            "INSERT INTO fetch_state (repo, last_ok, last_try, error, auth_failed)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT (repo) DO UPDATE SET last_ok = excluded.last_ok,
                 last_try = excluded.last_try, error = excluded.error,
                 auth_failed = excluded.auth_failed",
            params![
                repo,
                record.last_ok,
                record.last_try,
                record.error,
                record.auth_failed as i64
            ],
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tips(pairs: &[(&str, &str)]) -> Tips {
        pairs
            .iter()
            .map(|(b, o)| (b.to_string(), o.to_string()))
            .collect()
    }

    #[test]
    fn keeps_snapshots_per_repo_and_replaces_them() {
        let store = Store::in_memory();
        assert_eq!(store.snapshot("a").unwrap(), None);
        let first = Snapshot {
            taken: 10,
            tips: tips(&[("dev", "1111"), ("feature", "2222")]),
        };
        store.save_snapshot("a", &first).unwrap();
        store
            .save_snapshot(
                "b",
                &Snapshot {
                    taken: 11,
                    tips: Tips::new(),
                },
            )
            .unwrap();
        assert_eq!(store.snapshot("a").unwrap(), Some(first));

        // A deleted branch leaves the snapshot when it is retaken.
        let second = Snapshot {
            taken: 20,
            tips: tips(&[("dev", "3333")]),
        };
        store.save_snapshot("a", &second).unwrap();
        assert_eq!(store.snapshot("a").unwrap(), Some(second));
        assert_eq!(store.snapshot("b").unwrap().unwrap().tips, Tips::new());
    }

    #[test]
    fn keeps_fetch_state_across_reopening() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("refrail.db");
        let record = FetchRecord {
            last_ok: Some(5),
            last_try: Some(9),
            error: Some("Authentication failed".into()),
            auth_failed: true,
        };
        Store::open(&path)
            .unwrap()
            .save_fetch("repo", &record)
            .unwrap();
        let reopened = Store::open(&path).unwrap();
        assert_eq!(reopened.fetch_states().unwrap().get("repo"), Some(&record));
    }
}
