import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { fileName } from "../FileTree";
import { displayPath, logDate } from "../format";
import type { BlameCommit, FileChange, FileDiff, FileHistory, GithubRepo, HistoryEntry, LineHistory, Repo } from "../types";
import DiffView, { type DiffTab } from "./DiffView";

// A History tab: the commits that changed a file, following renames, on the left; the selected
// commit's diff of the file, as the file was named in it, on the right. ↑ and ↓ step through the
// commits; the viewer keeps its choices, and the list is read once. In its lines mode the commits
// are those that changed some lines (`git log -L`), each diff only the part that touched them.

export type HistoryTab = {
  id: number;
  /** The file's path at `rev`. */
  path: string;
  /** The revision the history is read up to: a commit id, a full ref name or HEAD. */
  rev: string;
  /** The first and last line, as they are at `rev`, of a lines' history; none for the file's. */
  lines?: [number, number] | null;
};

/** Each row of the list: subject, then date, author and the path then. */
const ROW = 40;
const OVERSCAN = 8;

/** A revision as people write it: a commit's first 8, a branch without `refs/heads/`. */
function shortRev(rev: string): string {
  return /^[0-9a-f]{40,64}$/.test(rev) ? rev.slice(0, 8) : rev.replace(/^refs\/(heads|remotes|tags)\//, "");
}

/** "12–20", or "12" for one line. */
function linesText([from, to]: [number, number]): string {
  return from === to ? `${from}` : `${from}–${to}`;
}

/** What a tab is of: "marks.py", or "marks.py:12–20" for some of its lines. */
function subjectOf(t: HistoryTab): string {
  return t.lines ? `${fileName(t.path)}:${linesText(t.lines)}` : fileName(t.path);
}

/** "History: marks.py" or "History: marks.py:12–20", with the revision when another open tab has the same name. */
export function historyTabTitle(t: HistoryTab, open: HistoryTab[]): string {
  const name = subjectOf(t);
  if (!open.some((o) => o.id !== t.id && subjectOf(o) === name)) return `History: ${name}`;
  return `History: ${name} @ ${shortRev(t.rev)}`;
}

/** The entry as the file the diff shows: its path in that commit and how the commit changed it. */
function fileOf(e: HistoryEntry): FileChange {
  const known = ["A", "M", "D", "R", "C", "T"];
  const status = (known.includes(e.status) ? e.status : "M") as FileChange["status"];
  return { path: e.path, oldPath: e.oldPath, status };
}

type Props = {
  repo: Repo;
  tab: HistoryTab;
  onJump: (oid: string, name: string) => void;
  onOpenCommit: (commit: BlameCommit) => void;
  github: GithubRepo | null;
  /** Lines picked in the diff shown, opened as their own history. */
  onLineHistory: (path: string, rev: string, from: number, to: number) => void;
  /** Two revisions compared: every difference from the older to the newer, opened at the file. */
  onCompare?: (from: string, to: string, path: string) => void;
};

/** A history as the list reads it: each entry, and for a lines' history its diff of the lines. */
type Read = { entries: (HistoryEntry & { diff?: FileDiff })[]; more: boolean };

export default function HistoryView({ repo, tab, onJump, onOpenCommit, github, onLineHistory, onCompare }: Props) {
  const [history, setHistory] = useState<Read | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [at, setAt] = useState(0);
  /** A second revision, Ctrl+clicked, to compare with the selected one. */
  const [second, setSecond] = useState<number | null>(null);
  const list = useRef<HTMLDivElement>(null);
  const [view, setView] = useState({ top: 0, height: 600 });
  /** When g was pressed alone, for Vim's g g. */
  const gPressed = useRef(0);

  useEffect(() => {
    let cancelled = false;
    setHistory(null);
    setError(null);
    const read: Promise<Read> = tab.lines
      ? invoke<LineHistory>("line_history", { path: repo.path, rev: tab.rev, file: tab.path, start: tab.lines[0], end: tab.lines[1] })
      : invoke<FileHistory>("file_history", { path: repo.path, rev: tab.rev, file: tab.path });
    read
      .then((h) => {
        if (cancelled) return;
        setHistory(h);
        setAt(0);
        list.current?.focus();
      })
      .catch((e) => !cancelled && setError(String(e)));
    return () => {
      cancelled = true;
    };
  }, [repo.path, tab.rev, tab.path, tab.lines?.[0], tab.lines?.[1]]); // eslint-disable-line react-hooks/exhaustive-deps

  const entries = history?.entries ?? [];
  const entry = entries[at] ?? null;

  /** Selects a row and keeps it in view. */
  const select = (i: number) => {
    if (i < 0 || i >= entries.length) return;
    setAt(i);
    const box = list.current;
    if (!box) return;
    if (i * ROW < box.scrollTop) box.scrollTop = i * ROW;
    else if ((i + 1) * ROW > box.scrollTop + box.clientHeight) box.scrollTop = (i + 1) * ROW - box.clientHeight;
  };

  const measure = useCallback(() => {
    const box = list.current;
    if (box) setView({ top: box.scrollTop, height: box.clientHeight });
  }, []);
  useEffect(() => {
    const box = list.current;
    if (!box) return;
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(box);
    return () => observer.disconnect();
  }, [measure, history]);

  // The diff of the selected commit, at the file as that commit named it. The file is given, not
  // looked up, so a merge that does not change the file says so rather than showing another file.
  const diffTab: DiffTab | null = useMemo(
    () =>
      entry
        ? { id: tab.id, spec: { kind: "commits", oids: [entry.oid] }, file: fileOf(entry), want: entry.path, label: `${entry.oid.slice(0, 8)} ${entry.subject}` }
        : null,
    [entry, tab.id],
  );
  const noFile = useCallback(() => {}, []);
  const noSpec = useCallback(() => {}, []);

  const from = Math.max(0, Math.floor(view.top / ROW) - OVERSCAN);
  const to = Math.min(entries.length, Math.ceil((view.top + view.height) / ROW) + OVERSCAN);
  const rows = [];
  for (let i = from; i < to; i++) {
    const e = entries[i];
    const moved = e.path !== tab.path || e.oldPath;
    rows.push(
      <div
        key={e.oid}
        className={i === at ? "hist-row selected" : i === second ? "hist-row second" : "hist-row"}
        style={{ top: i * ROW }}
        title={`${e.oid}\n${e.subject}\n${e.author} <${e.email}>\nCtrl+click a second revision to compare the two`}
        onMouseDown={(ev) => {
          if (ev.button !== 0) return;
          if ((ev.ctrlKey || ev.metaKey) && onCompare) {
            ev.preventDefault();
            setSecond(i === at || i === second ? null : i);
            return;
          }
          setSecond(null);
          select(i);
        }}
        onDoubleClick={() => onJump(e.oid, e.oid.slice(0, 8))}
      >
        <div className="hist-line">
          <span className={`hist-status s-${e.status || "M"}`}>{e.status || "·"}</span>
          <span className="hist-subject">{e.subject}</span>
        </div>
        <div className="hist-meta">
          <span className="hist-date">{logDate(e.time)}</span>
          <span className="hist-author">{e.author}</span>
          {moved && (
            <span className="hist-path">{e.oldPath && e.status === "R" ? `${displayPath(e.oldPath)} → ${displayPath(e.path)}` : displayPath(e.path)}</span>
          )}
        </div>
      </div>,
    );
  }

  return (
    <div className="history-tab">
      <div className="history-side">
        <div className="history-head" title={`${tab.path}${tab.lines ? `, lines ${linesText(tab.lines)}` : ""} up to ${tab.rev}`}>
          <span className="history-path">
            {displayPath(tab.path)}
            {tab.lines && `, ${tab.lines[0] === tab.lines[1] ? "line" : "lines"} ${linesText(tab.lines)} at ${shortRev(tab.rev)}`}
          </span>
          {second !== null && entries[second] && entries[at] && onCompare && (
            <button
              className="diff-toggle on"
              title="Every difference from the older of the two to the newer, opened at this file"
              onClick={() => {
                const [older, newer] = second > at ? [entries[second], entries[at]] : [entries[at], entries[second]];
                onCompare(older.oid, newer.oid, newer.path);
              }}
            >
              Compare these two
            </button>
          )}
          <span className="history-count">
            {history ? `${entries.length.toLocaleString()}${history.more ? "+" : ""} ${entries.length === 1 ? "commit" : "commits"}` : error ? "" : "Reading…"}
          </span>
        </div>
        <div
          className="history-list"
          ref={list}
          tabIndex={0}
          onScroll={measure}
          onKeyDown={(e) => {
            const plain = !e.ctrlKey && !e.metaKey && !e.altKey;
            // Vim's j and k step too, G goes to the oldest and g g to the newest.
            const gg = e.key === "g" && plain && Date.now() - gPressed.current < 1000;
            gPressed.current = e.key === "g" && plain && !gg ? Date.now() : 0;
            const vimStep = plain && !e.shiftKey ? (e.key === "j" ? 1 : e.key === "k" ? -1 : 0) : 0;
            const by = vimStep || (e.key === "ArrowDown" ? 1 : e.key === "ArrowUp" ? -1 : e.key === "PageDown" ? 10 : e.key === "PageUp" ? -10 : 0);
            if (by !== 0) {
              e.preventDefault();
              select(Math.max(0, Math.min(entries.length - 1, at + by)));
            } else if (e.key === "Home" || e.key === "End" || gg || (e.key === "G" && plain)) {
              e.preventDefault();
              select(e.key === "Home" || gg ? 0 : entries.length - 1);
            }
          }}
        >
          {error && <p className="placeholder warn">{error}</p>}
          {history && entries.length === 0 && <p className="placeholder">No commit changed {tab.lines ? "these lines" : "this file"} up to here.</p>}
          <div className="history-rows" style={{ height: entries.length * ROW }}>
            {rows}
          </div>
          {history?.more && <p className="placeholder">and older commits: only the newest {entries.length.toLocaleString()} are listed.</p>}
        </div>
      </div>
      <div className="history-diff">
        {diffTab ? (
          <DiffView
            repo={repo}
            tab={diffTab}
            onFile={noFile}
            onJump={onJump}
            onOpenCommit={onOpenCommit}
            onSpec={noSpec}
            github={github}
            hideFiles
            given={entry?.diff ?? null}
            onLineHistory={onLineHistory}
          />
        ) : (
          <p className="placeholder">{history ? "" : "Reading the history…"}</p>
        )}
      </div>
    </div>
  );
}
