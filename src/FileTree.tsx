import { useMemo, useState } from "react";
import { displayPath, isWindows } from "./format";
import type { FileChange, FileLines } from "./types";
import FileIcon from "./FileIcon";

// Changed files as a folder tree, as the JetBrains changes view shows them: folders that only
// hold one folder are folded into it ("src\shared\components"), each folder says how many files
// it holds, names are colored by status. Used by the details pane and the Diff tabs.

/** Above this many files, folders start collapsed. */
const EXPAND_UP_TO = 30;

type Dir = { key: string; name: string; dirs: Map<string, Dir>; files: FileChange[]; count: number };

function buildTree(files: FileChange[]): Dir {
  const root: Dir = { key: "", name: "", dirs: new Map(), files: [], count: 0 };
  for (const f of files) {
    const parts = f.path.split("/");
    let node = root;
    node.count++;
    for (const part of parts.slice(0, -1)) {
      let next = node.dirs.get(part);
      if (!next) {
        next = { key: `${node.key}/${part}`, name: part, dirs: new Map(), files: [], count: 0 };
        node.dirs.set(part, next);
      }
      node = next;
      node.count++;
    }
    node.files.push(f);
  }
  return compact(root);
}

/** Folds folders that only hold one folder into it. */
function compact(dir: Dir): Dir {
  for (const [name, child] of dir.dirs) dir.dirs.set(name, compact(child));
  if (dir.key !== "" && dir.files.length === 0 && dir.dirs.size === 1) {
    const only = [...dir.dirs.values()][0];
    return { ...only, name: `${dir.name}${isWindows ? "\\" : "/"}${only.name}` };
  }
  return dir;
}

export const STATUS_TEXT: Record<FileChange["status"], string> = {
  A: "added",
  M: "modified",
  D: "deleted",
  R: "renamed",
  C: "copied",
  T: "type changed",
  "?": "untracked",
};

export function fileName(path: string) {
  return path.slice(path.lastIndexOf("/") + 1);
}

/** Lines added and removed under each folder, by the folder's key ("/src/deep"). */
function folderLines(files: FileChange[], lines: FileLines): Map<string, [number, number]> {
  const sums = new Map<string, [number, number]>();
  for (const f of files) {
    const n = lines[f.path];
    if (!n) continue;
    let key = "";
    for (const part of f.path.split("/").slice(0, -1)) {
      key = `${key}/${part}`;
      const s = sums.get(key) ?? [0, 0];
      sums.set(key, [s[0] + n[0], s[1] + n[1]]);
    }
  }
  return sums;
}

const thousands = (n: number) => n.toLocaleString("en-US");

/**
 * "+12 −3" in green and red. `both` keeps a zero side ("+0 −3"), as the summary line does;
 * a row leaves it out.
 */
export function LineDelta({ n, both = false }: { n: [number, number]; both?: boolean }) {
  return (
    <span className="line-delta">
      {(both || n[0] > 0) && <span className={n[0] > 0 ? "lines-added" : "lines-none"}>+{thousands(n[0])}</span>}
      {(both || n[1] > 0) && <span className={n[1] > 0 ? "lines-removed" : "lines-none"}>−{thousands(n[1])}</span>}
    </span>
  );
}

/** The files in the order the tree shows them, folders first at each level. */
export function treeOrder(files: FileChange[]): FileChange[] {
  const out: FileChange[] = [];
  const walk = (dir: Dir) => {
    for (const child of [...dir.dirs.values()].sort((a, b) => a.name.localeCompare(b.name))) walk(child);
    out.push(...[...dir.files].sort((a, b) => a.path.localeCompare(b.path)));
  };
  walk(buildTree(files));
  return out;
}

type Props = {
  files: FileChange[];
  /** Path of the highlighted file. */
  selected?: string | null;
  onSelect?: (file: FileChange) => void;
  /** Double click (or Enter on the selected file): open its diff. */
  onOpen?: (file: FileChange) => void;
  /** A right-click on a file, at the pointer. */
  onMenu?: (file: FileChange, x: number, y: number) => void;
  /** Paths ticked "Viewed", dimmed; with `onViewed` each file has its box. */
  viewed?: Set<string> | null;
  onViewed?: (file: FileChange, on: boolean) => void;
  /** Review comments by path, from the pull request of a compared branch. */
  notes?: Map<string, number> | null;
  /** Lines added and removed by path: each file and folder then says how many. */
  lines?: FileLines | null;
};

export default function FileTree({ files, selected, onSelect, onOpen, onMenu, viewed = null, onViewed, notes = null, lines = null }: Props) {
  const [closed, setClosed] = useState<Set<string>>(new Set());
  const [opened, setOpened] = useState<Set<string>>(new Set());
  // The same paths read again (a worktree that changed, a branch that moved) keep the folders.
  const paths = files.map((f) => f.path).join("\n");
  const [shownFor, setShownFor] = useState(paths);
  if (shownFor !== paths) {
    // Another list: forget which folders were toggled.
    setShownFor(paths);
    setClosed(new Set());
    setOpened(new Set());
  }
  const root = useMemo(() => buildTree(files), [files]);
  const sums = useMemo(() => (lines ? folderLines(files, lines) : null), [files, lines]);
  const expandAll = files.length <= EXPAND_UP_TO;
  const isOpen = (key: string) => (expandAll ? !closed.has(key) : opened.has(key));
  const toggle = (key: string) => {
    const flip = (set: Set<string>) => {
      const next = new Set(set);
      if (next.has(key)) next.delete(key);
      else next.add(key);
      return next;
    };
    if (expandAll) setClosed(flip);
    else setOpened(flip);
  };

  const renderDir = (dir: Dir, depth: number): React.ReactNode[] => {
    const out: React.ReactNode[] = [];
    for (const child of [...dir.dirs.values()].sort((a, b) => a.name.localeCompare(b.name))) {
      out.push(
        <li key={`d${child.key}`} className="ft-row" style={{ paddingLeft: 4 + depth * 16 }} onClick={() => toggle(child.key)}>
          <span className={isOpen(child.key) ? "bt-chevron open" : "bt-chevron"}>›</span>
          <span className="ft-folder-icon" />
          <span className="ft-dir">{child.name}</span>
          <span className="ft-count">
            {child.count} {child.count === 1 ? "file" : "files"}
          </span>
          {sums?.get(child.key) && <LineDelta n={sums.get(child.key)!} />}
        </li>,
      );
      if (isOpen(child.key)) out.push(...renderDir(child, depth + 1));
    }
    for (const f of [...dir.files].sort((a, b) => a.path.localeCompare(b.path))) {
      const classes = ["ft-row", "ft-file", `s-${f.status}`];
      if (f.path === selected) classes.push("selected");
      const ticked = !!viewed?.has(f.path);
      if (ticked) classes.push("viewed");
      out.push(
        <li
          key={`f${f.path}`}
          className={classes.join(" ")}
          style={{ paddingLeft: 4 + depth * 16 + 14 }}
          title={`${displayPath(f.path)} (${STATUS_TEXT[f.status]}${f.oldPath ? ` from ${displayPath(f.oldPath)}` : ""})${onOpen ? "\nDouble-click: open the diff" : ""}`}
          onClick={() => onSelect?.(f)}
          onDoubleClick={() => onOpen?.(f)}
          onContextMenu={
            onMenu &&
            ((e) => {
              e.preventDefault();
              onMenu(f, e.clientX, e.clientY);
            })
          }
        >
          <FileIcon name={fileName(f.path)} />
          {fileName(f.path)}
          {f.oldPath && fileName(f.oldPath) !== fileName(f.path) && <span className="ft-count">← {fileName(f.oldPath)}</span>}
          {lines?.[f.path] && <LineDelta n={lines[f.path]!} />}
          {lines?.[f.path] === null && <span className="ft-count">binary</span>}
          {notes?.get(f.path) ? (
            <span className="ft-notes" title="Review comments on this file in the pull request">
              💬 {notes.get(f.path)}
            </span>
          ) : null}
          {onViewed && (
            <input
              type="checkbox"
              className="ft-viewed"
              checked={ticked}
              title={ticked ? "Viewed; untick to show it again" : "Viewed: dim this file and fold its diff until its content changes"}
              onClick={(e) => e.stopPropagation()}
              onChange={(e) => onViewed(f, e.target.checked)}
            />
          )}
        </li>,
      );
    }
    return out;
  };

  return (
    <ul className="ft">
      {files.length === 0 && <li className="placeholder">No changed files.</li>}
      {renderDir(root, 0)}
    </ul>
  );
}
