//! The SQLite store in the app data directory: the unread snapshots and the background-fetch
//! state (phase 4), the per-commit stats cache (phase 6), the CI cache (phase 7), and Claude's
//! digests and reviews (phase 8), and the summaries kept on their commits (phase 53).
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

const SCHEMA_VERSION: i32 = 10;

/// Version 7 gave `stat_commit` the author's time zone and the commit a revert reverts. The
/// stats cache is only a cache, so an older one is dropped and read again from git.
const DROP_BEFORE_7: &str = "
DROP TABLE IF EXISTS stat_commit;
DROP TABLE IF EXISTS stat_file;
";

/// Version 8 keeps blame by day (`blame_day`), not by month, so the code map can replay by
/// week. The blame of each file is read again.
const DROP_BEFORE_8: &str = "
DROP TABLE IF EXISTS blame_file;
";

/// Version 10 reads a check waiting for approval as waiting, not running. Cached CI is only a
/// cache, so it is asked again.
const DROP_BEFORE_10: &str = "
DROP TABLE IF EXISTS ci_check;
";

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
CREATE TABLE IF NOT EXISTS stat_commit (
    repo    TEXT NOT NULL,
    oid     TEXT NOT NULL,
    author  TEXT NOT NULL,
    time    INTEGER NOT NULL,
    tz      INTEGER NOT NULL,
    subject TEXT NOT NULL,
    spent   TEXT,
    reverts TEXT,
    PRIMARY KEY (repo, oid)
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS stat_file (
    repo    TEXT NOT NULL,
    oid     TEXT NOT NULL,
    path    TEXT NOT NULL,
    added   INTEGER,
    removed INTEGER,
    PRIMARY KEY (repo, oid, path)
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS ci_check (
    repo    TEXT NOT NULL,
    oid     TEXT NOT NULL,
    ci      TEXT,
    settled INTEGER NOT NULL,
    fetched INTEGER NOT NULL,
    PRIMARY KEY (repo, oid)
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS claude_answer (
    repo   TEXT NOT NULL,
    kind   TEXT NOT NULL,
    key    TEXT NOT NULL,
    answer TEXT NOT NULL,
    PRIMARY KEY (repo, kind, key)
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS claude_summary (
    id     INTEGER PRIMARY KEY,
    repo   TEXT NOT NULL,
    key    TEXT NOT NULL,
    anchor TEXT NOT NULL,
    kind   TEXT NOT NULL,
    oids   TEXT NOT NULL,
    answer TEXT NOT NULL,
    at     INTEGER NOT NULL,
    UNIQUE (repo, key)
);
CREATE TABLE IF NOT EXISTS repo_pref (
    repo  TEXT NOT NULL,
    key   TEXT NOT NULL,
    value TEXT NOT NULL,
    PRIMARY KEY (repo, key)
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS blame_day (
    repo TEXT NOT NULL,
    path TEXT NOT NULL,
    blob TEXT NOT NULL,
    runs TEXT NOT NULL,
    PRIMARY KEY (repo, path, blob)
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS growth_step (
    repo  TEXT NOT NULL,
    base  TEXT NOT NULL,
    head  TEXT NOT NULL,
    delta TEXT NOT NULL,
    PRIMARY KEY (repo, base, head)
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS stat_lines (
    repo  TEXT NOT NULL,
    oid   TEXT NOT NULL,
    lines BLOB NOT NULL,
    PRIMARY KEY (repo, oid)
) WITHOUT ROWID;
";

/// A Claude summary kept with the commits it covered (phase 53).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredSummary {
    /// Given by the store; ignored when saving.
    pub id: i64,
    /// The hash of the covered set's sorted ids (`claude::key`): one summary per set.
    pub key: String,
    /// The commit its mark sits on: the newest it covered when it was asked for.
    pub anchor: String,
    /// "new" (the catch-up) or "picked".
    pub kind: String,
    /// The commits it covered, one id per line, the anchor first.
    pub oids: String,
    /// `claude::Answered` as JSON.
    pub answer: String,
    /// When it was asked, milliseconds since the epoch.
    pub at: i64,
}

/// A commit's CI as GitHub last told it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CachedCi {
    /// The checks as JSON (`github::Ci`); None when the commit has none.
    pub ci: Option<String>,
    /// Nothing about it will change, so it is not asked again.
    pub settled: bool,
    /// When GitHub was asked, milliseconds since the epoch.
    pub fetched: i64,
}

/// One commit as the stats read it. A commit never changes, so once scanned it is cached by
/// its id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatCommit {
    pub oid: String,
    /// `Name <email>` as committed: `.mailmap` is applied when the stats are read, so an edit
    /// to it counts at once.
    pub author: String,
    /// Author time, seconds since the epoch.
    pub time: i64,
    /// The author's time zone, minutes east of UTC.
    pub tz: i32,
    pub subject: String,
    /// The values of its `time:` lines, one per line, as written; None when it has none. They
    /// are parsed when read, so a better parser applies to commits already cached.
    pub spent: Option<String>,
    /// The commit it reverts, from git's "This reverts commit <id>." line.
    pub reverts: Option<String>,
    /// By path.
    pub files: Vec<StatFile>,
}

/// One path a commit changed (the new path of a rename).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatFile {
    pub path: String,
    /// Lines added and removed; None for a binary file.
    pub added: Option<u32>,
    pub removed: Option<u32>,
}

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
            if version > 0 && version < 7 {
                conn.execute_batch(DROP_BEFORE_7)?;
            }
            if version > 0 && version < 8 {
                conn.execute_batch(DROP_BEFORE_8)?;
            }
            if version > 0 && version < 10 {
                conn.execute_batch(DROP_BEFORE_10)?;
            }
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

    /// The cached commits among `oids`, by id; the ones not scanned yet are missing.
    pub fn stat_commits(
        &self,
        repo: &str,
        oids: &[String],
    ) -> rusqlite::Result<HashMap<String, StatCommit>> {
        let conn = self.conn();
        let mut commit = conn.prepare_cached(
            "SELECT author, time, tz, subject, spent, reverts FROM stat_commit
             WHERE repo = ?1 AND oid = ?2",
        )?;
        let mut files = conn.prepare_cached(
            "SELECT path, added, removed FROM stat_file WHERE repo = ?1 AND oid = ?2 ORDER BY path",
        )?;
        let mut found = HashMap::new();
        for oid in oids {
            let row = commit
                .query_row(params![repo, oid], |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        r.get(5)?,
                    ))
                })
                .optional()?;
            let Some((author, time, tz, subject, spent, reverts)) = row else {
                continue;
            };
            let files = files
                .query_map(params![repo, oid], |r| {
                    Ok(StatFile {
                        path: r.get(0)?,
                        added: r.get(1)?,
                        removed: r.get(2)?,
                    })
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            found.insert(
                oid.clone(),
                StatCommit {
                    oid: oid.clone(),
                    author,
                    time,
                    tz,
                    subject,
                    spent,
                    reverts,
                    files,
                },
            );
        }
        Ok(found)
    }

    /// The cached changed lines of the commits among `oids`, as [`Store::save_stat_lines`]
    /// wrote them.
    pub fn stat_lines(
        &self,
        repo: &str,
        oids: &[String],
    ) -> rusqlite::Result<HashMap<String, Vec<u8>>> {
        let conn = self.conn();
        let mut stmt =
            conn.prepare_cached("SELECT lines FROM stat_lines WHERE repo = ?1 AND oid = ?2")?;
        let mut found = HashMap::new();
        for oid in oids {
            if let Some(lines) = stmt
                .query_row(params![repo, oid], |r| r.get::<_, Vec<u8>>(0))
                .optional()?
            {
                found.insert(oid.clone(), lines);
            }
        }
        Ok(found)
    }

    pub fn save_stat_lines(&self, repo: &str, lines: &[(String, Vec<u8>)]) -> rusqlite::Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        {
            let mut insert = tx.prepare(
                "INSERT OR REPLACE INTO stat_lines (repo, oid, lines) VALUES (?1, ?2, ?3)",
            )?;
            for (oid, blob) in lines {
                insert.execute(params![repo, oid, blob])?;
            }
        }
        tx.commit()
    }

    /// Adds scanned commits to the cache; one already there is left as it is.
    pub fn save_stat_commits(&self, repo: &str, commits: &[StatCommit]) -> rusqlite::Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        {
            let mut commit = tx.prepare(
                "INSERT OR IGNORE INTO stat_commit
                     (repo, oid, author, time, tz, subject, spent, reverts)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            )?;
            let mut file = tx.prepare(
                "INSERT OR IGNORE INTO stat_file (repo, oid, path, added, removed)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
            )?;
            for c in commits {
                if commit.execute(params![
                    repo, c.oid, c.author, c.time, c.tz, c.subject, c.spent, c.reverts
                ])? == 0
                {
                    continue;
                }
                for f in &c.files {
                    file.execute(params![repo, c.oid, f.path, f.added, f.removed])?;
                }
            }
        }
        tx.commit()
    }

    /// The cached CI of the commits among `oids` (`repo` is GitHub's `owner/name`).
    pub fn ci_checks(
        &self,
        repo: &str,
        oids: &[String],
    ) -> rusqlite::Result<HashMap<String, CachedCi>> {
        let conn = self.conn();
        let mut stmt = conn.prepare_cached(
            "SELECT ci, settled, fetched FROM ci_check WHERE repo = ?1 AND oid = ?2",
        )?;
        let mut found = HashMap::new();
        for oid in oids {
            let row = stmt
                .query_row(params![repo, oid], |r| {
                    Ok(CachedCi {
                        ci: r.get(0)?,
                        settled: r.get::<_, i64>(1)? != 0,
                        fetched: r.get(2)?,
                    })
                })
                .optional()?;
            if let Some(row) = row {
                found.insert(oid.clone(), row);
            }
        }
        Ok(found)
    }

    /// The cached CI (JSON) of a repo's most recently asked commits that have any, newest first:
    /// what the CI tab looks at to find the repo's Woodpecker.
    pub fn recent_ci(&self, repo: &str, limit: u32) -> rusqlite::Result<Vec<String>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT ci FROM ci_check WHERE repo = ?1 AND ci IS NOT NULL
             ORDER BY fetched DESC LIMIT ?2",
        )?;
        stmt.query_map(params![repo, limit], |r| r.get(0))?
            .collect()
    }

    pub fn save_ci_checks(
        &self,
        repo: &str,
        checks: &[(String, CachedCi)],
    ) -> rusqlite::Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        {
            let mut insert = tx.prepare(
                "INSERT INTO ci_check (repo, oid, ci, settled, fetched) VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT (repo, oid) DO UPDATE SET ci = excluded.ci,
                     settled = excluded.settled, fetched = excluded.fetched",
            )?;
            for (oid, c) in checks {
                insert.execute(params![repo, oid, c.ci, c.settled as i64, c.fetched])?;
            }
        }
        tx.commit()
    }

    /// A cached Claude answer (JSON) of `kind` ("digest", "review") for `key` (a range).
    pub fn claude_answer(
        &self,
        repo: &str,
        kind: &str,
        key: &str,
    ) -> rusqlite::Result<Option<String>> {
        self.conn()
            .query_row(
                "SELECT answer FROM claude_answer WHERE repo = ?1 AND kind = ?2 AND key = ?3",
                params![repo, kind, key],
                |r| r.get(0),
            )
            .optional()
    }

    pub fn save_claude_answer(
        &self,
        repo: &str,
        kind: &str,
        key: &str,
        answer: &str,
    ) -> rusqlite::Result<()> {
        self.conn().execute(
            "INSERT INTO claude_answer (repo, kind, key, answer) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (repo, kind, key) DO UPDATE SET answer = excluded.answer",
            params![repo, kind, key, answer],
        )?;
        Ok(())
    }

    /// Keeps a summary, replacing the repo's summary of the same set; returns its id, which a
    /// replaced one keeps.
    pub fn save_summary(&self, repo: &str, s: &StoredSummary) -> rusqlite::Result<i64> {
        self.conn().query_row(
            "INSERT INTO claude_summary (repo, key, anchor, kind, oids, answer, at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT (repo, key) DO UPDATE SET anchor = excluded.anchor,
                 kind = excluded.kind, oids = excluded.oids, answer = excluded.answer,
                 at = excluded.at
             RETURNING id",
            params![repo, s.key, s.anchor, s.kind, s.oids, s.answer, s.at],
            |r| r.get(0),
        )
    }

    /// The repo's summary of the set whose key is `key`.
    pub fn summary_by_key(&self, repo: &str, key: &str) -> rusqlite::Result<Option<StoredSummary>> {
        self.summaries_where(repo, "key = ?2", key)
            .map(|mut v| v.pop())
    }

    /// One of the repo's summaries by its id.
    pub fn summary(&self, repo: &str, id: i64) -> rusqlite::Result<Option<StoredSummary>> {
        self.summaries_where(repo, "id = ?2", id)
            .map(|mut v| v.pop())
    }

    /// Every summary the repo has, newest first.
    pub fn summaries(&self, repo: &str) -> rusqlite::Result<Vec<StoredSummary>> {
        self.summaries_where(repo, "?2 = 1", 1)
    }

    fn summaries_where(
        &self,
        repo: &str,
        condition: &str,
        value: impl rusqlite::ToSql,
    ) -> rusqlite::Result<Vec<StoredSummary>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(&format!(
            "SELECT id, key, anchor, kind, oids, answer, at FROM claude_summary
             WHERE repo = ?1 AND {condition} ORDER BY at DESC, id DESC"
        ))?;
        stmt.query_map(params![repo, value], |r| {
            Ok(StoredSummary {
                id: r.get(0)?,
                key: r.get(1)?,
                anchor: r.get(2)?,
                kind: r.get(3)?,
                oids: r.get(4)?,
                answer: r.get(5)?,
                at: r.get(6)?,
            })
        })?
        .collect()
    }

    /// Deletes one of the repo's summaries; false when it had none of that id.
    pub fn delete_summary(&self, repo: &str, id: i64) -> rusqlite::Result<bool> {
        self.conn()
            .execute(
                "DELETE FROM claude_summary WHERE repo = ?1 AND id = ?2",
                params![repo, id],
            )
            .map(|n| n > 0)
    }

    /// A per-repo preference (the notification level, hidden) of every repo that has one.
    pub fn prefs(&self, key: &str) -> rusqlite::Result<HashMap<String, String>> {
        let conn = self.conn();
        let mut stmt = conn.prepare("SELECT repo, value FROM repo_pref WHERE key = ?1")?;
        stmt.query_map(params![key], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect()
    }

    pub fn save_pref(&self, repo: &str, key: &str, value: &str) -> rusqlite::Result<()> {
        self.conn().execute(
            "INSERT INTO repo_pref (repo, key, value) VALUES (?1, ?2, ?3)
             ON CONFLICT (repo, key) DO UPDATE SET value = excluded.value",
            params![repo, key, value],
        )?;
        Ok(())
    }

    /// The cached blame of each (path, blob) that has one, by path: JSON as [`Store::save_blame`]
    /// wrote it.
    pub fn blames(
        &self,
        repo: &str,
        files: &[(&str, &str)],
    ) -> rusqlite::Result<HashMap<String, String>> {
        let conn = self.conn();
        let mut stmt = conn.prepare_cached(
            "SELECT runs FROM blame_day WHERE repo = ?1 AND path = ?2 AND blob = ?3",
        )?;
        let mut found = HashMap::new();
        for (path, blob) in files {
            if let Some(runs) = stmt
                .query_row(params![repo, path, blob], |r| r.get::<_, String>(0))
                .optional()?
            {
                found.insert(path.to_string(), runs);
            }
        }
        Ok(found)
    }

    pub fn save_blame(
        &self,
        repo: &str,
        path: &str,
        blob: &str,
        runs: &str,
    ) -> rusqlite::Result<()> {
        self.conn().execute(
            "INSERT OR REPLACE INTO blame_day (repo, path, blob, runs) VALUES (?1, ?2, ?3, ?4)",
            params![repo, path, blob, runs],
        )?;
        Ok(())
    }

    /// The cached growth steps among `steps` (base, head), as JSON.
    pub fn growth_steps(
        &self,
        repo: &str,
        steps: &[(String, String)],
    ) -> rusqlite::Result<HashMap<(String, String), String>> {
        let conn = self.conn();
        let mut stmt = conn.prepare_cached(
            "SELECT delta FROM growth_step WHERE repo = ?1 AND base = ?2 AND head = ?3",
        )?;
        let mut found = HashMap::new();
        for (base, head) in steps {
            if let Some(delta) = stmt
                .query_row(params![repo, base, head], |r| r.get::<_, String>(0))
                .optional()?
            {
                found.insert((base.clone(), head.clone()), delta);
            }
        }
        Ok(found)
    }

    pub fn save_growth_step(
        &self,
        repo: &str,
        base: &str,
        head: &str,
        delta: &str,
    ) -> rusqlite::Result<()> {
        self.conn().execute(
            "INSERT OR REPLACE INTO growth_step (repo, base, head, delta) VALUES (?1, ?2, ?3, ?4)",
            params![repo, base, head, delta],
        )?;
        Ok(())
    }

    pub fn delete_pref(&self, repo: &str, key: &str) -> rusqlite::Result<()> {
        self.conn().execute(
            "DELETE FROM repo_pref WHERE repo = ?1 AND key = ?2",
            params![repo, key],
        )?;
        Ok(())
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
    fn caches_stat_commits_once() {
        let store = Store::in_memory();
        let commit = StatCommit {
            oid: "a".repeat(40),
            author: "Olga <olga@example.com>".into(),
            time: 1_700_000_000,
            tz: 120,
            subject: "feat: x".into(),
            spent: Some("0.5h".into()),
            reverts: Some("c".repeat(40)),
            files: vec![
                StatFile {
                    path: "logo.png".into(),
                    added: None,
                    removed: None,
                },
                StatFile {
                    path: "src/a.rs".into(),
                    added: Some(3),
                    removed: Some(1),
                },
            ],
        };
        store
            .save_stat_commits("r", std::slice::from_ref(&commit))
            .unwrap();
        // Saving it again (another view scanned it at the same time) changes nothing.
        let mut other = commit.clone();
        other.subject = "changed".into();
        store.save_stat_commits("r", &[other]).unwrap();
        let ids = vec![commit.oid.clone(), "b".repeat(40)];
        let found = store.stat_commits("r", &ids).unwrap();
        assert_eq!(found.len(), 1, "only the scanned commit is cached");
        assert_eq!(found[&commit.oid], commit);
        assert!(store.stat_commits("other", &ids).unwrap().is_empty());

        store
            .save_stat_lines("r", &[(commit.oid.clone(), vec![1, 2, 3])])
            .unwrap();
        let lines = store.stat_lines("r", &ids).unwrap();
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[&commit.oid], [1, 2, 3]);
    }

    #[test]
    fn an_older_stats_cache_is_dropped_and_the_rest_kept() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("refrail.db");
        {
            // A version 6 store: stat_commit without the time zone, and a preference.
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(
                "CREATE TABLE stat_commit (repo TEXT NOT NULL, oid TEXT NOT NULL,
                     author TEXT NOT NULL, time INTEGER NOT NULL, subject TEXT NOT NULL,
                     spent TEXT, PRIMARY KEY (repo, oid)) WITHOUT ROWID;
                 INSERT INTO stat_commit VALUES ('r', 'a', 'Olga <o@x>', 1, 'feat: x', NULL);
                 CREATE TABLE repo_pref (repo TEXT NOT NULL, key TEXT NOT NULL,
                     value TEXT NOT NULL, PRIMARY KEY (repo, key)) WITHOUT ROWID;
                 INSERT INTO repo_pref VALUES ('r', 'hidden', '1');
                 PRAGMA user_version = 6;",
            )
            .unwrap();
        }
        let store = Store::open(&path).unwrap();
        assert!(
            store
                .stat_commits("r", &["a".to_string()])
                .unwrap()
                .is_empty(),
            "read again from git"
        );
        assert_eq!(store.prefs("hidden").unwrap()["r"], "1");
    }

    #[test]
    fn caches_ci_and_replaces_it() {
        let store = Store::in_memory();
        let oid = "a".repeat(40);
        let pending = CachedCi {
            ci: Some("{\"state\":\"pending\"}".into()),
            settled: false,
            fetched: 1,
        };
        store
            .save_ci_checks("o/r", &[(oid.clone(), pending.clone())])
            .unwrap();
        assert_eq!(
            store.ci_checks("o/r", std::slice::from_ref(&oid)).unwrap()[&oid],
            pending
        );
        let done = CachedCi {
            ci: None,
            settled: true,
            fetched: 2,
        };
        store
            .save_ci_checks("o/r", &[(oid.clone(), done.clone())])
            .unwrap();
        assert_eq!(
            store.ci_checks("o/r", std::slice::from_ref(&oid)).unwrap()[&oid],
            done
        );
        assert!(store.ci_checks("o/other", &[oid]).unwrap().is_empty());
    }

    #[test]
    fn keeps_summaries_one_per_set_until_deleted() {
        let store = Store::in_memory();
        let summary = |key: &str, at: i64, answer: &str| StoredSummary {
            id: 0,
            key: key.into(),
            anchor: "a".repeat(40),
            kind: "picked".into(),
            oids: format!("{}\n{}", "a".repeat(40), "b".repeat(40)),
            answer: answer.into(),
            at,
        };
        let first = store.save_summary("r", &summary("k1", 1, "{}")).unwrap();
        let second = store.save_summary("r", &summary("k2", 2, "{}")).unwrap();
        store
            .save_summary("other", &summary("k1", 3, "{}"))
            .unwrap();
        assert_ne!(first, second);
        let again = store
            .save_summary("r", &summary("k1", 4, "{\"again\":1}"))
            .unwrap();
        assert_eq!(again, first, "the same set is replaced, keeping its id");

        let all = store.summaries("r").unwrap();
        assert_eq!(
            all.iter()
                .map(|s| (s.key.as_str(), s.at))
                .collect::<Vec<_>>(),
            [("k1", 4), ("k2", 2)],
            "newest first, this repo's only"
        );
        assert_eq!(all[0].answer, "{\"again\":1}");
        assert_eq!(store.summary_by_key("r", "k2").unwrap().unwrap().id, second);
        assert_eq!(store.summary("r", second).unwrap().unwrap().key, "k2");
        assert!(store.summary("other", second).unwrap().is_none());

        assert!(store.delete_summary("r", second).unwrap());
        assert!(!store.delete_summary("r", second).unwrap());
        assert!(store.summary_by_key("r", "k2").unwrap().is_none());
        assert_eq!(store.summaries("other").unwrap().len(), 1);
    }

    #[test]
    fn an_upgrade_from_8_keeps_the_reviews() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("refrail.db");
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(
                "CREATE TABLE claude_answer (repo TEXT NOT NULL, kind TEXT NOT NULL,
                     key TEXT NOT NULL, answer TEXT NOT NULL,
                     PRIMARY KEY (repo, kind, key)) WITHOUT ROWID;
                 INSERT INTO claude_answer VALUES ('r', 'review', 'k', '{\"risks\":[]}');
                 PRAGMA user_version = 8;",
            )
            .unwrap();
        }
        let store = Store::open(&path).unwrap();
        assert_eq!(
            store.claude_answer("r", "review", "k").unwrap().as_deref(),
            Some("{\"risks\":[]}")
        );
        assert!(store.summaries("r").unwrap().is_empty());
    }

    #[test]
    fn keeps_claude_answers_per_kind_and_range() {
        let store = Store::in_memory();
        assert_eq!(store.claude_answer("r", "digest", "k").unwrap(), None);
        store
            .save_claude_answer("r", "digest", "k", "{\"a\":1}")
            .unwrap();
        store
            .save_claude_answer("r", "review", "k", "{\"b\":2}")
            .unwrap();
        store
            .save_claude_answer("r", "digest", "k", "{\"a\":3}")
            .unwrap();
        assert_eq!(
            store.claude_answer("r", "digest", "k").unwrap().as_deref(),
            Some("{\"a\":3}")
        );
        assert_eq!(
            store.claude_answer("r", "review", "k").unwrap().as_deref(),
            Some("{\"b\":2}")
        );
    }

    #[test]
    fn keeps_repo_preferences() {
        let store = Store::in_memory();
        store.save_pref("a", "notify", "off").unwrap();
        store.save_pref("b", "notify", "everything").unwrap();
        store.save_pref("a", "notify", "rules").unwrap();
        let prefs = store.prefs("notify").unwrap();
        assert_eq!(prefs.len(), 2);
        assert_eq!(prefs["a"], "rules");
        assert!(store.prefs("other").unwrap().is_empty());
        store.save_pref("a", "hidden", "1").unwrap();
        store.delete_pref("a", "notify").unwrap();
        store.delete_pref("a", "missing").unwrap();
        assert_eq!(store.prefs("notify").unwrap().len(), 1);
        assert_eq!(store.prefs("hidden").unwrap()["a"], "1");
    }

    #[test]
    fn caches_blame_per_file_version_and_growth_per_step() {
        let store = Store::in_memory();
        store
            .save_blame("r", "a.py", "b1", "[[\"Olga <o@x>\",19723,3]]")
            .unwrap();
        let found = store
            .blames("r", &[("a.py", "b1"), ("a.py", "b2"), ("c.py", "b1")])
            .unwrap();
        assert_eq!(
            found.len(),
            1,
            "another version of the file is another entry"
        );
        assert!(found["a.py"].contains("Olga"));
        assert!(store.blames("other", &[("a.py", "b1")]).unwrap().is_empty());

        store.save_growth_step("r", "e", "c1", "{}").unwrap();
        let steps = vec![
            ("e".to_string(), "c1".to_string()),
            ("c1".to_string(), "c2".to_string()),
        ];
        let found = store.growth_steps("r", &steps).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[&steps[0]], "{}");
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
