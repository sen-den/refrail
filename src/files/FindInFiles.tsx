import { useEffect, useMemo, useRef, useState, type KeyboardEvent as KeyEvent, type ReactNode, type RefObject } from "react";
import { invoke } from "@tauri-apps/api/core";
import FileIcon from "../FileIcon";
import { displayPath } from "../format";
import { matcher, type FindQuery, type Range } from "../find";
import { FindOptions } from "../FindBar";
import { hitPaint, Painted } from "../paint";
import type { GrepAnswer } from "../types";
import { baseName } from "./tree";

// Find in files (Ctrl+Shift+F in the Files tab), in place of the tree: `git grep` over the
// revision's files, the matching lines by file, and Enter or a click opening the file at the line
// with its own find set to the text. Nothing is read from the disk.

/** Waits this long after the last key before asking git. */
const QUIET_MS = 250;

export type GrepOpen = { path: string; line: number; q: FindQuery };

export default function FindInFiles({ repoPath, commit, revLabel, seed, input, onOpen, onClose }: {
  repoPath: string;
  commit: string;
  revLabel: string;
  /** The text to start with: the selection, or the last search. */
  seed: FindQuery & { paths: string };
  input: RefObject<HTMLInputElement | null>;
  onOpen: (to: GrepOpen) => void;
  onClose: (kept: FindQuery & { paths: string }) => void;
}) {
  const [q, setQ] = useState<FindQuery>(seed);
  const [paths, setPaths] = useState(seed.paths);
  const [answer, setAnswer] = useState<{ for: string; a: GrepAnswer } | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [at, setAt] = useState(0);
  const list = useRef<HTMLDivElement>(null);
  const asked = useRef(0);

  const key = JSON.stringify([commit, q.query, q.matchCase, q.regex, !!q.wholeWord, paths]);
  useEffect(() => {
    if (!q.query) {
      setAnswer(null);
      setError(null);
      setBusy(false);
      return;
    }
    const seq = ++asked.current;
    setBusy(true);
    const timer = window.setTimeout(() => {
      invoke<GrepAnswer>("files_grep", {
        path: repoPath,
        commit,
        query: { text: q.query, matchCase: q.matchCase, wholeWord: !!q.wholeWord, regex: q.regex, paths },
      })
        .then((a) => {
          if (seq !== asked.current) return;
          setAnswer({ for: key, a });
          setError(null);
          setAt(0);
        })
        .catch((e) => {
          if (seq !== asked.current) return;
          const text = String(e);
          // A search replaced by the next one says so; that is not an error to show.
          // git names the pattern before its complaint: "-e option, '(x': missing closing parenthesis".
          if (!/cancelled/i.test(text)) setError(text.replace(/^.*?fatal: /s, "").replace(/^-e option, '[\s\S]*': /, "Not a valid pattern: "));
        })
        .finally(() => seq === asked.current && setBusy(false));
    }, QUIET_MS);
    return () => window.clearTimeout(timer);
  }, [key]); // eslint-disable-line react-hooks/exhaustive-deps

  const a = answer?.a ?? null;
  const match = useMemo(() => matcher(q), [q.query, q.matchCase, q.regex, q.wholeWord]); // eslint-disable-line react-hooks/exhaustive-deps
  const lines = a?.lines ?? [];
  const open = (i: number) => {
    const l = lines[i];
    if (l) onOpen({ path: l.path, line: l.line, q });
  };
  const close = () => onClose({ ...q, paths });
  const move = (by: number) => {
    if (lines.length === 0) return;
    const next = Math.max(0, Math.min(lines.length - 1, at + by));
    setAt(next);
    requestAnimationFrame(() => list.current?.querySelector<HTMLElement>(`[data-at="${next}"]`)?.scrollIntoView({ block: "nearest" }));
  };
  const keys = (e: KeyEvent) => {
    if (e.key === "ArrowDown" || e.key === "ArrowUp") {
      e.preventDefault();
      move(e.key === "ArrowDown" ? 1 : -1);
    } else if (e.key === "PageDown" || e.key === "PageUp") {
      e.preventDefault();
      move(e.key === "PageDown" ? 15 : -15);
    } else if (e.key === "Enter") {
      e.preventDefault();
      open(at);
    } else if (e.key === "Escape") {
      e.stopPropagation();
      close();
    } else if (e.altKey && (e.code === "KeyC" || e.code === "KeyR" || e.code === "KeyW")) {
      e.preventDefault();
      const k = e.code === "KeyC" ? "matchCase" : e.code === "KeyW" ? "wholeWord" : "regex";
      setQ((x) => ({ ...x, [k]: !x[k] }));
    }
  };

  // The lines, under a heading per file.
  const rows: ReactNode[] = [];
  let last = "";
  lines.forEach((l, i) => {
    if (l.path !== last) {
      last = l.path;
      const n = lines.filter((x) => x.path === l.path).length;
      rows.push(
        <div key={`f${i}`} className="fif-file" title={displayPath(l.path)} onClick={() => open(i)}>
          <FileIcon name={baseName(l.path)} />
          <span className="fif-name">{baseName(l.path)}</span>
          <span className="fif-dir">{displayPath(l.path.slice(0, Math.max(0, l.path.lastIndexOf("/"))))}</span>
          <span className="ft-count">{n}</span>
        </div>,
      );
    }
    rows.push(
      <div
        key={i}
        data-at={i}
        className={i === at ? "fif-line selected" : "fif-line"}
        onClick={() => {
          setAt(i);
          open(i);
        }}
      >
        <span className="fif-no">{l.line}</span>
        <LineText text={l.text} skipped={l.skipped > 0} hits={match.find(l.text)} />
      </div>,
    );
  });

  const status = !q.query
    ? `In the files at ${revLabel}`
    : error
      ? error
      : busy || !a || answer?.for !== key
        ? "Searching…"
        : a.lines.length === 0
          ? `Nothing found at ${revLabel}`
          : `${a.more ? "More than " : ""}${a.lines.length.toLocaleString("en-US")} ${a.lines.length === 1 ? "line" : "lines"} in ${a.files.toLocaleString("en-US")} ${a.files === 1 ? "file" : "files"}${a.more ? " (the first shown)" : ""}`;

  return (
    <div className="fif" onKeyDown={keys}>
      <div className={error && q.regex ? "search-box fif-box bad" : "search-box fif-box"}>
        <span className="search-icon">⌕</span>
        <input
          ref={input}
          value={q.query}
          placeholder="Find in files (Ctrl+Shift+F)"
          spellCheck={false}
          autoFocus
          onChange={(e) => setQ((x) => ({ ...x, query: e.target.value }))}
        />
        <FindOptions q={q} toggle={(k) => setQ((x) => ({ ...x, [k]: !x[k] }))} />
      </div>
      <div className="search-box fif-box">
        <span className="search-icon" title="Which files">⊂</span>
        <input
          value={paths}
          placeholder="Files to include: app, *.py, !tests"
          spellCheck={false}
          title="Folders, files or patterns such as *.py, separated by commas; !name leaves one out"
          onChange={(e) => setPaths(e.target.value)}
        />
      </div>
      <div className={error ? "files-count warn" : "files-count"}>
        <span title={a && a.flavour === "extended" && q.regex ? "git has no PCRE here: extended regular expressions" : undefined}>{status}</span>
        <span className="toolbar-gap" />
        <button className="link" title="Back to the tree (Esc)" onClick={close}>
          Close
        </button>
      </div>
      <div className="fif-list" ref={list}>
        {rows}
      </div>
    </div>
  );
}

/** Characters of indent and text a line may have before its first match is cut to show it. */
const LEAD = 24;
/** Characters kept before the first match when the line's start is cut. */
const BACK = 10;

/** A found line in the narrow list: its indent dropped, and its start cut when the first match would be out of sight. */
function LineText({ text, skipped, hits }: { text: string; skipped: boolean; hits: Range[] }) {
  const indent = text.length - text.trimStart().length;
  const first = hits.length > 0 ? hits[0][0] : indent;
  const from = first - indent > LEAD ? first - BACK : indent;
  const shown: Range[] = hits.filter(([, e]) => e > from).map(([s, e]) => [Math.max(0, s - from), e - from]);
  return (
    <span className="fif-text">
      {(skipped || from > indent) && "…"}
      <Painted text={text.slice(from)} layers={[hitPaint(shown, -1)]} />
    </span>
  );
}
