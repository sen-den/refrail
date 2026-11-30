import { useEffect, useMemo, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { detailDate, displayPath, isWindows } from "./format";
import type { CommitDetails, FileChange, Repo } from "./types";

// The details pane under the JetBrains log: the files the selection changes as a folder tree,
// then each selected commit's message in monospace, its hash, author and dates, and the
// branches that contain it.

/** Commits whose message the pane shows; the file tree covers up to 100. */
const SHOWN_COMMITS = 10;
/** Commits whose containing branches are looked up. */
const BRANCH_LOOKUPS = 3;
/** Above this many files, folders start collapsed. */
const EXPAND_UP_TO = 30;
const DELAY = 120;

type Props = { repo: Repo; oids: string[] };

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

/** Folds folders that only hold one folder into it: "src\shared\components". */
function compact(dir: Dir): Dir {
  for (const [name, child] of dir.dirs) dir.dirs.set(name, compact(child));
  if (dir.key !== "" && dir.files.length === 0 && dir.dirs.size === 1) {
    const only = [...dir.dirs.values()][0];
    return { ...only, name: `${dir.name}${isWindows ? "\\" : "/"}${only.name}` };
  }
  return dir;
}

const STATUS_TEXT: Record<FileChange["status"], string> = {
  A: "added",
  M: "modified",
  D: "deleted",
  R: "renamed",
  C: "copied",
  T: "type changed",
};

function fileName(path: string) {
  return path.slice(path.lastIndexOf("/") + 1);
}

export default function Details({ repo, oids }: Props) {
  const [files, setFiles] = useState<FileChange[] | null>(null);
  const [details, setDetails] = useState<CommitDetails[] | null>(null);
  const [branches, setBranches] = useState<Record<string, string[] | null>>({});
  const [error, setError] = useState<string | null>(null);
  const [closed, setClosed] = useState<Set<string>>(new Set());
  const [opened, setOpened] = useState<Set<string>>(new Set());

  const joined = oids.join(",");
  useEffect(() => {
    let cancelled = false;
    setError(null);
    setClosed(new Set());
    setOpened(new Set());
    if (oids.length === 0) {
      setFiles(null);
      setDetails(null);
      setBranches({});
      return;
    }
    // Wait for the selection to settle while the user walks the log with the keyboard.
    const timer = setTimeout(() => {
      const path = repo.path;
      invoke<FileChange[]>("commit_files", { path, oids })
        .then((f) => !cancelled && setFiles(f))
        .catch((e) => !cancelled && setError(String(e)));
      invoke<CommitDetails[]>("commit_details", { path, oids: oids.slice(0, SHOWN_COMMITS) })
        .then((d) => !cancelled && setDetails(d))
        .catch((e) => !cancelled && setError(String(e)));
      setBranches({});
      for (const oid of oids.slice(0, BRANCH_LOOKUPS)) {
        invoke<string[]>("commit_branches", { path, oid })
          .then((b) => !cancelled && setBranches((prev) => ({ ...prev, [oid]: b })))
          .catch(() => !cancelled && setBranches((prev) => ({ ...prev, [oid]: null })));
      }
    }, DELAY);
    return () => {
      cancelled = true;
      clearTimeout(timer);
    };
    // oids is compared by value through `joined`.
  }, [repo.path, joined]); // eslint-disable-line react-hooks/exhaustive-deps

  const root = useMemo(() => (files ? buildTree(files) : null), [files]);
  const expandAll = (files?.length ?? 0) <= EXPAND_UP_TO;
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
          <span className="bt-chevron">{isOpen(child.key) ? "⌄" : "›"}</span>
          <span className="ft-folder-icon" />
          <span className="ft-dir">{child.name}</span>
          <span className="ft-count">
            {child.count} {child.count === 1 ? "file" : "files"}
          </span>
        </li>,
      );
      if (isOpen(child.key)) out.push(...renderDir(child, depth + 1));
    }
    for (const f of [...dir.files].sort((a, b) => a.path.localeCompare(b.path))) {
      out.push(
        <li
          key={`f${f.path}`}
          className={`ft-row ft-file s-${f.status}`}
          style={{ paddingLeft: 4 + depth * 16 + 14 }}
          title={`${displayPath(f.path)} (${STATUS_TEXT[f.status]}${f.oldPath ? ` from ${displayPath(f.oldPath)}` : ""})`}
        >
          <span className="ft-file-icon" />
          {fileName(f.path)}
          {f.oldPath && fileName(f.oldPath) !== fileName(f.path) && <span className="ft-count">← {fileName(f.oldPath)}</span>}
        </li>,
      );
    }
    return out;
  };

  if (oids.length === 0) {
    return (
      <aside className="pane details">
        <p className="placeholder">Select a commit.</p>
      </aside>
    );
  }

  return (
    <aside className="pane details">
      <div className="details-files">
        {error && <p className="placeholder warn">{error}</p>}
        {root && (
          <ul className="ft">
            {files && files.length === 0 && <li className="placeholder">No changed files.</li>}
            {renderDir(root, 0)}
          </ul>
        )}
      </div>
      <div className="details-commits">
        {details?.map((d) => {
          const [subject, ...body] = d.message.split("\n");
          const list = branches[d.oid];
          const committedBy = d.committer !== d.author || d.committerEmail !== d.email ? ` by ${d.committer}` : "";
          return (
            <div key={d.oid} className="commit-detail">
              <pre className="message">
                <b>{subject}</b>
                {body.length > 0 && `\n${body.join("\n")}`}
              </pre>
              <div className="meta">
                <span className="hash" title={d.oid}>
                  {d.oid.slice(0, 8)}
                </span>{" "}
                {d.author} <span className="email">&lt;{d.email}&gt;</span> on {detailDate(d.authorTime)}
              </div>
              {(d.commitTime !== d.authorTime || committedBy) && (
                <div className="meta muted">
                  committed{committedBy} on {detailDate(d.commitTime)}
                </div>
              )}
              {d.parents.length > 1 && (
                <div className="meta muted">merge of {d.parents.map((p) => p.slice(0, 8)).join(", ")}</div>
              )}
              {d.oid in branches && (
                <div className="meta branches-line">
                  {list === null
                    ? "Could not read the branches."
                    : list && list.length > 0
                      ? `In ${list.length} ${list.length === 1 ? "branch" : "branches"}: ${list.join(", ")}`
                      : "In no branch"}
                </div>
              )}
            </div>
          );
        })}
        {details && oids.length > SHOWN_COMMITS && (
          <p className="placeholder">and {oids.length - SHOWN_COMMITS} more commits</p>
        )}
      </div>
    </aside>
  );
}
