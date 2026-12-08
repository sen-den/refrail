import { useEffect, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { rank, SHOWN, type GoItem, type Ranked } from "./match";
import type { CommitDetails } from "../types";

// "Go to anything" (Ctrl+K): repos and projects, the open repo's branches, tags and HEAD's
// files, and a commit by the start of its id, found as you type. Typed after ">" (or opened by
// Ctrl+Shift+P), the box is the command palette: refrail's commands, found the same way.

const RECENT_KEY = "goto.recent";
const RECENT_KEPT = 20;

function loadRecent(): string[] {
  try {
    const saved: unknown = JSON.parse(localStorage.getItem(RECENT_KEY) ?? "[]");
    return Array.isArray(saved) ? saved.filter((k): k is string => typeof k === "string") : [];
  } catch {
    return [];
  }
}

function remember(key: string) {
  localStorage.setItem(RECENT_KEY, JSON.stringify([key, ...loadRecent().filter((k) => k !== key)].slice(0, RECENT_KEPT)));
}

type RepoFiles = { head: string | null; files: string[]; cut: boolean };

/** A typed commit id, looked up in the open repo. */
type Typed = { id: string; item: GoItem | null; problem: string | null };

const KIND: Record<GoItem["kind"], string> = {
  repo: "repo",
  project: "project",
  branch: "branch",
  remote: "remote",
  tag: "tag",
  file: "file",
  commit: "commit",
  command: "command",
  bookmark: "bookmark",
};

type Props = {
  /** Repos, projects, and the open repo's branches and tags. */
  items: GoItem[];
  /** The palette's commands, found after ">". */
  commands: GoItem[];
  /** What the box opens with: ">" for the palette. */
  start?: string;
  /** The open repo, whose files and commits the box finds too. */
  repo: { id: string; name: string; path: string } | null;
  onFile: (path: string, head: string) => void;
  onCommit: (oid: string, name: string) => void;
  /** Closed: `picked` when an entry was opened, otherwise dismissed. */
  onClose: (picked: boolean) => void;
};

export default function GoTo({ items, commands, start, repo, onFile, onCommit, onClose }: Props) {
  const [query, setQuery] = useState(start ?? "");
  const [active, setActive] = useState(0);
  const [recent] = useState(loadRecent);
  const [files, setFiles] = useState<RepoFiles | null>(null);
  const [filesProblem, setFilesProblem] = useState<string | null>(null);
  const [typed, setTyped] = useState<Typed | null>(null);
  const input = useRef<HTMLInputElement>(null);
  const list = useRef<HTMLDivElement>(null);
  // The latest callbacks, so the file entries are built once per file list.
  const actions = useRef({ onFile, onCommit });
  actions.current = { onFile, onCommit };

  useEffect(() => input.current?.focus(), []);

  const repoPath = repo?.path ?? null;
  useEffect(() => {
    if (!repoPath) return;
    let cancelled = false;
    invoke<RepoFiles>("repo_files", { path: repoPath })
      .then((f) => !cancelled && setFiles(f))
      .catch((e) => !cancelled && setFilesProblem(String(e)));
    return () => {
      cancelled = true;
    };
  }, [repoPath]);

  const repoId = repo?.id ?? "";
  const fileItems: GoItem[] = useMemo(() => {
    const head = files?.head;
    if (!files || !head) return [];
    return files.files.map((path) => ({
      key: `file:${repoId}:${path}`,
      kind: "file",
      label: path,
      run: () => actions.current.onFile(path, head),
    }));
  }, [files, repoId]);

  const palette = query.startsWith(">");
  const all = useMemo(() => (palette ? commands : [...items, ...fileItems]), [palette, commands, items, fileItems]);
  const { shown, total } = useMemo(() => rank(all, palette ? query.slice(1) : query, recent), [all, palette, query, recent]);

  // A commit id: at least 4 of its characters, asked of the repo once typing rests.
  const q = query.trim().toLowerCase();
  const hex = repoPath && !palette && /^[0-9a-f]{4,64}$/.test(q) ? q : null;
  useEffect(() => {
    if (!hex || !repoPath) return;
    let cancelled = false;
    const timer = window.setTimeout(() => {
      invoke<CommitDetails[]>("commit_details", { path: repoPath, oids: [hex] })
        .then(([c]) => {
          if (cancelled) return;
          if (!c) {
            setTyped({ id: hex, item: null, problem: null });
            return;
          }
          const subject = c.message.split("\n")[0];
          const name = c.oid.slice(0, 8);
          setTyped({
            id: hex,
            problem: null,
            item: {
              key: `commit:${repoId}:${c.oid}`,
              kind: "commit",
              label: `${name} ${subject}`,
              detail: `${c.author}, ${new Date(c.authorTime * 1000).toLocaleDateString()}`,
              run: () => actions.current.onCommit(c.oid, name),
            },
          });
        })
        .catch((e) => {
          if (cancelled) return;
          // git says "short object ID 4008 is ambiguous"; "ambiguous argument" is an unknown one.
          const text = String(e);
          setTyped({
            id: hex,
            item: null,
            problem: text.includes("is ambiguous") ? `More than one object's id starts with ${hex}; type more of it.` : null,
          });
        });
    }, 80);
    return () => {
      cancelled = true;
      window.clearTimeout(timer);
    };
  }, [hex, repoPath, repoId]);

  const commit = typed && typed.id === hex ? typed : null;
  const rows: Ranked[] = useMemo(() => {
    if (!commit?.item) return shown;
    const at = Array.from({ length: Math.min(commit.id.length, 8) }, (_, i) => i);
    return [{ item: commit.item, at }, ...shown.filter((r) => r.item.key !== commit.item!.key)].slice(0, SHOWN);
  }, [commit, shown]);

  useEffect(() => setActive(0), [query]);
  useEffect(() => {
    list.current?.querySelector(".goto-row.active")?.scrollIntoView({ block: "nearest" });
  }, [active]);

  const pick = (r: Ranked | undefined) => {
    if (!r) return;
    remember(r.item.key);
    onClose(true);
    r.item.run();
  };

  const move = (by: number) => setActive((a) => Math.max(0, Math.min(rows.length - 1, a + by)));
  const scope = repo ? `${repo.name}'s branches, tags, files and commits` : "a repo's branches, tags and files, once one is open";

  return (
    <div className="modal-backdrop goto-backdrop" onMouseDown={() => onClose(false)}>
      <div className="modal goto" role="dialog" aria-label={palette ? "Commands" : "Go to anything"} onMouseDown={(e) => e.stopPropagation()}>
        <div className="search-box goto-search">
          <span className="search-icon">⌕</span>
          <input
            ref={input}
            value={query}
            placeholder={`Repos, projects, and ${scope}; > for commands`}
            spellCheck={false}
            onChange={(e) => setQuery(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "ArrowDown" || e.key === "ArrowUp") {
                e.preventDefault();
                move(e.key === "ArrowDown" ? 1 : -1);
              } else if (e.key === "PageDown" || e.key === "PageUp") {
                e.preventDefault();
                move(e.key === "PageDown" ? 10 : -10);
              } else if (e.key === "Enter") {
                e.preventDefault();
                pick(rows[active]);
              } else if (e.key === "Escape") {
                e.preventDefault();
                e.stopPropagation();
                onClose(false);
              } else if (e.key === "Tab") {
                e.preventDefault();
              }
            }}
          />
        </div>
        <div className="goto-list" ref={list}>
          {rows.map((r, i) => (
            <button
              key={r.item.key}
              className={i === active ? "goto-row active" : "goto-row"}
              title={r.item.detail ? `${r.item.label}\n${r.item.detail}` : r.item.label}
              onMouseMove={() => i !== active && setActive(i)}
              onClick={() => pick(r)}
            >
              {!palette && <span className="goto-kind">{KIND[r.item.kind]}</span>}
              <span className={r.item.kind === "commit" ? "goto-label hash" : "goto-label"}>
                <Marked text={r.item.label} at={r.at} />
              </span>
              {r.item.detail && <span className={palette ? "goto-detail goto-keys" : "goto-detail"}>{r.item.detail}</span>}
            </button>
          ))}
          {rows.length === 0 && (
            <p className="goto-empty muted">
              {palette
                ? `No command matches “${query.slice(1).trim()}”.`
                : (commit?.problem ?? (hex && commit && !commit.item ? `No commit's id starts with ${hex}, and nothing else matches.` : `Nothing matches “${query.trim()}”.`))}
            </p>
          )}
        </div>
        <footer className="goto-foot muted">
          <span>{palette ? "↑↓ to move, Enter to run, Esc to close; without > it goes to things" : "↑↓ to move, Enter to open, Esc to close"}</span>
          <span className="toolbar-gap" />
          {!palette && repo && !files && !filesProblem && <span>Reading {repo.name}'s files…</span>}
          {!palette && filesProblem && <span title={filesProblem}>{repo?.name}'s files could not be read.</span>}
          {!palette && files?.cut && <span>The first {files.files.length.toLocaleString()} files only.</span>}
          {total > SHOWN && <span>{SHOWN} of {total.toLocaleString()}; type more to narrow them.</span>}
        </footer>
      </div>
    </div>
  );
}

/** The label with the matched letters marked. */
function Marked({ text, at }: { text: string; at: number[] }) {
  if (at.length === 0) return <>{text}</>;
  const marked = new Set(at);
  const parts: { text: string; mark: boolean }[] = [];
  for (let i = 0; i < text.length; i++) {
    const mark = marked.has(i);
    const last = parts[parts.length - 1];
    if (last && last.mark === mark) last.text += text[i];
    else parts.push({ text: text[i], mark });
  }
  return (
    <>
      {parts.map((p, i) => (p.mark ? <mark key={i}>{p.text}</mark> : <span key={i}>{p.text}</span>))}
    </>
  );
}
