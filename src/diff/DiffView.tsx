import { useEffect, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import FileTree, { STATUS_TEXT, treeOrder } from "../FileTree";
import { displayPath } from "../format";
import type { DiffLine, DiffOptions, DiffSpec, FileChange, FileDiff, Hunk, Repo, Whitespace } from "../types";
import { changeCount, changeRuns, hunkWords } from "./blocks";
import SideBySide, { Marked, type SplitHandle } from "./SideBySide";
import type { Range } from "./words";

// A Diff tab: the files of the comparison as a tree on the left, the chosen file's diff on the
// right, unified or side by side as in PyCharm, with the changed words of each changed block
// marked. The viewer, its choice of the whole file or the changes, and whitespace are remembered.

export type DiffTab = {
  id: number;
  spec: DiffSpec;
  /** The file shown; null until the list arrives and picks the first. */
  file: FileChange | null;
  /** What is compared, for the header: a commit, "3 commits", "origin/dev...feature". */
  label: string;
};

type Props = {
  repo: Repo;
  tab: DiffTab;
  onFile: (file: FileChange) => void;
};

/** Lines drawn before "Show all"; a lockfile diff can have tens of thousands. */
const FIRST_LINES = 4000;

type Viewer = "unified" | "split";
const VIEWER_KEY = "diff.viewer";
const WHITESPACE_KEY = "diff.whitespace";
/** Per viewer: "1" to fold unchanged lines. The unified viewer folds them at first, the side-by-side one shows the whole file. */
const COLLAPSE_KEY = (v: Viewer) => `diff.collapse.${v}`;
const WHITESPACE: { value: Whitespace; label: string }[] = [
  { value: "keep", label: "Do not ignore" },
  { value: "ignore", label: "Ignore whitespace" },
  { value: "ignoreLines", label: "Ignore blank lines too" },
];

function readViewer(): Viewer {
  return localStorage.getItem(VIEWER_KEY) === "split" ? "split" : "unified";
}
function readCollapse(v: Viewer): boolean {
  const kept = localStorage.getItem(COLLAPSE_KEY(v));
  return kept === null ? v === "unified" : kept === "1";
}
function readWhitespace(): Whitespace {
  const kept = localStorage.getItem(WHITESPACE_KEY);
  return WHITESPACE.some((w) => w.value === kept) ? (kept as Whitespace) : "keep";
}

function Code({ line, words }: { line: DiffLine; words: Range[] | null }) {
  return (
    <span className="code">
      <Marked text={line.text} words={words} />
    </span>
  );
}

const KIND_CLASS: Record<DiffLine["kind"], string> = { " ": "ctx", "+": "add", "-": "del", "\\": "eof" };

function HunkView({ hunk }: { hunk: Hunk }) {
  const words = useMemo(() => hunkWords(hunk), [hunk]);
  // The first line of each change, for F7.
  const firsts = useMemo(() => new Set(changeRuns(hunk).map(([start]) => start)), [hunk]);
  return (
    <div className="dhunk">
      <div className="dhunk-head">{hunk.header}</div>
      {hunk.lines.map((line, i) => (
        <div key={i} className={`dl ${KIND_CLASS[line.kind]}`} data-change={firsts.has(i) ? "" : undefined}>
          <span className="ln">{line.old ?? ""}</span>
          <span className="ln">{line.new ?? ""}</span>
          <span className="sign">{line.kind === "\\" ? "" : line.kind}</span>
          {line.kind === "\\" ? <span className="code">{line.text.trim()}</span> : <Code line={line} words={words[i]} />}
        </div>
      ))}
    </div>
  );
}

/** Hunks cut to the first `limit` lines of the whole diff. */
function limitHunks(diff: FileDiff, limit: number): FileDiff {
  let left = limit;
  return {
    ...diff,
    sections: diff.sections.map((s) => ({
      ...s,
      patches: s.patches.map((p) => ({
        ...p,
        hunks: p.hunks
          .map((h) => {
            const lines = h.lines.slice(0, Math.max(0, left));
            left -= lines.length;
            return { ...h, lines };
          })
          .filter((h) => h.lines.length > 0),
      })),
    })),
  };
}

function lineCount(diff: FileDiff) {
  return diff.sections.reduce((n, s) => n + s.patches.reduce((m, p) => m + p.hunks.reduce((k, h) => k + h.lines.length, 0), 0), 0);
}

export default function DiffView({ repo, tab, onFile }: Props) {
  const [files, setFiles] = useState<FileChange[] | null>(null);
  const [diff, setDiff] = useState<FileDiff | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [showAll, setShowAll] = useState(false);
  const [viewer, setViewerState] = useState<Viewer>(readViewer);
  const [collapse, setCollapseState] = useState(() => ({ unified: readCollapse("unified"), split: readCollapse("split") }));
  const [whitespace, setWhitespaceState] = useState<Whitespace>(readWhitespace);
  const body = useRef<HTMLDivElement>(null);
  const split = useRef<SplitHandle>(null);
  const specJson = JSON.stringify(tab.spec);
  const options: DiffOptions = { whole: !collapse[viewer], whitespace };

  const setViewer = (v: Viewer) => {
    localStorage.setItem(VIEWER_KEY, v);
    setViewerState(v);
  };
  const setCollapse = (on: boolean) => {
    localStorage.setItem(COLLAPSE_KEY(viewer), on ? "1" : "0");
    setCollapseState((c) => ({ ...c, [viewer]: on }));
  };
  const setWhitespace = (w: Whitespace) => {
    localStorage.setItem(WHITESPACE_KEY, w);
    setWhitespaceState(w);
  };

  useEffect(() => {
    let cancelled = false;
    setFiles(null);
    invoke<FileChange[]>("diff_files", { path: repo.path, spec: tab.spec })
      .then((f) => !cancelled && setFiles(f))
      .catch((e) => !cancelled && setError(String(e)));
    return () => {
      cancelled = true;
    };
    // The spec is compared by value.
  }, [repo.path, specJson]); // eslint-disable-line react-hooks/exhaustive-deps

  const ordered = useMemo(() => (files ? treeOrder(files) : []), [files]);

  // A comparison opened without a file shows its first one.
  useEffect(() => {
    if (!tab.file && ordered.length > 0) onFile(ordered[0]);
  }, [tab.file, ordered, onFile]);

  const file = tab.file;
  useEffect(() => {
    if (!file) return;
    let cancelled = false;
    setDiff(null);
    setError(null);
    setShowAll(false);
    invoke<FileDiff>("diff_file", { path: repo.path, spec: tab.spec, file: file.path, oldPath: file.oldPath, options })
      .then((d) => {
        if (cancelled) return;
        setDiff(d);
        body.current?.scrollTo(0, 0);
      })
      .catch((e) => !cancelled && setError(String(e)));
    return () => {
      cancelled = true;
    };
  }, [repo.path, specJson, file?.path, file?.oldPath, options.whole, options.whitespace]); // eslint-disable-line react-hooks/exhaustive-deps

  const index = file ? ordered.findIndex((f) => f.path === file.path) : -1;
  const step = (by: number) => {
    const next = ordered[index + by];
    if (next) onFile(next);
  };

  const changes = useMemo(() => (diff ? changeCount(diff) : 0), [diff]);
  /** Scrolls to the next or previous change, as F7 and Shift+F7 do in the IDE. */
  const stepChange = (by: 1 | -1) => {
    if (viewer === "split") return split.current?.step(by);
    const box = body.current;
    if (!box) return;
    const third = box.clientHeight / 3;
    const top = box.getBoundingClientRect().top;
    const here = box.scrollTop + third;
    const tops = [...box.querySelectorAll<HTMLElement>("[data-change]")].map((el) => el.getBoundingClientRect().top - top + box.scrollTop);
    const target = by > 0 ? tops.find((t) => t > here + 1) : [...tops].reverse().find((t) => t < here - 1);
    if (target !== undefined) box.scrollTop = target - third;
  };

  const total = diff ? lineCount(diff) : 0;
  const shown = diff && !showAll && total > FIRST_LINES ? limitHunks(diff, FIRST_LINES) : diff;
  const titles = sideTitles(tab, file, diff);

  return (
    <div
      className="diff-tab"
      onKeyDown={(e) => {
        // Alt+Up/Down walk the files, as the IDE's "previous/next file" do; F7 the changes.
        if (e.altKey && (e.key === "ArrowDown" || e.key === "ArrowUp")) {
          e.preventDefault();
          step(e.key === "ArrowDown" ? 1 : -1);
        } else if (e.key === "F7") {
          e.preventDefault();
          stepChange(e.shiftKey ? -1 : 1);
        }
      }}
    >
      <div className="diff-files">
        <div className="diff-files-head">{files ? `${files.length} ${files.length === 1 ? "file" : "files"}` : "Reading…"}</div>
        {files && <FileTree files={files} selected={file?.path} onSelect={onFile} />}
      </div>
      <div className="diff-main">
        <div className="diff-head">
          <div className="diff-title">
            {file ? (
              <>
                <span className={`s-${file.status} diff-path`}>{displayPath(file.path)}</span>
                <span className="diff-status">
                  {STATUS_TEXT[file.status]}
                  {file.oldPath && ` from ${displayPath(file.oldPath)}`}
                </span>
              </>
            ) : (
              <span className="diff-status">No file</span>
            )}
            <span className="toolbar-gap" />
            {diff && (
              <span className="diff-changes">
                <button className="tool-icon" title="Previous change (Shift+F7)" disabled={changes === 0} onClick={() => stepChange(-1)}>
                  ‹
                </button>
                {changes === 0 ? "No changes" : `${changes.toLocaleString("en-US")} ${changes === 1 ? "change" : "changes"}`}
                <button className="tool-icon" title="Next change (F7)" disabled={changes === 0} onClick={() => stepChange(1)}>
                  ›
                </button>
              </span>
            )}
            <button className="tool-icon" title="Previous file (Alt+Up)" disabled={index <= 0} onClick={() => step(-1)}>
              ↑
            </button>
            <button
              className="tool-icon"
              title="Next file (Alt+Down)"
              disabled={index < 0 || index >= ordered.length - 1}
              onClick={() => step(1)}
            >
              ↓
            </button>
          </div>
          <div className="diff-tools">
            <div className="diff-label">
              {tab.label}
              {diff && !diff.combined && " · each commit's own change to this file, oldest first (the selection has gaps)"}
            </div>
            <span className="toolbar-gap" />
            <select className="diff-select" value={whitespace} title="Whitespace" onChange={(e) => setWhitespace(e.target.value as Whitespace)}>
              {WHITESPACE.map((w) => (
                <option key={w.value} value={w.value}>
                  {w.label}
                </option>
              ))}
            </select>
            <button
              className={collapse[viewer] ? "diff-toggle on" : "diff-toggle"}
              title={collapse[viewer] ? "Unchanged lines are folded; click to show the whole file" : "The whole file is shown; click to fold unchanged lines"}
              aria-pressed={collapse[viewer]}
              onClick={() => setCollapse(!collapse[viewer])}
            >
              Collapse unchanged
            </button>
            <div className="segmented small" role="group" aria-label="Viewer">
              <button className={viewer === "unified" ? "on" : ""} onClick={() => setViewer("unified")}>
                Unified
              </button>
              <button className={viewer === "split" ? "on" : ""} onClick={() => setViewer("split")}>
                Side-by-side
              </button>
            </div>
          </div>
        </div>
        {viewer === "split" ? (
          <div className="diff-body split">
            {error && <p className="placeholder warn">{error}</p>}
            {!error && file && !diff && <p className="placeholder">Reading the diff…</p>}
            {diff && diff.sections.every((s) => s.patches.length === 0) && <p className="placeholder">No changes to this file here.</p>}
            {diff && diff.sections.some((s) => s.patches.length > 0) && (
              <SideBySide ref={split} diff={diff} titles={titles} onExpand={() => setCollapse(false)} />
            )}
            {diff?.truncated && <p className="placeholder warn">The diff is longer than 50,000 lines; the rest is not shown.</p>}
          </div>
        ) : (
        <div className="diff-body" ref={body} tabIndex={0}>
          {error && <p className="placeholder warn">{error}</p>}
          {!error && file && !diff && <p className="placeholder">Reading the diff…</p>}
          {shown?.sections.map((section, s) => (
            <div key={s} className="dsec">
              {section.oid && (
                <div className="dsec-head" title={section.oid}>
                  <span className="hash">{section.oid.slice(0, 8)}</span> {section.subject}
                </div>
              )}
              {section.patches.map((patch, p) => (
                <div key={p} className="dpatch">
                  {(section.patches.length > 1 || patch.notes.length > 0) && (
                    <div className="dpatch-head">
                      {patch.oldPath && patch.newPath && patch.oldPath !== patch.newPath
                        ? `${displayPath(patch.oldPath)} → ${displayPath(patch.newPath)}`
                        : displayPath(patch.newPath ?? patch.oldPath ?? "")}
                      {patch.notes.length > 0 && <span className="dpatch-notes">{patch.notes.join(" · ")}</span>}
                    </div>
                  )}
                  {patch.binary && <p className="placeholder">Binary file; no text diff.</p>}
                  {!patch.binary && patch.hunks.length === 0 && <p className="placeholder">No changes to the content.</p>}
                  {patch.hunks.map((hunk, h) => (
                    <HunkView key={h} hunk={hunk} />
                  ))}
                </div>
              ))}
            </div>
          ))}
          {diff && diff.sections.every((s) => s.patches.length === 0) && (
            <p className="placeholder">No changes to this file here.</p>
          )}
          {shown !== diff && (
            <button className="apply show-all" onClick={() => setShowAll(true)}>
              Show all {total.toLocaleString()} lines
            </button>
          )}
          {diff?.truncated && <p className="placeholder warn">The diff is longer than 50,000 lines; the rest is not shown.</p>}
        </div>
        )}
      </div>
    </div>
  );
}

/** Short names of a ref: "origin/dev" for refs/remotes/origin/dev. */
function shortRef(name: string): string {
  return name.replace(/^refs\/(heads|remotes|tags)\//, "");
}

/** What each side of the side-by-side viewer shows, as PyCharm heads them: a revision and the path. */
function sideTitles(tab: DiffTab, file: FileChange | null, diff: FileDiff | null): [string, string] {
  const newPath = file ? displayPath(file.path) : "";
  const oldPath = file ? displayPath(file.oldPath ?? file.path) : "";
  const spec = tab.spec;
  let before = "Before";
  let after = "After";
  if (spec.kind === "compare") {
    before = `${shortRef(spec.base)}, where ${shortRef(spec.head)} left it`;
    after = shortRef(spec.head);
  } else if (!diff || diff.combined) {
    // Commits are newest first; a chain is diffed from the oldest one's parent.
    before = `${spec.oids[spec.oids.length - 1].slice(0, 8)}^`;
    after = spec.oids[0].slice(0, 8);
  }
  return [`${before}  ${oldPath}`, `${after}  ${newPath}`];
}
