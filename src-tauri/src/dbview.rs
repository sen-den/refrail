//! A SQLite database of the Files tab, read only. Its bytes (the blob at a revision, or a file git
//! ignores, from disk) are read into memory and opened there (`sqlite3_deserialize`, read only),
//! so a running app's database is never opened, locked or written. A database over
//! [`ASK_OVER`] is opened only when the viewer asks again: as a copy, or, for a file on disk, as
//! the file itself, read only (no copy, but a long count may briefly hold a writer back).
//!
//! Every connection is locked down: `query_only`, defensive mode, no trusted schema, no attached
//! databases, no extensions; the query box runs one statement that SQLite calls read-only.

use std::collections::VecDeque;
use std::fs;
use std::io::Read;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use rusqlite::config::DbConfig;
use rusqlite::limits::Limit;
use rusqlite::types::ValueRef;
use rusqlite::{Connection, OpenFlags};
use serde::Serialize;

use crate::blob::{blob_size, extension};
use crate::git::{self, GitError, git};
use crate::ignored;
use crate::refs::check_oid;

/// A database up to this size is read into memory without asking.
pub const ASK_OVER: u64 = 256 * 1024 * 1024;
/// A copy in memory is never bigger than this.
pub const MAX_COPY: u64 = 2 * 1024 * 1024 * 1024;
/// Databases kept open; the oldest is closed past this.
const KEPT: usize = 3;
/// Rows a query returns at most.
pub const MAX_QUERY_ROWS: usize = 10_000;
/// Characters of a text value sent; the rest is cut.
const MAX_TEXT: usize = 2_000;
/// SQLite's file header.
pub const HEADER: &[u8; 16] = b"SQLite format 3\0";

/// A database file by its extension.
pub fn is_database(path: &str) -> bool {
    matches!(
        extension(path).as_str(),
        "sqlite" | "sqlite3" | "db" | "db3"
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// A copy in memory, unless it is over [`ASK_OVER`]: then nothing is opened and the viewer asks.
    Auto,
    /// A copy in memory, whatever its size up to [`MAX_COPY`].
    Copy,
    /// The file on disk itself, read only (a file git ignores only).
    InPlace,
}

impl Mode {
    pub fn named(name: &str) -> Option<Mode> {
        match name {
            "auto" => Some(Mode::Auto),
            "copy" => Some(Mode::Copy),
            "inplace" => Some(Mode::InPlace),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DbTable {
    pub name: String,
    /// "table" or "view".
    pub kind: String,
    /// Its `CREATE` statement.
    pub sql: String,
    pub columns: Vec<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DbInfo {
    /// The open database's handle; None when the viewer is to ask first.
    pub id: Option<u64>,
    pub size: u64,
    /// "copy" or "file": what is open.
    pub mode: &'static str,
    /// A `-wal` file beside a database on disk: writes not yet in the database, which a copy misses.
    pub wal: bool,
    pub tables: Vec<DbTable>,
    /// Milliseconds the bytes took to read and open.
    pub ms: u64,
}

/// A value as the viewer draws it.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(tag = "t", rename_all = "camelCase")]
pub enum DbValue {
    Null,
    /// An integer: a number when JavaScript holds it exactly, else its digits.
    Int {
        v: serde_json::Value,
    },
    Real {
        v: f64,
    },
    Text {
        v: String,
        cut: bool,
    },
    Blob {
        size: usize,
        head: String,
    },
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct DbRows {
    pub columns: Vec<String>,
    pub rows: Vec<Vec<DbValue>>,
    /// More rows than were sent.
    pub more: bool,
    pub ms: u64,
}

type Shared = Arc<Mutex<Connection>>;
static OPEN: Mutex<VecDeque<(u64, Shared)>> = Mutex::new(VecDeque::new());
static NEXT: AtomicU64 = AtomicU64::new(1);

fn refused(message: impl Into<String>) -> GitError {
    ignored::refused(message.into())
}

fn sql_error(e: rusqlite::Error) -> GitError {
    refused(format!("SQLite: {e}"))
}

/// Opens `file` (at `commit`, or from disk when `commit` is None and git ignores it).
pub fn open(repo: &Path, commit: Option<&str>, file: &str, mode: Mode) -> Result<DbInfo, GitError> {
    let started = Instant::now();
    let (conn, size, wal, what) = match commit {
        Some(commit) => {
            check_oid(commit)?;
            if file.is_empty() || file.contains(['\0', '\n']) {
                return Err(refused(format!("not a path: {file:?}")));
            }
            if mode == Mode::InPlace {
                return Err(refused("a revision's database is read as a copy"));
            }
            let object = format!("{commit}:{file}");
            let size = blob_size(repo, &object)?;
            if mode == Mode::Auto && size > ASK_OVER {
                return Ok(asking(size, false));
            }
            check_copy(size)?;
            let mut stream = git(["cat-file", "blob", &object])
                .cwd(repo)
                .timeout(git::SLOW)
                .stream()?;
            let conn = in_memory(&mut stream, size)?;
            stream.finish()?;
            (conn, size, false, "copy")
        }
        None => {
            let top = ignored::top(repo)?;
            let path = ignored::inside(&top, file)?;
            ignored::ignored_by_git(&top, file)?;
            let size = ignored::file_size(&path, file)?;
            let wal = fs::metadata(format!("{}-wal", path.display())).is_ok_and(|m| m.len() > 0);
            match mode {
                Mode::Auto if size > ASK_OVER => return Ok(asking(size, wal)),
                Mode::InPlace => {
                    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
                    let conn = Connection::open_with_flags(&path, flags).map_err(sql_error)?;
                    (conn, size, wal, "file")
                }
                _ => {
                    check_copy(size)?;
                    let mut f = fs::File::open(&path)
                        .map_err(|e| refused(format!("cannot read {file}: {e}")))?;
                    (in_memory(&mut f, size)?, size, wal, "copy")
                }
            }
        }
    };
    lock_down(&conn)?;
    let tables = schema(&conn)?;
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    let mut open = OPEN.lock().unwrap();
    open.push_back((id, Arc::new(Mutex::new(conn))));
    while open.len() > KEPT {
        open.pop_front();
    }
    Ok(DbInfo {
        id: Some(id),
        size,
        mode: what,
        wal,
        tables,
        ms: started.elapsed().as_millis() as u64,
    })
}

fn asking(size: u64, wal: bool) -> DbInfo {
    DbInfo {
        id: None,
        size,
        mode: "copy",
        wal,
        tables: Vec::new(),
        ms: 0,
    }
}

fn check_copy(size: u64) -> Result<(), GitError> {
    if size > MAX_COPY {
        return Err(refused(format!(
            "too big to read a copy ({:.1} GB)",
            size as f64 / 1024.0 / 1024.0 / 1024.0
        )));
    }
    if size < HEADER.len() as u64 {
        return Err(refused("not a SQLite database: too short"));
    }
    Ok(())
}

/// The bytes of a database as they pass, with a WAL database's header said to be a rollback
/// journal's (bytes 18 and 19, 2 to 1): in memory there is no WAL, and SQLite refuses to read a
/// copy whose header asks for one.
struct Legacy<R> {
    inner: R,
    at: usize,
}

impl<R: Read> Read for Legacy<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.inner.read(buf)?;
        for i in 18..20 {
            if (self.at..self.at + n).contains(&i) && buf[i - self.at] == 2 {
                buf[i - self.at] = 1;
            }
        }
        self.at += n;
        Ok(n)
    }
}

fn in_memory(from: &mut impl Read, size: u64) -> Result<Connection, GitError> {
    let mut conn = Connection::open_in_memory().map_err(sql_error)?;
    conn.deserialize_read_exact("main", Legacy { inner: from, at: 0 }, size as usize, true)
        .map_err(sql_error)?;
    Ok(conn)
}

fn lock_down(conn: &Connection) -> Result<(), GitError> {
    conn.set_db_config(DbConfig::SQLITE_DBCONFIG_DEFENSIVE, true)
        .map_err(sql_error)?;
    conn.set_db_config(DbConfig::SQLITE_DBCONFIG_TRUSTED_SCHEMA, false)
        .map_err(sql_error)?;
    conn.set_limit(Limit::SQLITE_LIMIT_ATTACHED, 0)
        .map_err(sql_error)?;
    conn.pragma_update(None, "query_only", true)
        .map_err(sql_error)?;
    Ok(())
}

/// The tables and views, by name, with their columns.
fn schema(conn: &Connection) -> Result<Vec<DbTable>, GitError> {
    let mut stmt = conn
        .prepare("SELECT type, name, coalesce(sql, '') FROM sqlite_schema WHERE type IN ('table', 'view') ORDER BY type, name")
        .map_err(|e| refused(format!("not a SQLite database refrail can read: {e}")))?;
    let found: Vec<(String, String, String)> = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .map_err(sql_error)?
        .collect::<Result<_, _>>()
        .map_err(sql_error)?;
    Ok(found
        .into_iter()
        .map(|(kind, name, sql)| {
            let columns = conn
                .prepare(&format!("SELECT * FROM {} LIMIT 0", quote(&name)))
                .map(|s| s.column_names().map(str::to_string).collect())
                .unwrap_or_default();
            DbTable {
                name,
                kind,
                sql,
                columns,
            }
        })
        .collect())
}

/// A name as SQL quotes it.
fn quote(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

fn shared(id: u64) -> Result<Shared, GitError> {
    OPEN.lock()
        .unwrap()
        .iter()
        .find(|(i, _)| *i == id)
        .map(|(_, c)| Arc::clone(c))
        .ok_or_else(|| refused("the database was closed: open the file again"))
}

pub fn close(id: u64) {
    OPEN.lock().unwrap().retain(|(i, _)| *i != id);
}

/// `table`'s rows from `offset`, at most `limit`.
pub fn rows(id: u64, table: &str, offset: u64, limit: u64) -> Result<DbRows, GitError> {
    let conn = shared(id)?;
    let conn = conn.lock().unwrap();
    known(&conn, table)?;
    let sql = format!(
        "SELECT * FROM {} LIMIT {} OFFSET {}",
        quote(table),
        limit.min(5_000) + 1,
        offset
    );
    select(&conn, &sql, limit.min(5_000) as usize)
}

/// How many rows `table` has.
pub fn count(id: u64, table: &str) -> Result<u64, GitError> {
    let conn = shared(id)?;
    let conn = conn.lock().unwrap();
    known(&conn, table)?;
    conn.query_row(&format!("SELECT count(*) FROM {}", quote(table)), [], |r| {
        r.get::<_, i64>(0)
    })
    .map(|n| n as u64)
    .map_err(sql_error)
}

/// A statement of the query box: one, read-only, at most [`MAX_QUERY_ROWS`] rows.
pub fn query(id: u64, sql: &str) -> Result<DbRows, GitError> {
    allowed(sql)?;
    let conn = shared(id)?;
    let conn = conn.lock().unwrap();
    select(&conn, sql.trim().trim_end_matches(';'), MAX_QUERY_ROWS)
}

/// PRAGMAs the query box runs: they only read. Any other (`query_only`, `trusted_schema`, …) would
/// change the connection, which SQLite still calls read-only.
const READ_PRAGMAS: &[&str] = &[
    "table_info",
    "table_xinfo",
    "table_list",
    "index_list",
    "index_info",
    "index_xinfo",
    "foreign_key_list",
    "foreign_key_check",
    "database_list",
    "collation_list",
    "function_list",
    "pragma_list",
    "compile_options",
    "page_count",
    "page_size",
    "freelist_count",
    "encoding",
    "schema_version",
    "user_version",
    "application_id",
    "integrity_check",
    "quick_check",
];

/// The statements the query box runs: SELECT, WITH, VALUES, EXPLAIN and the reading PRAGMAs. A
/// transaction (`BEGIN`), `ATTACH` or a PRAGMA that sets something is refused before SQLite sees
/// it, though SQLite would call them read-only.
fn allowed(sql: &str) -> Result<(), GitError> {
    let mut rest = sql.trim_start();
    // Comments before the statement.
    loop {
        if let Some(r) = rest.strip_prefix("--") {
            rest = r.split_once('\n').map_or("", |(_, r)| r).trim_start();
        } else if let Some(r) = rest.strip_prefix("/*") {
            rest = r.split_once("*/").map_or("", |(_, r)| r).trim_start();
        } else {
            break;
        }
    }
    let word = |s: &str| -> String {
        s.chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
            .collect::<String>()
            .to_ascii_lowercase()
    };
    let first = word(rest);
    match first.as_str() {
        "select" | "with" | "values" | "explain" => Ok(()),
        "pragma" => {
            let mut name = rest[6..].trim_start();
            // A schema before the name: `main.table_info`.
            if let Some((schema, after)) = name.split_once('.')
                && schema
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_')
            {
                name = after;
            }
            let pragma = word(name);
            let after = name[pragma.len()..].trim_start();
            if after.starts_with('=') || !READ_PRAGMAS.contains(&pragma.as_str()) {
                Err(refused(format!(
                    "PRAGMA {pragma} is not run here: only the PRAGMAs that read are"
                )))
            } else if after.starts_with('(')
                && matches!(
                    pragma.as_str(),
                    "user_version" | "application_id" | "schema_version" | "page_size"
                )
            {
                Err(refused(format!("PRAGMA {pragma} is read here, not set")))
            } else {
                Ok(())
            }
        }
        "" => Err(refused("nothing to run")),
        _ => Err(refused(format!(
            "{} is not run here: the query box runs SELECT, WITH, VALUES, EXPLAIN and the PRAGMAs that read",
            first.to_ascii_uppercase()
        ))),
    }
}

fn known(conn: &Connection, table: &str) -> Result<(), GitError> {
    let found: bool = conn
        .query_row(
            "SELECT count(*) > 0 FROM sqlite_schema WHERE type IN ('table', 'view') AND name = ?1",
            [table],
            |r| r.get(0),
        )
        .map_err(sql_error)?;
    if found {
        Ok(())
    } else {
        Err(refused(format!("no table named {table}")))
    }
}

fn select(conn: &Connection, sql: &str, max: usize) -> Result<DbRows, GitError> {
    let started = Instant::now();
    let mut stmt = conn.prepare(sql).map_err(sql_error)?;
    if !stmt.readonly() {
        return Err(refused(
            "only a statement that reads runs here: the database is read only",
        ));
    }
    let columns: Vec<String> = stmt.column_names().map(str::to_string).collect();
    let width = columns.len();
    let mut out = Vec::new();
    let mut more = false;
    let mut rows = stmt.query([]).map_err(sql_error)?;
    while let Some(row) = rows.next().map_err(sql_error)? {
        if out.len() == max {
            more = true;
            break;
        }
        let mut values = Vec::with_capacity(width);
        for i in 0..width {
            values.push(value(row.get_ref(i).map_err(sql_error)?));
        }
        out.push(values);
    }
    Ok(DbRows {
        columns,
        rows: out,
        more,
        ms: started.elapsed().as_millis() as u64,
    })
}

fn value(v: ValueRef<'_>) -> DbValue {
    match v {
        ValueRef::Null => DbValue::Null,
        ValueRef::Integer(n) => DbValue::Int {
            v: if n.unsigned_abs() <= (1u64 << 53) {
                serde_json::Value::from(n)
            } else {
                serde_json::Value::from(n.to_string())
            },
        },
        ValueRef::Real(f) => DbValue::Real { v: f },
        ValueRef::Text(t) => {
            let s = String::from_utf8_lossy(t);
            match s.char_indices().nth(MAX_TEXT) {
                Some((at, _)) => DbValue::Text {
                    v: s[..at].to_string(),
                    cut: true,
                },
                None => DbValue::Text {
                    v: s.into_owned(),
                    cut: false,
                },
            }
        }
        ValueRef::Blob(b) => DbValue::Blob {
            size: b.len(),
            head: b
                .iter()
                .take(16)
                .map(|x| format!("{x:02X}"))
                .collect::<Vec<_>>()
                .join(" "),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{Sandbox, git_ok};

    /// A database written by rusqlite in the test: two tables, a view, NULLs, a blob, many rows;
    /// with `wal`, in WAL mode (its header says so once it is closed).
    fn make_db(path: &Path, wal: bool) {
        let c = Connection::open(path).unwrap();
        if wal {
            let mode: String = c
                .query_row("PRAGMA journal_mode = WAL", [], |r| r.get(0))
                .unwrap();
            assert_eq!(mode, "wal");
        }
        c.execute_batch(
            "CREATE TABLE student (id INTEGER PRIMARY KEY, name TEXT, score REAL, photo BLOB);
             CREATE TABLE mark (student_id INTEGER, value INTEGER);
             CREATE VIEW good AS SELECT name FROM student WHERE score >= 90;
             INSERT INTO student VALUES (1, 'Іваненко', 91.5, x'89504E47'), (2, 'Bondar', NULL, NULL);
             WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 1000)
             INSERT INTO mark SELECT i % 2 + 1, i FROM n;",
        )
        .unwrap();
    }

    #[test]
    fn reads_a_database_copy_pages_counts_and_queries() {
        let sb = Sandbox::new();
        let repo = sb.dir("repo");
        git_ok(&repo, &["init", "-q", "-b", "main"]);
        fs::write(repo.join(".gitignore"), "*.sqlite3\n").unwrap();
        make_db(&repo.join("school.db"), false);
        git_ok(&repo, &["add", "."]);
        git_ok(
            &repo,
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@e",
                "commit",
                "-q",
                "-m",
                "c",
            ],
        );
        let head = git_ok(&repo, &["rev-parse", "HEAD"]).trim().to_string();

        let info = open(&repo, Some(&head), "school.db", Mode::Auto).unwrap();
        let id = info.id.unwrap();
        assert_eq!(info.mode, "copy");
        let names: Vec<_> = info
            .tables
            .iter()
            .map(|t| format!("{}:{}", t.kind, t.name))
            .collect();
        assert_eq!(names, ["table:mark", "table:student", "view:good"]);
        assert_eq!(info.tables[1].columns, ["id", "name", "score", "photo"]);
        assert!(info.tables[1].sql.starts_with("CREATE TABLE student"));

        assert_eq!(count(id, "mark").unwrap(), 1000);
        let page = rows(id, "mark", 990, 50).unwrap();
        assert_eq!((page.rows.len(), page.more), (10, false));
        let page = rows(id, "mark", 0, 100).unwrap();
        assert_eq!((page.rows.len(), page.more), (100, true));
        let students = rows(id, "student", 0, 10).unwrap();
        assert_eq!(
            students.rows[0][1],
            DbValue::Text {
                v: "Іваненко".into(),
                cut: false
            }
        );
        assert_eq!(students.rows[0][2], DbValue::Real { v: 91.5 });
        assert_eq!(
            students.rows[0][3],
            DbValue::Blob {
                size: 4,
                head: "89 50 4E 47".into()
            }
        );
        assert_eq!(students.rows[1][2], DbValue::Null);
        assert_eq!(rows(id, "good", 0, 10).unwrap().rows.len(), 1);
        assert!(rows(id, "nope", 0, 10).is_err());

        let q = query(
            id,
            "SELECT student_id, count(*) AS n FROM mark GROUP BY 1 ORDER BY 1;",
        )
        .unwrap();
        assert_eq!(q.columns, ["student_id", "n"]);
        assert_eq!(q.rows[0][1], DbValue::Int { v: 500.into() });
        // Nothing writes, attaches, or runs two statements.
        for bad in [
            "DELETE FROM mark",
            "INSERT INTO mark VALUES (1, 1)",
            "ATTACH 'x.db' AS x",
            "SELECT 1; DELETE FROM mark",
            "VACUUM INTO 'copy.db'",
            "PRAGMA query_only = 0",
            "pragma main.query_only(0)",
            "PRAGMA trusted_schema = ON",
            "PRAGMA user_version(5)",
            "BEGIN",
            "-- a note\nSAVEPOINT x",
            "",
        ] {
            assert!(query(id, bad).is_err(), "{bad}");
        }
        for good in [
            "/* the marks */ SELECT count(*) FROM mark",
            "WITH m AS (SELECT * FROM mark) SELECT max(value) FROM m",
            "VALUES (1, 'a')",
            "PRAGMA table_info(student)",
            "pragma main.index_list('mark')",
            "PRAGMA user_version",
            "EXPLAIN QUERY PLAN SELECT * FROM mark WHERE value > 3",
        ] {
            assert!(
                query(id, good).is_ok(),
                "{good}: {:?}",
                query(id, good).err()
            );
        }
        assert_eq!(
            query(id, "PRAGMA table_info(student)").unwrap().rows.len(),
            4
        );
        assert_eq!(count(id, "mark").unwrap(), 1000);
        assert!(!repo.join("x.db").exists() && !repo.join("copy.db").exists());
        close(id);
        assert!(count(id, "mark").is_err());
    }

    #[test]
    fn an_ignored_database_on_disk_as_a_copy_or_in_place_and_a_big_one_asks() {
        let sb = Sandbox::new();
        let repo = sb.dir("repo");
        git_ok(&repo, &["init", "-q", "-b", "main"]);
        fs::write(repo.join(".gitignore"), "*.sqlite3\n").unwrap();
        make_db(&repo.join("dev.sqlite3"), true);
        assert_eq!(fs::read(repo.join("dev.sqlite3")).unwrap()[18..20], [2, 2]);
        fs::write(repo.join("tracked.db"), "not a database at all").unwrap();
        git_ok(&repo, &["add", ".gitignore", "tracked.db"]);
        git_ok(
            &repo,
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@e",
                "commit",
                "-q",
                "-m",
                "c",
            ],
        );
        let head = git_ok(&repo, &["rev-parse", "HEAD"]).trim().to_string();

        let copy = open(&repo, None, "dev.sqlite3", Mode::Auto).unwrap();
        assert_eq!((copy.mode, copy.wal), ("copy", false));
        assert_eq!(count(copy.id.unwrap(), "student").unwrap(), 2);
        let file = open(&repo, None, "dev.sqlite3", Mode::InPlace).unwrap();
        assert_eq!(file.mode, "file");
        assert!(query(file.id.unwrap(), "DELETE FROM student").is_err());
        assert_eq!(count(file.id.unwrap(), "student").unwrap(), 2);
        // A -wal file beside it is said; the copy still reads, the file itself is untouched.
        fs::write(repo.join("dev.sqlite3-wal"), "pending writes").unwrap();
        let copy = open(&repo, None, "dev.sqlite3", Mode::Copy).unwrap();
        assert!(copy.wal);
        assert_eq!(count(copy.id.unwrap(), "mark").unwrap(), 1000);
        assert_eq!(fs::read(repo.join("dev.sqlite3")).unwrap()[18..20], [2, 2]);
        // A tracked file is not read from disk; a file that is no database says so.
        assert!(open(&repo, None, "tracked.db", Mode::Auto).is_err());
        let e = open(&repo, Some(&head), "tracked.db", Mode::Auto)
            .unwrap_err()
            .to_string();
        assert!(e.contains("SQLite") || e.contains("database"), "{e}");
        assert!(open(&repo, Some(&head), "tracked.db", Mode::InPlace).is_err());
        assert_eq!(asking(ASK_OVER + 1, false).id, None);
    }
}
