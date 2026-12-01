import { useEffect, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import FileTree, { STATUS_TEXT, treeOrder } from "../FileTree";
import { displayPath } from "../format";
import type { DiffLine, DiffSpec, FileChange, FileDiff, Hunk, Repo } from "../types";

// A Diff tab: the files of the comparison as a tree on the left, the chosen file's unified
// diff on the right, with old and new line numbers and the changed part of each edited line
// marked, as the JetBrains diff marks it.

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

/** The differing middle of two lines: [prefix length, suffix length]. */
function changedMiddle(a: string, b: string): [number, number] {
  let pre = 0;
  while (pre < a.length && pre < b.length && a[pre] === b[pre]) pre++;
  let post = 0;
  while (post < a.length - pre && post < b.length - pre && a[a.length - 1 - post] === b[b.length - 1 - post]) post++;
  return [pre, post];
}

/**
 * For each line of a hunk, the [start, end) of its changed part when it is one of a pair: a run
 * of removed lines followed by as many added lines pairs them up in order.
 */
function marks(hunk: Hunk): ([number, number] | null)[] {
  const out: ([number, number] | null)[] = hunk.lines.map(() => null);
  const lines = hunk.lines;
  let i = 0;
  while (i < lines.length) {
    if (lines[i].kind !== "-") {
      i++;
      continue;
    }
    const delStart = i;
    while (i < lines.length && lines[i].kind === "-") i++;
    const addStart = i;
    while (i < lines.length && lines[i].kind === "+") i++;
    const pairs = Math.min(addStart - delStart, i - addStart);
    for (let k = 0; k < pairs; k++) {
      const del = lines[delStart + k].text;
      const add = lines[addStart + k].text;
      const [pre, post] = changedMiddle(del, add);
      // A line rewritten almost entirely is shown as a plain removal and addition.
      if (pre + post < Math.min(del.length, add.length) * 0.2 && pre + post < 4) continue;
      out[delStart + k] = [pre, del.length - post];
      out[addStart + k] = [pre, add.length - post];
    }
  }
  return out;
}

function Code({ line, mark }: { line: DiffLine; mark: [number, number] | null }) {
  if (!mark || mark[0] >= mark[1]) return <span className="code">{line.text}</span>;
  return (
    <span className="code">
      {line.text.slice(0, mark[0])}
      <span className="chg">{line.text.slice(mark[0], mark[1])}</span>
      {line.text.slice(mark[1])}
    </span>
  );
}

const KIND_CLASS: Record<DiffLine["kind"], string> = { " ": "ctx", "+": "add", "-": "del", "\\": "eof" };

function HunkView({ hunk }: { hunk: Hunk }) {
  const lineMarks = useMemo(() => marks(hunk), [hunk]);
  return (
    <div className="dhunk">
      <div className="dhunk-head">{hunk.header}</div>
      {hunk.lines.map((line, i) => (
        <div key={i} className={`dl ${KIND_CLASS[line.kind]}`}>
          <span className="ln">{line.old ?? ""}</span>
          <span className="ln">{line.new ?? ""}</span>
          <span className="sign">{line.kind === "\\" ? "" : line.kind}</span>
          {line.kind === "\\" ? <span className="code">{line.text.trim()}</span> : <Code line={line} mark={lineMarks[i]} />}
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
  const body = useRef<HTMLDivElement>(null);
  const specJson = JSON.stringify(tab.spec);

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
    invoke<FileDiff>("diff_file", { path: repo.path, spec: tab.spec, file: file.path, oldPath: file.oldPath })
      .then((d) => {
        if (cancelled) return;
        setDiff(d);
        body.current?.scrollTo(0, 0);
      })
      .catch((e) => !cancelled && setError(String(e)));
    return () => {
      cancelled = true;
    };
  }, [repo.path, specJson, file?.path, file?.oldPath]); // eslint-disable-line react-hooks/exhaustive-deps

  const index = file ? ordered.findIndex((f) => f.path === file.path) : -1;
  const step = (by: number) => {
    const next = ordered[index + by];
    if (next) onFile(next);
  };

  const total = diff ? lineCount(diff) : 0;
  const shown = diff && !showAll && total > FIRST_LINES ? limitHunks(diff, FIRST_LINES) : diff;

  return (
    <div
      className="diff-tab"
      onKeyDown={(e) => {
        // Alt+Up/Down walk the files, as the IDE's "previous/next file" do.
        if (e.altKey && (e.key === "ArrowDown" || e.key === "ArrowUp")) {
          e.preventDefault();
          step(e.key === "ArrowDown" ? 1 : -1);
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
          <div className="diff-label">
            {tab.label}
            {diff && !diff.combined && " · each commit's own change to this file, oldest first (the selection has gaps)"}
          </div>
        </div>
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
      </div>
    </div>
  );
}
