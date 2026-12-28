import { Fragment, useCallback, useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { invoke } from "@tauri-apps/api/core";
import { ciMark, open } from "../github";
import type { CiLog, LogError, LogRef, LogSection, TokenHost } from "../types";

// A failed or running check's log in its own tab: the failing step first and open, the others
// folded; plain text with error lines marked; its own find (Ctrl+F). Read only.

export type CiLogTab = { id: number; log: LogRef };

/** "<check> log", and the commit too when another open tab shows the same check of another commit. */
export function ciLogTabTitle(t: CiLogTab, open: CiLogTab[]): string {
  const name = t.log.check.name;
  if (!open.some((o) => o.id !== t.id && o.log.check.name === name)) return `${name} log`;
  return `${name} log @ ${t.log.oid.slice(0, 7)}`;
}

const LINE = 18;
const OVERSCAN = 30;
/** Lines that look like an error, marked; "0 failed" and "no errors" are not. */
const ERROR = /\b(error|errors|failed|failure|failures|fatal|panic|panicked|exception|traceback)\b|✗|✘/i;
const NOT_ERROR = /\b0 (failed|errors?|failures?)\b|\bno errors?\b|\bwithout errors?\b/i;

export function isError(line: string): boolean {
  return ERROR.test(line) && !NOT_ERROR.test(line);
}

type Row = { kind: "head"; s: number } | { kind: "cut"; s: number } | { kind: "line"; s: number; i: number };

/** The failing sections open; with none failing, all of them. */
function firstOpen(log: CiLog): Set<number> {
  const failing = log.sections.map((s, i) => (s.failing ? i : -1)).filter((i) => i >= 0);
  return new Set(failing.length > 0 ? failing : log.sections.map((_, i) => i));
}

function size(bytes: number): string {
  return bytes >= 1024 * 1024 ? `${(bytes / 1024 / 1024).toFixed(1)} MB` : `${Math.max(1, Math.round(bytes / 1024))} KB`;
}

/** What a long log is missing, by step: "the first 27.0 MB of build and the first 310 KB of test". */
function leftOut(log: CiLog): string {
  const cut = log.sections.filter((s) => s.leftOut > 0).sort((a, b) => b.leftOut - a.leftOut);
  const parts = cut.slice(0, 3).map((s) => `the first ${size(s.leftOut)} of ${s.title}`);
  // A GitHub Actions job's log is one text, cut before it is split into steps.
  const before = log.leftOut - cut.reduce((n, s) => n + s.leftOut, 0);
  if (before > 0) parts.unshift(`the job's first ${size(before)}`);
  if (cut.length > 3) parts.push(`the start of ${cut.length - 3} more ${cut.length === 4 ? "step" : "steps"}`);
  return parts.length > 1 ? `${parts.slice(0, -1).join(", ")} and ${parts[parts.length - 1]}` : (parts[0] ?? "");
}

function stateWord(s: LogSection): string {
  if (s.exitCode !== null && s.failing) return `${s.state ?? "failed"}, exit code ${s.exitCode}`;
  return s.state ?? (s.failing ? "failed" : "");
}

/** `text` with each case-insensitive `query` in it marked. */
function Marked({ text, query }: { text: string; query: string }) {
  if (!query) return <>{text}</>;
  const lower = text.toLowerCase();
  const q = query.toLowerCase();
  const parts: ReactNode[] = [];
  let from = 0;
  for (let at = lower.indexOf(q); at >= 0; at = lower.indexOf(q, at + q.length)) {
    parts.push(text.slice(from, at), <mark key={at}>{text.slice(at, at + q.length)}</mark>);
    from = at + q.length;
  }
  parts.push(text.slice(from));
  return (
    <>
      {parts.map((p, i) => (
        <Fragment key={i}>{p}</Fragment>
      ))}
    </>
  );
}

export default function CiLogView({ tab, onAddToken }: { tab: CiLogTab; onAddToken: (server: TokenHost, then?: () => void) => void }) {
  const [log, setLog] = useState<CiLog | null>(null);
  const [error, setError] = useState<LogError | null>(null);
  const [loading, setLoading] = useState(false);
  const [unfolded, setUnfolded] = useState<Set<number>>(new Set());
  const [query, setQuery] = useState("");
  const [at, setAt] = useState(0);
  const [view, setView] = useState({ top: 0, height: 600 });
  const scroller = useRef<HTMLDivElement>(null);
  const find = useRef<HTMLInputElement>(null);
  /** The match to bring into view once its section is open. */
  const pending = useRef<{ s: number; i: number } | null>(null);

  const load = useCallback(
    (fresh: boolean) => {
      setLoading(true);
      invoke<CiLog>("ci_log", { log: tab.log, fresh })
        .then((l) => {
          setLog(l);
          setError(null);
          setUnfolded((prev) => (fresh && prev.size > 0 ? prev : firstOpen(l)));
        })
        .catch((e) => setError(e && typeof e === "object" && "message" in e ? (e as LogError) : { message: String(e), tokenFor: null }))
        .finally(() => setLoading(false));
    },
    [tab.log],
  );
  useEffect(() => load(false), [load]);

  const rows = useMemo(() => {
    const out: Row[] = [];
    log?.sections.forEach((sec, s) => {
      out.push({ kind: "head", s });
      if (!unfolded.has(s)) return;
      if (sec.leftOut > 0) out.push({ kind: "cut", s });
      sec.lines.forEach((_, i) => out.push({ kind: "line", s, i }));
    });
    return out;
  }, [log, unfolded]);

  const matches = useMemo(() => {
    const out: { s: number; i: number }[] = [];
    if (!log || !query) return out;
    const q = query.toLowerCase();
    log.sections.forEach((sec, s) =>
      sec.lines.forEach((l, i) => {
        if (out.length < 20000 && l.toLowerCase().includes(q)) out.push({ s, i });
      }),
    );
    return out;
  }, [log, query]);

  const jump = useCallback(
    (n: number) => {
      if (matches.length === 0) return;
      const k = ((n % matches.length) + matches.length) % matches.length;
      const m = matches[k];
      setAt(k);
      pending.current = m;
      setUnfolded((u) => (u.has(m.s) ? new Set(u) : new Set(u).add(m.s)));
    },
    [matches],
  );
  useEffect(() => {
    setAt(0);
    if (matches.length > 0) jump(0);
  }, [matches]); // eslint-disable-line react-hooks/exhaustive-deps

  // Bring the current match into view once the rows include it.
  useEffect(() => {
    const m = pending.current;
    const box = scroller.current;
    if (!m || !box) return;
    const row = rows.findIndex((r) => r.kind === "line" && r.s === m.s && r.i === m.i);
    if (row < 0) return;
    pending.current = null;
    const top = row * LINE;
    if (top < box.scrollTop || top + LINE > box.scrollTop + box.clientHeight) box.scrollTop = Math.max(0, top - box.clientHeight / 3);
  }, [rows]);

  // Ctrl+F finds in the log while its tab is open: the F key whatever the keyboard layout (on a
  // Ukrainian one its letter is "а").
  useEffect(() => {
    const key = (e: KeyboardEvent) => {
      if ((e.ctrlKey || e.metaKey) && (e.code === "KeyF" || e.key.toLowerCase() === "f")) {
        e.preventDefault();
        find.current?.focus();
        find.current?.select();
      } else if (e.key === "F3") {
        e.preventDefault();
        jump(e.shiftKey ? at - 1 : at + 1);
      }
    };
    window.addEventListener("keydown", key);
    return () => window.removeEventListener("keydown", key);
  }, [jump, at]);

  useEffect(() => {
    const box = scroller.current;
    if (!box) return;
    const measure = () => setView({ top: box.scrollTop, height: box.clientHeight });
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(box);
    return () => observer.disconnect();
  }, [log]);

  const toggle = (s: number) =>
    setUnfolded((u) => {
      const next = new Set(u);
      if (next.has(s)) next.delete(s);
      else next.add(s);
      return next;
    });

  const current = matches[at];
  const first = Math.max(0, Math.floor(view.top / LINE) - OVERSCAN);
  const last = Math.min(rows.length, Math.ceil((view.top + view.height) / LINE) + OVERSCAN);
  const failing = log?.sections.find((s) => s.failing);
  const check = tab.log.check;

  return (
    <div className="cilog">
      <div className="cl-head">
        <span className={`ci-mark ${check.state}`}>{ciMark(check.state).icon}</span>
        <span className="cl-title">
          <b>{check.name}</b>{" "}
          <span className="muted">
            {log?.source ?? "CI"} · {tab.log.oid.slice(0, 8)}
            {log?.waitsForApproval ? " · waiting for approval" : log?.running ? " · running" : failing ? ` · failed in ${failing.title}` : ""}
          </span>
        </span>
        <span className="toolbar-gap" />
        <div className="search-box cl-find">
          <span className="search-icon">⌕</span>
          <input
            ref={find}
            value={query}
            placeholder="Find in the log (Ctrl+F)"
            spellCheck={false}
            onChange={(e) => setQuery(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Enter") jump(e.shiftKey ? at - 1 : at + 1);
              if (e.key === "Escape") setQuery("");
            }}
          />
          <span className="cl-count">{query ? (matches.length ? `${at + 1} of ${matches.length}` : "no match") : ""}</span>
        </div>
        <button className="diff-toggle" disabled={loading} title={log?.running && !log.waitsForApproval ? "Read the running log again" : "Read the log again"} onClick={() => load(true)}>
          {loading ? "Reading…" : "⟳"}
        </button>
        {log?.server && (
          <button className="diff-toggle" title={`Save or forget the token refrail reads ${log.server.host} with`} onClick={() => onAddToken(log.server!, () => load(true))}>
            Woodpecker token…
          </button>
        )}
        {check.url && (
          <button className="diff-toggle" title={check.url} onClick={() => open(check.url!)}>
            Open in browser ↗
          </button>
        )}
      </div>
      {error && (
        <div className="cl-problem">
          <p>{error.message}</p>
          {error.tokenFor && (
            <button className="apply" onClick={() => onAddToken(error.tokenFor!, () => load(true))}>
              {error.message.includes("turned") ? "Save a new token" : "Add a token"} for {error.tokenFor.host}…
            </button>
          )}
        </div>
      )}
      {!log && !error && <p className="placeholder">Reading the log…</p>}
      {log?.waitsForApproval && (
        <p className="cl-note">
          {log.source} holds this pipeline until someone approves it, so no step has run and there is no log yet. Approve it in the browser, then read it
          again with ⟳.
        </p>
      )}
      {log && log.leftOut > 0 && (
        <p className="cl-cut-note">This log is too long to show whole. Left out here: {leftOut(log)}. Open it in the browser for all of it.</p>
      )}
      {log && (
        <div className="cl-scroll" ref={scroller} onScroll={(e) => setView({ top: e.currentTarget.scrollTop, height: e.currentTarget.clientHeight })}>
          <div className="cl-content" style={{ height: rows.length * LINE }}>
            {rows.slice(first, last).map((r, k) => {
              const top = (first + k) * LINE;
              const sec = log.sections[r.s];
              if (r.kind === "head")
                return (
                  <div key={`h${r.s}`} className={sec.failing ? "cl-row cl-section failing" : "cl-row cl-section"} style={{ top }} onClick={() => toggle(r.s)}>
                    <span className="cl-fold">{unfolded.has(r.s) ? "▾" : "▸"}</span>
                    <span className="cl-section-title">{sec.title}</span>
                    {stateWord(sec) && <span className={`cl-state ${sec.state ?? ""}`}>{stateWord(sec)}</span>}
                    <span className="muted">{sec.lines.length} {sec.lines.length === 1 ? "line" : "lines"}</span>
                  </div>
                );
              if (r.kind === "cut")
                return (
                  <div key={`c${r.s}`} className="cl-row cl-cut" style={{ top }}>
                    … its first {size(sec.leftOut)} are left out
                  </div>
                );
              const text = sec.lines[r.i];
              const here = current && current.s === r.s && current.i === r.i;
              return (
                <div key={`l${r.s}:${r.i}`} className={`cl-row cl-line${isError(text) ? " error" : ""}${here ? " current" : ""}`} style={{ top }}>
                  <span className="cl-n">{r.i + 1}</span>
                  <span className="cl-text">
                    <Marked text={text} query={query} />
                  </span>
                </div>
              );
            })}
          </div>
        </div>
      )}
    </div>
  );
}
