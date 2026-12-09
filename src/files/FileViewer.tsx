import { useCallback, useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { invoke } from "@tauri-apps/api/core";
import { displayPath } from "../format";
import type { BlameCommit, BlamePrevious, FileBlame, FileText, GithubRepo, Repo, TreeEntry } from "../types";
import { blameLabel, blameModel, blameShade, type BlameHover, type BlameModel } from "../diff/blame";
import { BlameGrip, useBlameWidth } from "../diff/blameWidth";
import { BlameTipHost } from "../diff/DiffView";
import { charWidth } from "../diff/SideBySide";
import { githubLineLink, pathLine } from "../diff/links";
import { ancestors, baseName, size } from "./tree";
import { countText, matcher, MAX_HITS, type FindQuery, type Range } from "../find";
import FindBar from "../FindBar";
import { hitPaint, Painted } from "../paint";
import Stripe, { type StripeMark } from "../Stripe";
import { langOf, MAX_SYNTAX_LINES, tokenize, wsPaint } from "../syntax";
import { useCodePrefs } from "../codePrefs";
import { FilePicture, isPicture } from "../diff/PictureDiff";
import Grid, { type GridCell, type GridColumn } from "./Grid";
import { guessSep, numericColumns, parseCsv, sepName } from "./csv";
import { ENCODINGS, encodingLabel, isPdf, openable, opensRendered, RENDERED_LABEL, rememberRendered, renderedKind } from "./views";
import Markdown from "./Markdown";
import NotebookView from "./Notebook";
import PdfView from "./PdfView";
import SqliteView from "./SqliteView";

// A file of the Files tab, read only: its lines as the revision has them, the rows in view
// drawn, with line numbers, blame behind a toggle, its own find (Ctrl+F), go to line (Ctrl+G),
// and lines picked on their numbers to copy, link to or follow back. A file git ignores is read
// from the checkout's disk instead, and what needs history (blame, History, the revisions,
// Compare with, a GitHub link) is left out.

const LINE = 19;
const OVERSCAN = 20;
const PAD = 24;

type Props = {
  repo: Repo;
  /** The commit everything is read at. */
  commit: string;
  /** What the picker names: "main", "v1.2", "3f2a1b9c". */
  revLabel: string;
  entry: TreeEntry;
  /** A line to go to and pick, from a way in; `seq` repeats a request. */
  target: { line: number; seq: number } | null;
  /** The request was carried out: the next time the file opens, it opens where it was left. */
  onTargetDone: (seq: number) => void;
  /** The first line in view when the file was last left, to come back to. */
  topLine: number;
  /** For a file git ignores: bumped when it is to be read from disk again. */
  stamp?: number;
  onTopLine: (line: number) => void;
  /** The Files tab shows: its keys are on. */
  active: boolean;
  blameOn: boolean;
  onBlame: (on: boolean) => void;
  github: GithubRepo | null;
  /** A folder of the breadcrumbs, opened in the tree. */
  onFolder: (path: string) => void;
  onJump: (oid: string, name: string) => void;
  onOpenCommit: (commit: BlameCommit) => void;
  onHistory: (path: string, rev: string) => void;
  onLineHistory: (path: string, rev: string, from: number, to: number) => void;
  onShowPath: (path: string) => void;
  /** "Blame before this change": the file where the line's last change started from. */
  onPrevious: (to: BlamePrevious) => void;
  /** A line opened from find in files: the find opens with its text, at the match on that line. */
  findSeed?: { q: FindQuery; line: number; seq: number } | null;
  /** A link of a rendered file: another file of the tree (at a line), or a folder. */
  onOpenPath: (path: string, line: number | null) => void;
  /** The revision is the checkout's own: Open opens the file on disk, not a copy. */
  checkedOut: boolean;
  /** The file's previous (1) or next (-1) revision, and what stepping last said. */
  onStep?: (by: 1 | -1) => void;
  stepNote?: string | null;
  /** "Compare with…": the revisions offered, by group, and the one picked. */
  compareChoices?: { group: string; items: { value: string; label: string }[] }[];
  onCompare?: (other: string) => void;
};

type Pick = { from: number; to: number };
type Menu =
  | { kind: "lines"; x: number; y: number }
  | { kind: "blame"; x: number; y: number; commit: number; line: number; note: string | null };

/** Each match of the query: line (from 1) and its characters. */
type Hit = { line: number; at: number; end: number };

const NO_QUERY: FindQuery = { query: "", matchCase: false, regex: false };

export default function FileViewer(props: Props) {
  const { repo, commit, revLabel, entry, target, topLine, onTopLine, active, blameOn, onBlame, github } = props;
  // A notebook is read whole: its pictures are inside it, and a part is no JSON.
  const [whole, setWhole] = useState(() => renderedKind(entry.path) === "notebook");
  /** An svg is shown as its picture until its text is asked for. */
  const [svgText, setSvgText] = useState(false);
  /** A table or Markdown is drawn until Text is asked for, remembered per kind. */
  const kind = renderedKind(entry.path);
  const [rendered, setRenderedNow] = useState(() => kind !== null && opensRendered(kind));
  const setRendered = (on: boolean) => {
    if (kind) rememberRendered(kind, on);
    setRenderedNow(on);
  };
  /** An encoding picked for the file; null while it is guessed from the bytes. */
  const [encoding, setEncoding] = useState<string | null>(null);
  /** A table's cell to bring into view: a find's match, a row gone to. */
  const [reveal, setReveal] = useState<(GridCell & { seq: number }) | null>(null);
  const [text, setText] = useState<FileText | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [blame, setBlame] = useState<FileBlame | null>(null);
  const [blameError, setBlameError] = useState<string | null>(null);
  const [view, setView] = useState({ top: 0, height: 0 });
  const [pick, setPick] = useState<Pick | null>(null);
  const [menu, setMenu] = useState<Menu | null>(null);
  const [find, setFind] = useState<{ open: boolean; q: FindQuery; at: number }>({ open: false, q: NO_QUERY, at: 0 });
  const [goTo, setGoTo] = useState<string | null>(null);
  const [copied, setCopied] = useState<string | null>(null);
  /** What Open or Show in folder could not do. */
  const [openNote, setOpenNote] = useState<string | null>(null);
  const scroller = useRef<HTMLDivElement>(null);
  const findBox = useRef<HTMLInputElement>(null);
  const goBox = useRef<HTMLInputElement>(null);
  const hover = useRef<((h: BlameHover | null) => void) | null>(null);
  /** The first line to show once the text comes: a request's, else where the reader left it. */
  const pending = useRef<{ line: number; pick: boolean } | null>(target ? { line: target.line, pick: true } : { line: topLine, pick: false });
  const reading = entry.kind !== "module";
  /** Git ignores it: read from disk, with no history. */
  const ignored = !!entry.ignored;
  const stamp = props.stamp ?? 0;
  /** Open opens the checkout's own file: at the checked-out revision, and when git ignores it. */
  const checkout = ignored || props.checkedOut;

  // The text: read again when the revision's commit moves (an ignored file, when the tab reads
  // the checkout again), kept where it was scrolled.
  useEffect(() => {
    if (!reading) return;
    let cancelled = false;
    setError(null);
    const read = ignored
      ? invoke<FileText>("ignored_text", { path: repo.path, file: entry.path, whole, encoding })
      : invoke<FileText>("file_text", { path: repo.path, commit, file: entry.path, whole, encoding });
    read
      .then((t) => !cancelled && setText(t))
      .catch((e) => {
        if (cancelled) return;
        setText(null);
        setError(String(e));
      });
    return () => {
      cancelled = true;
    };
  }, [repo.path, commit, entry.path, whole, reading, ignored, stamp, encoding]);

  const showRendered = kind !== null && rendered && text !== null && !text.binary;
  const showTable = showRendered && kind === "table";
  // Blame waits for the text, so a binary file is never blamed; a drawn file is blamed as Text.
  const pdf = isPdf(entry.path);
  const blamable = text !== null && !text.binary && !ignored && !showRendered && !pdf;
  useEffect(() => {
    if (!blameOn || !blamable) {
      setBlame(null);
      return;
    }
    let cancelled = false;
    setBlameError(null);
    invoke<FileBlame>("file_blame", { path: repo.path, commit, file: entry.path })
      .then((b) => !cancelled && setBlame(b))
      .catch((e) => !cancelled && setBlameError(String(e)));
    return () => {
      cancelled = true;
    };
  }, [blameOn, repo.path, commit, entry.path, blamable]);

  // A new request from a way in: go to its line and pick it.
  const seq = target?.seq;
  useEffect(() => {
    if (target) pending.current = { line: target.line, pick: true };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [seq]);

  const lines = useMemo(() => text?.lines ?? [], [text]);
  // A CSV's records: the separator guessed, the first record the header.
  const table = useMemo(() => {
    if (!showTable) return null;
    const joined = lines.join("\n");
    const csv = parseCsv(joined, guessSep(joined, entry.path));
    const header = csv.rows[0] ?? [];
    const numeric = numericColumns(csv.rows, csv.width);
    const columns: GridColumn[] = Array.from({ length: csv.width }, (_, c) => ({
      name: header[c] ? header[c] : `(${c + 1})`,
      numeric: numeric[c],
    }));
    return { csv, columns, header: header.length, records: csv.rows.slice(1) };
  }, [showTable, lines, entry.path]);
  const code = useCodePrefs();
  const lang = useMemo(() => (code.syntax ? langOf(entry.path) : null), [code.syntax, entry.path]);
  const colors = useMemo(() => (lang && lines.length <= MAX_SYNTAX_LINES ? tokenize(lines, lang) : null), [lines, lang]);
  const model: BlameModel | null = useMemo(() => (blame ? blameModel([{ left: null, right: blame }], new Set()) : null), [blame]);
  const owner = useCallback((n: number) => (model ? model.at(0, "right", n) : -1), [model]);

  const numW = Math.max(3, String(lines.length).length) * 8 + 18;
  const blameW = useBlameWidth();
  const gutterW = numW + (model ? blameW : 0);
  const charW = charWidth(12.5);
  const widest = useMemo(() => lines.reduce((m, l) => Math.max(m, l.length + 3 * (l.split("\t").length - 1)), 0), [lines]);

  const scrollTo = useCallback((line: number, how: "center" | "top" = "center") => {
    const el = scroller.current;
    if (!el) return;
    const y = (line - 1) * LINE;
    if (how === "top") el.scrollTop = y;
    else if (y < el.scrollTop || y + LINE > el.scrollTop + el.clientHeight) el.scrollTop = Math.max(0, y - el.clientHeight / 3);
  }, []);

  // Once lines are there: the pending line, in view.
  useEffect(() => {
    const want = pending.current;
    if (!text || !want || !scroller.current) return;
    pending.current = null;
    const line = Math.min(Math.max(1, want.line), Math.max(1, text.lines.length));
    if (want.pick) {
      setPick({ from: line, to: line });
      scrollTo(line);
      if (target) props.onTargetDone(target.seq);
    } else scrollTo(line, "top");
    const el = scroller.current;
    setView({ top: el.scrollTop, height: el.clientHeight });
  }, [text, seq, scrollTo]);

  useEffect(() => {
    const el = scroller.current;
    if (!el) return;
    const observer = new ResizeObserver(() => setView({ top: el.scrollTop, height: el.clientHeight }));
    observer.observe(el);
    return () => observer.disconnect();
  }, [text]);

  const frame = useRef(0);
  const onScroll = () => {
    cancelAnimationFrame(frame.current);
    frame.current = requestAnimationFrame(() => {
      const el = scroller.current;
      if (!el) return;
      setView({ top: el.scrollTop, height: el.clientHeight });
      onTopLine(Math.floor(el.scrollTop / LINE) + 1);
    });
  };

  // Find.
  const q = find.open ? find.q : NO_QUERY;
  const match = useMemo(() => matcher(q), [q.query, q.matchCase, q.regex, q.wholeWord]); // eslint-disable-line react-hooks/exhaustive-deps
  const { hits, hitsByLine } = useMemo(() => {
    const hits: Hit[] = [];
    const hitsByLine = new Map<number, Range[]>();
    for (let i = 0; i < lines.length && hits.length < MAX_HITS; i++) {
      const found = match.find(lines[i]);
      if (found.length === 0) continue;
      hitsByLine.set(i + 1, found);
      for (const [at, end] of found) hits.push({ line: i + 1, at, end });
    }
    return { hits, hitsByLine };
  }, [lines, match]);
  /** A mark on the stripe for each line with a match. */
  const stripeMarks = useMemo(() => {
    const marks: StripeMark[] = [];
    let last = -1;
    for (const h of hits)
      if (h.line !== last) {
        marks.push({ top: (h.line - 1) * LINE, height: LINE, color: "--hit" });
        last = h.line;
      }
    return marks;
  }, [hits]);
  // In a table, find marks cells.
  const cells = useMemo(() => {
    const list: GridCell[] = [];
    const byRow = new Map<number, Set<number>>();
    if (!table || !find.open || !find.q.query) return { list, byRow };
    for (let row = 0; row < table.records.length && list.length < MAX_HITS; row++) {
      const r = table.records[row];
      for (let col = 0; col < r.length && list.length < MAX_HITS; col++) {
        if (match.find(r[col]).length === 0) continue;
        list.push({ row, col });
        let set = byRow.get(row);
        if (!set) byRow.set(row, (set = new Set()));
        set.add(col);
      }
    }
    return { list, byRow };
  }, [table, match, find.open, find.q.query]);
  const hitCount = table ? cells.list.length : hits.length;
  const cellNow = table && cells.list.length ? cells.list[Math.min(find.at, cells.list.length - 1)] : null;
  const current = hits.length ? hits[Math.min(find.at, hits.length - 1)] : null;
  const showHit = useCallback(
    (h: Hit | null) => {
      if (!h) return;
      scrollTo(h.line);
      const el = scroller.current;
      if (!el) return;
      const x = gutterW + 8 + h.at * charW;
      if (x < el.scrollLeft + gutterW || x > el.scrollLeft + el.clientWidth - 40) el.scrollLeft = Math.max(0, x - gutterW - el.clientWidth / 3);
    },
    [scrollTo, gutterW, charW],
  );
  const step = (by: number) => {
    if (table) {
      if (cells.list.length === 0) return;
      const at = (Math.min(find.at, cells.list.length - 1) + by + cells.list.length) % cells.list.length;
      setFind((f) => ({ ...f, at }));
      setReveal({ ...cells.list[at], seq: Date.now() });
      return;
    }
    if (hits.length === 0) return;
    const at = (Math.min(find.at, hits.length - 1) + by + hits.length) % hits.length;
    setFind((f) => ({ ...f, at }));
    showHit(hits[at]);
  };
  // From find in files: the find opens with its text, its current match the first on the line.
  const seededAt = useRef<number | null>(null);
  const seedSeq = props.findSeed?.seq;
  useEffect(() => {
    const s = props.findSeed;
    if (!s) return;
    seededAt.current = s.line;
    setFind({ open: true, q: s.q, at: 0 });
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [seedSeq]);
  useEffect(() => {
    if (seededAt.current === null || hits.length === 0) return;
    const line = seededAt.current;
    seededAt.current = null;
    setFind((f) => ({ ...f, at: Math.max(0, hits.findIndex((h) => h.line >= line)) }));
  }, [hits]);

  // Typing goes to the first match at or below the top of the view.
  useEffect(() => {
    if (seededAt.current !== null) return;
    if (table) {
      if (!find.open || cells.list.length === 0) return;
      setFind((f) => ({ ...f, at: 0 }));
      setReveal({ ...cells.list[0], seq: Date.now() });
      return;
    }
    if (!find.open || hits.length === 0) return;
    const top = Math.floor((scroller.current?.scrollTop ?? 0) / LINE) + 1;
    const at = Math.max(0, hits.findIndex((h) => h.line >= top));
    setFind((f) => ({ ...f, at }));
    showHit(hits[at]);
    // Only when the query changes.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [match, find.open]);

  const pickedText = () => (pick ? lines.slice(pick.from - 1, pick.to).join("\n") : "");
  const copy = (value: string, what: string) => {
    navigator.clipboard.writeText(value);
    setCopied(what);
    setMenu(null);
  };
  useEffect(() => {
    if (!copied) return;
    const t = setTimeout(() => setCopied(null), 1500);
    return () => clearTimeout(t);
  }, [copied]);

  // The keys of the viewer, while the tab shows: Ctrl+F, Ctrl+G, F3, Ctrl+C on picked lines.
  useEffect(() => {
    // A PDF has its viewer's keys; a database is no text.
    if (!active || pdf || text?.database) return;
    const onKey = (e: KeyboardEvent) => {
      const ctrl = (e.ctrlKey || e.metaKey) && !e.altKey;
      const key = (code: string, letter: string) => e.code === code || e.key.toLowerCase() === letter;
      if (ctrl && !e.shiftKey && key("KeyF", "f")) {
        e.preventDefault();
        // Rendered Markdown is found in as Text.
        if (showRendered && !showTable) setRenderedNow(false);
        setFind((f) => ({ ...f, open: true }));
        requestAnimationFrame(() => findBox.current?.select());
      } else if (ctrl && !e.shiftKey && key("KeyG", "g")) {
        e.preventDefault();
        if (showRendered && !showTable) setRenderedNow(false);
        setGoTo((g) => g ?? "");
        requestAnimationFrame(() => goBox.current?.select());
      } else if (e.key === "F3" && find.open) {
        e.preventDefault();
        step(e.shiftKey ? -1 : 1);
      } else if (ctrl && !e.shiftKey && key("KeyC", "c") && pick) {
        const target = e.target as HTMLElement | null;
        const typing = target && (target.tagName === "INPUT" || target.tagName === "TEXTAREA");
        if (typing || (window.getSelection()?.toString() ?? "") !== "") return;
        e.preventDefault();
        copy(pickedText(), pick.from === pick.to ? "Copied the line" : `Copied ${pick.to - pick.from + 1} lines`);
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  });

  useEffect(() => {
    if (!menu) return;
    const close = () => setMenu(null);
    const escape = (e: KeyboardEvent) => e.key === "Escape" && setMenu(null);
    document.addEventListener("mousedown", close);
    document.addEventListener("keydown", escape);
    window.addEventListener("blur", close);
    return () => {
      document.removeEventListener("mousedown", close);
      document.removeEventListener("keydown", escape);
      window.removeEventListener("blur", close);
    };
  }, [menu]);

  const onNumber = (n: number, e: { shiftKey: boolean }) =>
    setPick((p) => (e.shiftKey && p ? { from: Math.min(p.from, n), to: Math.max(p.to, n) } : { from: n, to: n }));

  const blamePick = (c: number, alt: boolean) => {
    if (!model) return;
    const bc = model.commits[c];
    if (alt) props.onOpenCommit(bc);
    else props.onJump(bc.oid, bc.oid.slice(0, 8));
  };

  const before = (c: number, line: number) => {
    if (!model) return;
    const bc = model.commits[c];
    invoke<BlamePrevious | null>("blame_previous", { path: repo.path, commit, file: entry.path, line })
      .then((prev) => {
        if (prev) {
          setMenu(null);
          props.onPrevious(prev);
        } else
          setMenu((m) => (m && m.kind === "blame" ? { ...m, note: `Nothing before it: ${bc.oid.slice(0, 8)} added ${displayPath(bc.path)}.` } : m));
      })
      .catch((e) => setMenu((m) => (m && m.kind === "blame" ? { ...m, note: String(e) } : m)));
  };

  // The breadcrumbs: each folder opens in the tree.
  const crumbs = (
    <span className="fv-path">
      {ancestors(entry.path).map((p) => (
        <span key={p}>
          <button className="link fv-crumb" title={`Show ${displayPath(p)} in the tree`} onClick={() => props.onFolder(p)}>
            {baseName(p)}
          </button>
          <span className="fv-sep">/</span>
        </span>
      ))}
      <b>{baseName(entry.path)}</b>
    </span>
  );

  const facts: string[] = [];
  if (entry.size !== null) facts.push(size(entry.size));
  if (table) {
    const rows = table.records.length;
    facts.push(`${rows.toLocaleString("en-US")} ${rows === 1 ? "row" : "rows"}${text && text.leftOut > 0 ? " shown" : ""}`);
    facts.push(`${table.columns.length} ${table.columns.length === 1 ? "column" : "columns"}`);
    if (table.columns.length > 1) facts.push(`“${sepName(table.csv.sep)}”`);
  } else if (text?.database) facts.push("SQLite database");
  else if (text && !text.binary && !pdf) facts.push(`${lines.length.toLocaleString("en-US")} ${lines.length === 1 ? "line" : "lines"}${text.leftOut > 0 ? " shown" : ""}`);

  const first = Math.max(0, Math.floor(view.top / LINE) - OVERSCAN);
  const last = Math.min(lines.length, Math.ceil((view.top + view.height) / LINE) + OVERSCAN);
  const firstInView = Math.floor(view.top / LINE) + 1;
  const rows: ReactNode[] = [];
  for (let i = first; i < last; i++) {
    const n = i + 1;
    const c = owner(n);
    const picked = pick !== null && n >= pick.from && n <= pick.to;
    rows.push(
      <div key={n} className={picked ? "fv-row picked" : "fv-row"} style={{ top: i * LINE }}>
        <span className="fv-gutter" style={{ width: gutterW }}>
          {model &&
            (c < 0 ? (
              <span className="fv-bl" style={{ width: blameW }}>
                <BlameGrip />
              </span>
            ) : (
              <span
                className="fv-bl who"
                style={{ width: blameW, background: blameShade(model.age[c]) }}
                onMouseMove={(e) => hover.current?.({ commit: c, x: e.clientX, y: e.clientY })}
                onMouseLeave={() => hover.current?.(null)}
                onClick={(e) => blamePick(c, e.altKey)}
                onContextMenu={(e) => {
                  e.preventDefault();
                  hover.current?.(null);
                  setMenu({ kind: "blame", x: e.clientX, y: e.clientY, commit: c, line: n, note: null });
                }}
              >
                {n === firstInView || owner(n - 1) !== c ? blameLabel(model.commits[c]) : ""}
                <BlameGrip />
              </span>
            ))}
          <span
            className="fv-ln"
            style={{ width: numW }}
            onClick={(e) => onNumber(n, e)}
            onContextMenu={(e) => {
              e.preventDefault();
              if (!picked) setPick({ from: n, to: n });
              setMenu({ kind: "lines", x: e.clientX, y: e.clientY });
            }}
          >
            {n}
          </span>
        </span>
        <span className="fv-code">
          <Painted
            text={lines[i]}
            layers={[colors?.[i], code.whitespace ? wsPaint(lines[i]) : null, hitPaint(hitsByLine.get(n), current && current.line === n ? current.at : -1)]}
          />
        </span>
      </div>,
    );
  }

  const range = pick ? (pick.from === pick.to ? `line ${pick.from}` : `lines ${pick.from}–${pick.to}`) : "";
  const menuLeft = (x: number) => Math.min(x, window.innerWidth - 330);

  let body: ReactNode;
  if (entry.kind === "module") body = <p className="placeholder">A submodule: another repository's history, with nothing to read here.</p>;
  else if (error) body = <p className="placeholder">{error}</p>;
  else if (!text) body = <p className="placeholder">Reading {baseName(entry.path)}…</p>;
  else if (pdf && text.size > 0) body = <PdfView repoPath={repo.path} commit={ignored ? null : commit} path={entry.path} stamp={stamp} />;
  else if (text.database)
    body = (
      <SqliteView
        key={`${commit}:${entry.path}`}
        repoPath={repo.path}
        commit={ignored ? null : commit}
        path={entry.path}
        stamp={stamp}
        active={active}
        onCopied={setCopied}
      />
    );
  else if (isPicture(entry.path) && (text.binary || !svgText))
    body = <FilePicture key={stamp} repoPath={repo.path} commit={ignored ? null : commit} path={entry.path} />;
  else if (text.binary) body = <p className="placeholder">Binary file, {size(text.size)}.</p>;
  else if (lines.length === 0) body = <p className="placeholder">Empty file.</p>;
  else if (showRendered && kind === "markdown")
    body = <Markdown lines={lines} path={entry.path} repoPath={repo.path} commit={commit} fromDisk={ignored} onOpenPath={props.onOpenPath} />;
  else if (showRendered && kind === "notebook")
    body = <NotebookView lines={lines} path={entry.path} repoPath={repo.path} commit={commit} fromDisk={ignored} onOpenPath={props.onOpenPath} />;
  else if (table)
    body = (
      <Grid
        columns={table.columns}
        count={table.records.length}
        cell={(r, c) => table.records[r]?.[c] ?? ""}
        rowNote={(r) => {
          const n = table.records[r]?.length ?? 0;
          return n === table.header ? null : `${n} ${n === 1 ? "field" : "fields"}; the header has ${table.header}`;
        }}
        hits={cells.byRow}
        current={cellNow}
        reveal={reveal}
        active={active}
        sizeKey={table}
        onCopied={setCopied}
      />
    );
  else
    body = (
      <div className="stripe-wrap">
      <div className="fv-scroll" ref={scroller} onScroll={onScroll} tabIndex={0}>
        <div className="fv-content" style={{ height: lines.length * LINE + PAD, width: `max(100%, ${Math.ceil(gutterW + 20 + widest * charW)}px)` }}>
          {rows}
        </div>
      </div>
      {find.open && (
        <Stripe
          total={lines.length * LINE + PAD}
          marks={stripeMarks}
          title="Where the matches are; click to go there"
          onPick={(y) => {
            const el = scroller.current;
            if (el) el.scrollTop = Math.max(0, y - el.clientHeight / 2);
          }}
        />
      )}
      </div>
    );

  return (
    <div className="fv">
      <div className="fv-head">
        <div className="fv-title">
          {crumbs}
          <span
            className="fv-facts"
            title={ignored ? "Git ignores this file: it is read from this checkout's disk, and has no history" : `At ${revLabel} (${commit.slice(0, 8)})`}
          >
            <span className={ignored ? "fv-ignored" : "hash"}>{ignored ? "ignored" : revLabel}</span>
            {facts.length > 0 && ` · ${facts.join(" · ")}`}
          </span>
          {text && !text.binary && !pdf && (encoding !== null || text.encoding !== "utf-8") && (
            <select
              className="fv-enc"
              value={encoding ?? ""}
              title="The encoding the file is read in: guessed from its bytes, or picked here"
              onChange={(e) => setEncoding(e.target.value || null)}
            >
              <option value="">{encoding === null ? `${encodingLabel(text.encoding)} (guessed)` : "Guess"}</option>
              {ENCODINGS.map(([name, label]) => (
                <option key={name} value={name}>
                  {label}
                </option>
              ))}
            </select>
          )}
          <span className="toolbar-gap" />
          {copied && <span className="fv-copied">{copied}</span>}
          {reading && !ignored && !text?.binary && !pdf && (
            <button
              className={blameOn ? "diff-toggle on" : "diff-toggle"}
              aria-pressed={blameOn}
              title={blameError ?? "Who wrote each line, and when (git blame)"}
              onClick={() => {
                // Blame is drawn on the text.
                if (!blameOn && showRendered) setRenderedNow(false);
                onBlame(!blameOn);
              }}
            >
              Blame{blameOn && !blame && !blameError ? "…" : ""}
            </button>
          )}
          {kind && text && !text.binary && (
            <button className="diff-toggle" title={rendered ? "Show the file's text" : `Show the file as a ${RENDERED_LABEL[kind].toLowerCase()}`} onClick={() => setRendered(!rendered)}>
              {rendered ? "Text" : RENDERED_LABEL[kind]}
            </button>
          )}
          {text && !text.binary && isPicture(entry.path) && (
            <button className="diff-toggle" title={svgText ? "Show the picture" : "Show the svg's text"} onClick={() => setSvgText((t) => !t)}>
              {svgText ? "Picture" : "Text"}
            </button>
          )}
          {props.onStep && !ignored && (
            <span className="fv-steps">
              <button className="tool-icon" title="The previous revision: the commit before that changed this file (Alt+,)" onClick={() => props.onStep?.(1)}>
                ‹
              </button>
              <button className="tool-icon" title="The next revision: the commit after that changed this file (Alt+.)" onClick={() => props.onStep?.(-1)}>
                ›
              </button>
            </span>
          )}
          {props.compareChoices && !ignored && (
            <select
              className="fv-compare"
              value=""
              title={`Every difference between another revision and ${revLabel}, opened at this file`}
              onChange={(e) => e.target.value && props.onCompare?.(e.target.value)}
            >
              <option value="">Compare with…</option>
              {props.compareChoices
                .filter((g) => g.items.length > 0)
                .map((g) => (
                  <optgroup key={g.group} label={g.group}>
                    {g.items.map((c) => (
                      <option key={c.value} value={c.value}>
                        {c.label}
                      </option>
                    ))}
                  </optgroup>
                ))}
            </select>
          )}
          {!ignored && (
            <>
              <button className="diff-toggle" title={`The commits that changed ${displayPath(entry.path)} up to ${revLabel}, following renames`} onClick={() => props.onHistory(entry.path, commit)}>
                History
              </button>
              <button className="diff-toggle" title="The Log filtered to this file" onClick={() => props.onShowPath(entry.path)}>
                Show in Log
              </button>
            </>
          )}
          {reading && openable(entry.path) && (
            <button
              className="diff-toggle"
              title={
                checkout
                  ? `Open ${baseName(entry.path)} in the app the system opens it with: the file in this checkout`
                  : `Open a read-only copy of ${baseName(entry.path)} at ${revLabel} in the app the system opens it with`
              }
              onClick={() => {
                setOpenNote(null);
                invoke<string>("file_open", { path: repo.path, commit, file: entry.path, checkout })
                  .then(() => setCopied(checkout ? "Opened in its app" : "A read-only copy opened in its app"))
                  .catch((e) => setOpenNote(String(e)));
              }}
            >
              Open
            </button>
          )}
          {reading && !repo.bare && (
            <button
              className="tool-icon fv-reveal"
              aria-label="Show in folder"
              title="Show in folder: the file selected in its folder, as the checkout has it on disk"
              onClick={() => {
                setOpenNote(null);
                invoke("file_reveal", { path: repo.path, file: entry.path }).catch((e) => setOpenNote(String(e)));
              }}
            >
              <span className="ft-folder-icon" />
            </button>
          )}
          <button className="diff-toggle" title={displayPath(entry.path)} onClick={() => copy(displayPath(entry.path), "Copied the path")}>
            Copy path
          </button>
        </div>
        {openNote && (
          <div className="fv-note warn">
            {openNote}{" "}
            <button className="link" onClick={() => setOpenNote(null)}>
              Close
            </button>
          </div>
        )}
        {props.stepNote && <div className="fv-note warn">{props.stepNote}</div>}
        {entry.kind === "link" && text && <div className="fv-note">A symbolic link: its content is the path it points to.</div>}
        {text && !pdf && !text.database && (text.leftOut > 0 || text.longLines > 0) && (
          <div className="fv-note warn">
            {text.leftOut > 0 && `The first ${size(text.size - text.leftOut)} of ${size(text.size)} are shown. `}
            {text.longLines > 0 && `${text.longLines.toLocaleString("en-US")} ${text.longLines === 1 ? "line is" : "lines are"} cut to 10,000 characters. `}
            <button className="link" onClick={() => setWhole(true)}>
              Show all
            </button>
          </div>
        )}
        {find.open && (
          <FindBar
            q={find.q}
            onQuery={(q) => setFind((f) => ({ ...f, q, at: 0 }))}
            count={countText(find.q, match, find.at, hitCount)}
            bad={!!match.error}
            total={hitCount}
            onStep={step}
            onClose={() => {
              setFind((f) => ({ ...f, open: false }));
              scroller.current?.focus();
            }}
            placeholder={table ? "Find in the table" : "Find in the file"}
            input={findBox}
          />
        )}
        {goTo !== null && (
          <div className="fv-bar">
            <label className="fv-goto">
              {table ? "Go to row" : "Go to line"}
              <input
                ref={goBox}
                value={goTo}
                inputMode="numeric"
                placeholder={`1–${table ? table.records.length : lines.length}`}
                autoFocus
                onChange={(e) => setGoTo(e.target.value.replace(/[^0-9]/g, ""))}
                onKeyDown={(e) => {
                  if (e.key === "Enter" && table) {
                    const n = Number(goTo);
                    if (n >= 1 && table.records.length > 0) setReveal({ row: Math.min(n, table.records.length) - 1, col: 0, seq: Date.now() });
                    setGoTo(null);
                  } else if (e.key === "Enter") {
                    const n = Number(goTo);
                    if (n >= 1 && lines.length > 0) {
                      const line = Math.min(n, lines.length);
                      setPick({ from: line, to: line });
                      scrollTo(line);
                    }
                    setGoTo(null);
                    scroller.current?.focus();
                  } else if (e.key === "Escape") {
                    e.stopPropagation();
                    setGoTo(null);
                    scroller.current?.focus();
                  }
                }}
              />
            </label>
          </div>
        )}
      </div>
      {body}
      {model && <BlameTipHost model={model} bind={hover} />}
      {menu?.kind === "lines" && pick && (
        <div className="context-menu line-menu" style={{ left: menuLeft(menu.x), top: menu.y }} onMouseDown={(e) => e.stopPropagation()}>
          {github && !ignored && (
            <button className="menu-item" title="A link to these lines of this commit on GitHub (it opens once the commit is pushed)" onClick={() => copy(githubLineLink(github, commit, entry.path, pick.from, pick.to), "Copied the link")}>
              Copy GitHub link to {range}
            </button>
          )}
          {!ignored && (
            <button
              className="menu-item"
              title={`The commits that changed ${range} of ${displayPath(entry.path)} as they are at ${commit.slice(0, 8)} (git log -L)`}
              onClick={() => {
                setMenu(null);
                props.onLineHistory(entry.path, commit, pick.from, pick.to);
              }}
            >
              History of {pick.from === pick.to ? "this line" : "these lines"}
            </button>
          )}
          <button className="menu-item" title={pathLine(entry.path, pick.from, pick.to)} onClick={() => copy(pathLine(entry.path, pick.from, pick.to), "Copied path:line")}>
            Copy path:line
          </button>
          <button className="menu-item" onClick={() => copy(pickedText(), pick.from === pick.to ? "Copied the line" : `Copied ${pick.to - pick.from + 1} lines`)}>
            {pick.from === pick.to ? "Copy line" : `Copy ${pick.to - pick.from + 1} lines`}
          </button>
        </div>
      )}
      {menu?.kind === "blame" && model && (
        <div className="context-menu line-menu" style={{ left: menuLeft(menu.x), top: menu.y }} onMouseDown={(e) => e.stopPropagation()}>
          <button
            className="menu-item"
            onClick={() => {
              setMenu(null);
              blamePick(menu.commit, false);
            }}
          >
            Show {model.commits[menu.commit].oid.slice(0, 8)} in the Log
          </button>
          <button
            className="menu-item"
            onClick={() => {
              setMenu(null);
              blamePick(menu.commit, true);
            }}
          >
            Open its diff of {baseName(model.commits[menu.commit].path)}
          </button>
          <button
            className="menu-item"
            title="The file as it was before this line's last change, at the same place, with blame (PyCharm's Annotate Previous Revision)"
            onClick={() => before(menu.commit, menu.line)}
          >
            Blame before this change
          </button>
          {menu.note && <div className="menu-note">{menu.note}</div>}
        </div>
      )}
    </div>
  );
}
