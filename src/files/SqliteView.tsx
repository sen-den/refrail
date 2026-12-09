import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import type { DbInfo, DbRows, DbTable, DbValue } from "../types";
import Grid, { type GridColumn } from "./Grid";
import { CodeBlock } from "./Markdown";

// A SQLite database, read only: its tables and views with their row counts on the left; on the
// right a table's rows (read a page at a time as they come into view), its CREATE statement, or
// a query of one's own. The core opens a copy in memory (or, asked, the file itself read only)
// and runs only statements that read; see dbview.rs.

type Props = {
  repoPath: string;
  /** Null: a file git ignores, read from disk. */
  commit: string | null;
  path: string;
  stamp: number;
  active: boolean;
  onCopied: (what: string) => void;
};

type Mode = "auto" | "copy" | "inplace";
type Tab = "rows" | "schema" | "query";
const PAGE = 200;

const mb = (bytes: number) => `${(bytes / 1024 / 1024).toLocaleString("en-US", { maximumFractionDigits: 1 })} MB`;

export function valueText(v: DbValue): string {
  switch (v.t) {
    case "null":
      return "NULL";
    case "int":
      return String(v.v);
    case "real":
      // 80.0 stays a REAL to the eye.
      return Number.isInteger(v.v) && Math.abs(v.v) < 1e21 ? v.v.toFixed(1) : String(v.v);
    case "text":
      return v.cut ? `${v.v}…` : v.v;
    case "blob":
      return `blob, ${v.size.toLocaleString("en-US")} B${v.head ? `: ${v.head}${v.size > 16 ? " …" : ""}` : ""}`;
  }
}

function valueClass(v: DbValue | undefined): string | undefined {
  if (!v) return undefined;
  if (v.t === "null") return "null";
  if (v.t === "blob") return "blob";
  if (v.t === "text" && v.cut) return "cut";
  return undefined;
}

/** Columns from a set of rows: numeric when most of their filled values are numbers. */
function columnsOf(names: string[], rows: DbValue[][]): GridColumn[] {
  return names.map((name, c) => {
    let filled = 0;
    let numbers = 0;
    for (const row of rows) {
      const v = row[c];
      if (!v || v.t === "null") continue;
      filled++;
      if (v.t === "int" || v.t === "real") numbers++;
    }
    return { name, numeric: filled > 0 && numbers / filled >= 0.8 };
  });
}

export default function SqliteView(props: Props) {
  const { repoPath, commit, path, stamp, active, onCopied } = props;
  const [mode, setMode] = useState<Mode>("auto");
  const [info, setInfo] = useState<DbInfo | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [counts, setCounts] = useState<Map<string, number | string>>(new Map());
  const [picked, setPicked] = useState<string | null>(null);
  const [tab, setTab] = useState<Tab>("rows");

  // Opened again when the file or the revision changes; closed when it is left.
  useEffect(() => {
    let cancelled = false;
    setInfo(null);
    setError(null);
    setCounts(new Map());
    invoke<DbInfo>("db_open", { path: repoPath, commit, file: path, mode })
      .then((i) => {
        if (cancelled) {
          if (i.id !== null) invoke("db_close", { id: i.id });
          return;
        }
        setInfo(i);
        setPicked((p) => (p && i.tables.some((t) => t.name === p) ? p : (i.tables.find((t) => t.kind === "table") ?? i.tables[0])?.name ?? null));
      })
      .catch((e) => !cancelled && setError(String(e)));
    return () => {
      cancelled = true;
    };
  }, [repoPath, commit, path, mode, stamp]);
  const id = info?.id ?? null;
  useEffect(() => {
    return () => {
      if (id !== null) invoke("db_close", { id });
    };
  }, [id]);

  // The counts, one table after another, apart from the rows: a big table's may take a while.
  useEffect(() => {
    if (id === null || !info) return;
    let cancelled = false;
    (async () => {
      for (const t of info.tables) {
        if (cancelled) return;
        const n = await invoke<number>("db_count", { id, table: t.name }).catch((e) => `can't count: ${e}`);
        if (cancelled) return;
        setCounts((m) => new Map(m).set(t.name, n));
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [id, info]);

  if (error) return <p className="placeholder">{error}</p>;
  if (!info) return <p className="placeholder">{mode === "inplace" ? "Opening the database…" : "Reading the database…"}</p>;
  if (info.id === null)
    return (
      <div className="db-ask">
        <p>
          This database is {mb(info.size)}. refrail reads a copy of it into memory, so the app that uses it is never held up or written to; a copy this big takes a few seconds and
          as much memory.
        </p>
        {info.wal && <p className="db-note">A -wal file is beside it: what was written since the last checkpoint is not in a copy.</p>}
        <div className="db-ask-buttons">
          <button className="diff-toggle" onClick={() => setMode("copy")}>
            Read a copy ({mb(info.size)})
          </button>
          {commit === null && (
            <button
              className="diff-toggle"
              title="No copy, so it opens at once; a long count may briefly hold back an app writing to it"
              onClick={() => setMode("inplace")}
            >
              Open the file itself, read only
            </button>
          )}
        </div>
      </div>
    );

  const table = info.tables.find((t) => t.name === picked) ?? null;
  return (
    <div className="db">
      <div className="db-side">
        <div className="db-facts" title={`Opened in ${info.ms} ms`}>
          {info.mode === "file" ? "The file itself, read only" : "A copy in memory, read only"}
        </div>
        {info.wal && info.mode === "copy" && <div className="db-note">A -wal file is beside it: what was written since the last checkpoint is not in this copy.</div>}
        <div className="db-tables" role="listbox">
          {info.tables.length === 0 && <p className="db-note">No tables.</p>}
          {info.tables.map((t) => {
            const n = counts.get(t.name);
            return (
              <button
                key={t.name}
                role="option"
                aria-selected={t.name === picked}
                className={t.name === picked ? "db-table picked" : "db-table"}
                title={`${t.kind === "view" ? "A view" : "A table"}: ${t.columns.join(", ")}`}
                onClick={() => {
                  setPicked(t.name);
                  if (tab === "query") setTab("rows");
                }}
              >
                <span className={t.kind === "view" ? "db-name view" : "db-name"}>{t.name}</span>
                <span className="db-count" title={typeof n === "string" ? n : undefined}>
                  {n === undefined ? "…" : typeof n === "number" ? n.toLocaleString("en-US") : "?"}
                </span>
              </button>
            );
          })}
        </div>
      </div>
      <div className="db-main">
        <div className="db-tabs">
          <button className={tab === "rows" ? "diff-toggle on" : "diff-toggle"} disabled={!table} onClick={() => setTab("rows")}>
            Rows
          </button>
          <button className={tab === "schema" ? "diff-toggle on" : "diff-toggle"} disabled={!table} onClick={() => setTab("schema")}>
            Schema
          </button>
          <button className={tab === "query" ? "diff-toggle on" : "diff-toggle"} onClick={() => setTab("query")}>
            Query
          </button>
          {table && tab !== "query" && (
            <span className="db-where">
              {table.kind === "view" ? "view" : "table"} <b>{table.name}</b> · {table.columns.length} {table.columns.length === 1 ? "column" : "columns"}
            </span>
          )}
        </div>
        {tab === "rows" && table && (
          <TableRows key={`${info.id}:${table.name}`} id={info.id} table={table} count={counts.get(table.name)} active={active} onCopied={onCopied} />
        )}
        {tab === "schema" && table && (
          <div className="db-schema">
            <CodeBlock lang="sql" lines={(table.sql || `-- ${table.name} has no CREATE statement`).split("\n")} />
          </div>
        )}
        {tab === "query" && <Query id={info.id} table={table} active={active} onCopied={onCopied} />}
      </div>
    </div>
  );
}

/** A table's rows, read a page at a time as they come into view. */
function TableRows({ id, table, count, active, onCopied }: { id: number; table: DbTable; count: number | string | undefined; active: boolean; onCopied: (what: string) => void }) {
  const pages = useRef(new Map<number, DbValue[][]>());
  const asked = useRef(new Set<number>());
  const [version, setVersion] = useState(0);
  const [end, setEnd] = useState<{ rows: number; more: boolean } | null>(null);
  const [error, setError] = useState<string | null>(null);

  const read = useCallback(
    (page: number) => {
      if (asked.current.has(page)) return;
      asked.current.add(page);
      invoke<DbRows>("db_rows", { id, table: table.name, offset: page * PAGE, limit: PAGE })
        .then((r) => {
          pages.current.set(page, r.rows);
          setEnd((e) => {
            const rows = page * PAGE + r.rows.length;
            return !e || rows > e.rows || (rows === e.rows && !r.more) ? { rows, more: r.more } : e;
          });
          setVersion((v) => v + 1);
        })
        .catch((e) => setError(String(e)));
    },
    [id, table.name],
  );
  useEffect(() => read(0), [read]);

  const first = pages.current.get(0);
  const columns = useMemo(() => columnsOf(table.columns, first ?? []), [table.columns, first]);
  const value = (r: number, c: number) => pages.current.get(Math.floor(r / PAGE))?.[r % PAGE]?.[c];
  // Until the count comes, the rows known so far and a page more when there are more.
  const total = typeof count === "number" ? count : end ? end.rows + (end.more ? PAGE : 0) : 0;

  if (error) return <p className="placeholder">{error}</p>;
  if (!first) return <p className="placeholder">Reading {table.name}…</p>;
  if (total === 0) return <p className="placeholder">{table.name} has no rows.</p>;
  return (
    <Grid
      columns={columns}
      count={total}
      cell={(r, c) => {
        const v = value(r, c);
        return v === undefined ? undefined : valueText(v);
      }}
      cellClass={(r, c) => valueClass(value(r, c))}
      onRows={(from, to) => {
        for (let p = Math.floor(from / PAGE); p <= Math.floor(Math.max(from, to - 1) / PAGE); p++) read(p);
      }}
      active={active}
      onCopied={onCopied}
      sizeKey={`${table.name}:${version > 0}`}
    />
  );
}

/** The query box: one statement that reads, Ctrl+Enter, at most 10,000 rows. */
function Query({ id, table, active, onCopied }: { id: number; table: DbTable | null; active: boolean; onCopied: (what: string) => void }) {
  const [sql, setSql] = useState(() => (table ? `SELECT * FROM "${table.name.replace(/"/g, '""')}" LIMIT 100` : "SELECT name, type FROM sqlite_schema"));
  const [result, setResult] = useState<DbRows | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [running, setRunning] = useState(false);
  const [seq, setSeq] = useState(0);
  const run = () => {
    if (running || !sql.trim()) return;
    setRunning(true);
    setError(null);
    invoke<DbRows>("db_query", { id, sql })
      .then((r) => {
        setResult(r);
        setSeq((s) => s + 1);
      })
      .catch((e) => {
        setResult(null);
        setError(String(e));
      })
      .finally(() => setRunning(false));
  };
  const columns = useMemo(() => (result ? columnsOf(result.columns, result.rows) : []), [result]);
  return (
    <div className="db-query">
      <div className="db-query-box">
        <textarea
          value={sql}
          spellCheck={false}
          rows={4}
          aria-label="A query that reads"
          onChange={(e) => setSql(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === "Enter" && (e.ctrlKey || e.metaKey)) {
              e.preventDefault();
              run();
            }
          }}
        />
        <div className="db-query-bar">
          <button className="diff-toggle" disabled={running} onClick={run} title="Ctrl+Enter">
            {running ? "Running…" : "Run"}
          </button>
          <span className="db-note">
            {error ? (
              <span className="db-error">{error}</span>
            ) : result ? (
              `${result.rows.length.toLocaleString("en-US")} ${result.rows.length === 1 ? "row" : "rows"}${result.more ? " (the first 10,000)" : ""} · ${result.ms} ms`
            ) : (
              "One statement that reads: SELECT, WITH, VALUES, EXPLAIN, or a PRAGMA that reads. Ctrl+Enter runs it."
            )}
          </span>
        </div>
      </div>
      {result &&
        (result.columns.length === 0 ? (
          <p className="placeholder">The statement returned no columns.</p>
        ) : (
          <Grid
            key={seq}
            columns={columns}
            count={result.rows.length}
            cell={(r, c) => {
              const v = result.rows[r]?.[c];
              return v === undefined ? undefined : valueText(v);
            }}
            cellClass={(r, c) => valueClass(result.rows[r]?.[c])}
            active={active}
            onCopied={onCopied}
          />
        ))}
    </div>
  );
}

/** Cases checked from the console of a check build: `__refrailChecks.sqlite()` returns the failures. */
export function sqliteCases(): string[] {
  const failures: string[] = [];
  const eq = (name: string, got: unknown, want: unknown) => {
    const g = JSON.stringify(got);
    const w = JSON.stringify(want);
    if (g !== w) failures.push(`${name}: got ${g}, want ${w}`);
  };
  eq("null", valueText({ t: "null" }), "NULL");
  eq("big int", valueText({ t: "int", v: "9007199254740993" }), "9007199254740993");
  eq("cut", valueText({ t: "text", v: "abc", cut: true }), "abc…");
  eq("real", [valueText({ t: "real", v: 80 }), valueText({ t: "real", v: 91.5 })], ["80.0", "91.5"]);
  eq("blob", valueText({ t: "blob", size: 20, head: "89 50" }), "blob, 20 B: 89 50 …");
  eq(
    "numeric",
    columnsOf(["a", "b"], [[{ t: "int", v: 1 }, { t: "text", v: "x", cut: false }], [{ t: "null" }, { t: "text", v: "y", cut: false }]]).map((c) => c.numeric),
    [true, false],
  );
  return failures;
}
