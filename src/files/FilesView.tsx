import { useCallback, useEffect, useMemo, useRef, useState, type KeyboardEvent as KeyEvent, type MouseEvent as ReactMouseEvent, type ReactNode } from "react";
import { createPortal } from "react-dom";
import { invoke } from "@tauri-apps/api/core";
import FileIcon from "../FileIcon";
import { displayPath, isWindows } from "../format";
import type { BlameCommit, BlamePrevious, FileHistory, GithubRepo, IgnoredFiles, Refs, Repo, RepoTree, TreeEntry } from "../types";
import FileViewer from "./FileViewer";
import FindInFiles, { type GrepOpen } from "./FindInFiles";
import { useCommands } from "../commands";
import type { FindQuery } from "../find";
import { ancestors, baseName, buildTree, matching, rowsOf, size, type Row } from "./tree";

// The Files tab: a revision's folders and files, apart from any selection in the Log, and each
// file read only, with its blame. The revision, the open folders, the file and where it was
// scrolled are remembered per repo. Beside the checked-out revision, the files git ignores in
// the checkout show too, in their own color, read from disk: a folder ignored whole is read when
// it is opened, and all are read again when the tab shows again or the refs move.

const ROW = 21;
const OVERSCAN = 10;
/** Commits opened from elsewhere that the picker keeps offering. */
const KEPT_COMMITS = 8;
const BLAME_KEY = "diff.blame";
/** "0" hides the files git ignores; shown otherwise. */
export const IGNORED_KEY = "files.ignored";
const NO_DIRS = new Set<string>();

/** An ignored folder read from disk, with the listing it was read for. */
type DirRead = IgnoredFiles & { stamp: number; error?: string };

/** A file to show, from a way in: at a revision (null: the checked-out branch), at a line. */
export type FilesRequest = { rev: string | null; path: string; line: number; seq: number };

type Saved = {
  /** A ref's full name or a commit id; null follows the checked-out branch. */
  rev: string | null;
  open: string[];
  file: string | null;
  line: number;
  commits: string[];
};

const savedKey = (id: string) => `files.${id}`;

function load(id: string): Saved {
  try {
    const s = JSON.parse(localStorage.getItem(savedKey(id)) ?? "null") as Partial<Saved> | null;
    if (s)
      return {
        rev: typeof s.rev === "string" ? s.rev : null,
        open: Array.isArray(s.open) ? s.open.filter((x) => typeof x === "string") : [],
        file: typeof s.file === "string" ? s.file : null,
        line: typeof s.line === "number" ? s.line : 1,
        commits: Array.isArray(s.commits) ? s.commits.filter((x) => typeof x === "string") : [],
      };
  } catch {
    // A broken entry starts over.
  }
  return { rev: null, open: [], file: null, line: 1, commits: [] };
}

const isCommit = (rev: string) => /^[0-9a-f]{40,64}$/i.test(rev);

type Props = {
  repo: Repo;
  refs: Refs | null;
  /** Bumped when the repo's refs move: a branch shown is read again. */
  version: number;
  /** The tab shows: its keys are on. */
  active: boolean;
  request: FilesRequest | null;
  onRequestDone: (seq: number) => void;
  github: GithubRepo | null;
  onJump: (oid: string, name: string) => void;
  onOpenCommit: (commit: BlameCommit) => void;
  onHistory: (path: string, rev: string) => void;
  onLineHistory: (path: string, rev: string, from: number, to: number) => void;
  onShowPath: (path: string) => void;
  /** "Compare with…": every difference from `from` to `to`, opened at the file. */
  onCompare: (from: string, to: string, path: string) => void;
};

export default function FilesView({ repo, refs, version, active, request, onRequestDone, github, onJump, onOpenCommit, onHistory, onLineHistory, onShowPath, onCompare }: Props) {
  const [saved] = useState(() => load(repo.id));
  const [rev, setRev] = useState<string | null>(saved.rev);
  const [commits, setCommits] = useState<string[]>(saved.commits);
  const [open, setOpen] = useState<Set<string>>(() => new Set(saved.open));
  const [file, setFile] = useState<string | null>(saved.file);
  const topLine = useRef(saved.line);
  const [target, setTarget] = useState<{ line: number; seq: number } | null>(null);
  const [tree, setTree] = useState<RepoTree | null>(null);
  const [treeError, setTreeError] = useState<string | null>(null);
  const [query, setQuery] = useState("");
  const [cursor, setCursor] = useState<string | null>(saved.file);
  const [view, setView] = useState({ top: 0, height: 0 });
  const [blameOn, setBlameOnState] = useState(() => localStorage.getItem(BLAME_KEY) === "1");
  const [showIgnored, setShowIgnoredState] = useState(() => localStorage.getItem(IGNORED_KEY) !== "0");
  /** What git ignores in the checkout, and each ignored folder read since. */
  const [ignored, setIgnored] = useState<IgnoredFiles | null>(null);
  const [ignoredError, setIgnoredError] = useState<string | null>(null);
  const [ignoredDirs, setIgnoredDirs] = useState<Map<string, DirRead>>(() => new Map());
  /** Bumped each time the listing is read: open ignored folders and the open ignored file are read again. */
  const [ignoredStamp, setIgnoredStamp] = useState(0);
  const dirsReading = useRef(new Set<string>());
  const filterBox = useRef<HTMLInputElement>(null);
  /** Find in files: open while set, with what it started from; the last search is kept for the next. */
  const [grep, setGrep] = useState<(FindQuery & { paths: string }) | null>(null);
  const lastGrep = useRef<FindQuery & { paths: string }>({ query: "", matchCase: false, regex: false, wholeWord: false, paths: "" });
  const grepBox = useRef<HTMLInputElement>(null);
  /** The viewer's find, set by a line opened from find in files. */
  const [findSeed, setFindSeed] = useState<{ q: FindQuery; line: number; seq: number } | null>(null);
  const list = useRef<HTMLDivElement>(null);
  /** The tree's right-click menu, on a file or a folder. */
  const [menu, setMenu] = useState<{ x: number; y: number; path: string; folder: boolean } | null>(null);
  /** "Copied …" beside the count, for a moment. */
  const [copied, setCopied] = useState<string | null>(null);

  const setBlameOn = (on: boolean) => {
    localStorage.setItem(BLAME_KEY, on ? "1" : "0");
    setBlameOnState(on);
  };
  const setShowIgnored = (on: boolean) => {
    localStorage.setItem(IGNORED_KEY, on ? "1" : "0");
    setShowIgnoredState(on);
  };

  const head = refs?.refs.find((r) => r.current) ?? null;
  const shown = rev ?? head?.full ?? "HEAD";
  const revLabel = rev === null ? (head?.name ?? "HEAD") : isCommit(rev) ? rev.slice(0, 8) : (refs?.refs.find((r) => r.full === rev)?.name ?? rev.replace(/^refs\/(heads|remotes|tags)\//, ""));

  // What is remembered, a moment after it changes.
  const save = useCallback(() => {
    const s: Saved = { rev, open: [...open], file, line: topLine.current, commits };
    localStorage.setItem(savedKey(repo.id), JSON.stringify(s));
  }, [repo.id, rev, open, file, commits]);
  const saveTimer = useRef(0);
  const saveSoon = useCallback(() => {
    clearTimeout(saveTimer.current);
    saveTimer.current = window.setTimeout(save, 300);
  }, [save]);
  useEffect(saveSoon, [saveSoon]);
  useEffect(() => () => clearTimeout(saveTimer.current), []);

  // The tree of the revision: read again when refs move; the same tree keeps its rows.
  useEffect(() => {
    let cancelled = false;
    invoke<RepoTree>("repo_tree", { path: repo.path, rev: shown })
      .then((t) => {
        if (cancelled) return;
        setTreeError(null);
        setTree((prev) => (prev && prev.tree === t.tree && prev.commit === t.commit ? prev : t));
      })
      .catch((e) => {
        if (cancelled) return;
        setTree(null);
        setTreeError(String(e));
      });
    return () => {
      cancelled = true;
    };
  }, [repo.path, shown, version]);

  // What git ignores lives in the checkout only, so it shows beside the checked-out revision.
  const withIgnored = rev === null && showIgnored;
  useEffect(() => {
    if (!withIgnored || !active) return;
    let cancelled = false;
    invoke<IgnoredFiles>("ignored_files", { path: repo.path })
      .then((l) => {
        if (cancelled) return;
        setIgnoredError(null);
        setIgnored({ ...l, entries: l.entries.map((e) => ({ ...e, ignored: true })) });
        setIgnoredStamp((s) => s + 1);
      })
      .catch((e) => {
        if (cancelled) return;
        setIgnored(null);
        setIgnoredError(String(e));
      });
    return () => {
      cancelled = true;
    };
  }, [repo.path, withIgnored, active, version]);

  // The ignored entries shown: the listing, then each folder read whose own folder is shown (a
  // folder gone from the listing takes what was read in it along).
  const shownIgnored = useMemo(() => {
    if (!withIgnored || !ignored || !tree) return null;
    const seen = new Set(tree.entries.map((e) => e.path));
    const entries: TreeEntry[] = [];
    const dirs = new Set<string>();
    const add = (list: TreeEntry[]) => {
      for (const e of list) {
        if (seen.has(e.path)) continue;
        seen.add(e.path);
        entries.push(e);
        if (e.kind === "dir") dirs.add(e.path);
      }
    };
    add(ignored.entries);
    for (const [path, read] of [...ignoredDirs].sort((a, b) => a[0].length - b[0].length)) if (dirs.has(path)) add(read.entries);
    return { entries, dirs };
  }, [withIgnored, ignored, ignoredDirs, tree]);
  const lazyDirs = shownIgnored?.dirs ?? NO_DIRS;

  // An ignored folder is read when it is open, again once the listing was read again.
  useEffect(() => {
    for (const path of open) {
      if (!lazyDirs.has(path) || ignoredDirs.get(path)?.stamp === ignoredStamp || dirsReading.current.has(path)) continue;
      dirsReading.current.add(path);
      const stamp = ignoredStamp;
      invoke<IgnoredFiles>("ignored_folder", { path: repo.path, folder: path })
        .then((l) => setIgnoredDirs((m) => new Map(m).set(path, { cut: l.cut, entries: l.entries.map((e) => ({ ...e, ignored: true })), stamp })))
        .catch((e) => setIgnoredDirs((m) => new Map(m).set(path, { cut: false, entries: [], stamp, error: String(e) })))
        .finally(() => dirsReading.current.delete(path));
    }
  }, [open, lazyDirs, ignoredDirs, ignoredStamp, repo.path]);

  const entries = useMemo(() => (tree ? (shownIgnored ? [...tree.entries, ...shownIgnored.entries] : tree.entries) : []), [tree, shownIgnored]);
  const root = useMemo(() => (tree ? buildTree(entries) : null), [tree, entries]);
  const byPath = useMemo(() => new Map(entries.map((e) => [e.path, e])), [entries]);
  const found = useMemo(() => (tree && query.trim() ? matching(entries, query) : null), [tree, entries, query]);
  const rows: Row[] = useMemo(() => {
    if (found) return rowsOf(buildTree(found), () => true);
    return root ? rowsOf(root, (p) => open.has(p)) : [];
  }, [found, root, open]);

  const showRow = useCallback(
    (path: string) => {
      requestAnimationFrame(() => {
        const el = list.current;
        if (!el) return;
        const i = rows.findIndex((r) => (r.kind === "file" ? r.entry.path : r.folder.path) === path);
        if (i < 0) return;
        const y = i * ROW;
        if (y < el.scrollTop || y + ROW > el.scrollTop + el.clientHeight) el.scrollTop = Math.max(0, y - el.clientHeight / 3);
      });
    },
    [rows],
  );

  // Another file opens at its top; the same file again stays where it was.
  const fileNow = useRef(file);
  fileNow.current = file;
  const openFile = useCallback((path: string) => {
    if (path !== fileNow.current) topLine.current = 1;
    setFile(path);
    setCursor(path);
    setOpen((o) => {
      const want = ancestors(path).filter((p) => !o.has(p));
      return want.length ? new Set([...o, ...want]) : o;
    });
  }, []);

  // A way in: its revision, its file, its line.
  const applied = useRef(0);
  useEffect(() => {
    if (!request || request.seq === applied.current) return;
    applied.current = request.seq;
    if (request.rev !== null) {
      const r = request.rev;
      if (isCommit(r)) setCommits((c) => [r, ...c.filter((x) => x !== r)].slice(0, KEPT_COMMITS));
      setRev(r);
    }
    setQuery("");
    openFile(request.path);
    setTarget({ line: request.line, seq: request.seq });
    onRequestDone(request.seq);
  }, [request, openFile, onRequestDone]);

  const openGrep = () => {
    const picked = window.getSelection()?.toString() ?? "";
    const seed = picked && !picked.includes("\n") && picked.length <= 200 ? { ...lastGrep.current, query: picked } : lastGrep.current;
    setGrep((g) => g ?? seed);
    requestAnimationFrame(() => grepBox.current?.select());
  };
  // The palette's Files commands, while the tab is shown.
  useCommands((id) => {
    if (id === "files.grep") openGrep();
    else if (id === "files.ignored") setShowIgnored(!showIgnored);
    else if (id === "files.previous" || id === "files.next") stepRef.current(id === "files.previous" ? 1 : -1);
    else if (id === "files.filter") {
      setGrep(null);
      requestAnimationFrame(() => filterBox.current?.select());
    }
  }, active);
  const grepSeq = useRef(0);
  const onGrepOpen = useCallback(
    (to: GrepOpen) => {
      const seq = Date.now() + ++grepSeq.current;
      openFile(to.path);
      setTarget({ line: to.line, seq });
      setFindSeed({ q: to.q, line: to.line, seq });
    },
    [openFile],
  );

  // The file opened from a way in shows in the tree once its folders are open.
  const scrolledTo = useRef<string | null>(null);
  useEffect(() => {
    if (!file || !tree || scrolledTo.current === `${tree.commit}:${file}`) return;
    scrolledTo.current = `${tree.commit}:${file}`;
    showRow(file);
  }, [file, tree, showRow]);

  const previous = useRef(0);
  const onPrevious = useCallback(
    (to: BlamePrevious) => {
      const seq = Date.now() + ++previous.current;
      setCommits((c) => [to.commit, ...c.filter((x) => x !== to.commit)].slice(0, KEPT_COMMITS));
      setRev(to.commit);
      setQuery("");
      openFile(to.path);
      setTarget({ line: to.line, seq });
    },
    [openFile],
  );

  // Previous and next revision (Alt+, and Alt+.): the commits that changed the file, as its
  // history reads them from where stepping began (renames followed), each opened at the line in
  // view. A revision that did not change the file starts the list, so Alt+. comes back to it.
  const steps = useRef<{ list: { oid: string; path: string }[]; at: number; more: boolean } | null>(null);
  const [stepNote, setStepNote] = useState<string | null>(null);
  const stepTo = (by: 1 | -1) => {
    if (!tree || !file) return;
    if (byPath.get(file)?.ignored) {
      setStepNote("Git ignores this file, so it has no revisions.");
      return;
    }
    const now = { oid: tree.commit, path: file };
    const go = (s: { list: { oid: string; path: string }[]; at: number; more: boolean }) => {
      const next = s.at + by;
      if (next < 0 || next >= s.list.length) {
        setStepNote(
          by > 0
            ? `No older revision of ${baseName(now.path)}${s.more ? " among the commits read" : ""}.`
            : `No newer revision: stepping began at ${s.list[0].oid.slice(0, 8)}.`,
        );
        return;
      }
      s.at = next;
      const to = s.list[next];
      setStepNote(null);
      onPrevious({ commit: to.oid, path: to.path, line: topLine.current });
    };
    const s = steps.current;
    if (s && s.list[s.at]?.oid === now.oid && s.list[s.at]?.path === now.path) return go(s);
    invoke<FileHistory>("file_history", { path: repo.path, rev: now.oid, file: now.path })
      .then((h) => {
        const changes = h.entries.filter((e) => e.status !== "D").map((e) => ({ oid: e.oid, path: e.path }));
        const list = changes[0]?.oid === now.oid ? changes : [now, ...changes];
        steps.current = { list, at: 0, more: h.more };
        go(steps.current);
      })
      .catch((e) => setStepNote(String(e)));
  };
  const stepRef = useRef(stepTo);
  stepRef.current = stepTo;
  useEffect(() => setStepNote(null), [file]);

  const onFolder = useCallback(
    (path: string) => {
      setQuery("");
      setOpen((o) => new Set([...o, ...ancestors(path), path]));
      setCursor(path);
      requestAnimationFrame(() => showRow(path));
    },
    [showRow],
  );

  // A link of a rendered file: a file of the tree opens (at a line), a folder opens in the tree.
  const linkSeq = useRef(0);
  const onOpenPath = useCallback(
    (path: string, line: number | null) => {
      if (!byPath.has(path) && entries.some((e) => e.path.startsWith(`${path}/`))) {
        onFolder(path);
        return;
      }
      setQuery("");
      openFile(path);
      if (line) setTarget({ line, seq: Date.now() + ++linkSeq.current });
    },
    [byPath, entries, onFolder, openFile],
  );

  // A path as the repo names it, from its root: "src/app/run.py", the way git, GitHub and
  // Claude Code read it. On Windows the backslashed form is offered too.
  const copyText = (text: string) => {
    navigator.clipboard.writeText(text);
    setCopied(`Copied ${text}`);
    setMenu(null);
  };
  const copyPath = (path: string, backslashes = false) => copyText(backslashes ? displayPath(path) : path);
  useEffect(() => {
    if (!copied) return;
    const t = setTimeout(() => setCopied(null), 2000);
    return () => clearTimeout(t);
  }, [copied]);
  useEffect(() => {
    if (!menu) return;
    const close = () => setMenu(null);
    const escape = (e: KeyboardEvent) => e.key === "Escape" && setMenu(null);
    document.addEventListener("mousedown", close);
    document.addEventListener("keydown", escape);
    window.addEventListener("blur", close);
    list.current?.addEventListener("scroll", close);
    const el = list.current;
    return () => {
      document.removeEventListener("mousedown", close);
      document.removeEventListener("keydown", escape);
      window.removeEventListener("blur", close);
      el?.removeEventListener("scroll", close);
    };
  }, [menu]);
  const openMenu = (e: ReactMouseEvent, path: string, folder: boolean) => {
    e.preventDefault();
    setCursor(path);
    setMenu({ x: Math.min(e.clientX, window.innerWidth - 260), y: Math.min(e.clientY, window.innerHeight - 110), path, folder });
  };

  const toggle = (path: string, to?: boolean) =>
    setOpen((o) => {
      const next = new Set(o);
      if (to ?? !next.has(path)) next.add(path);
      else next.delete(path);
      return next;
    });

  // Ctrl+P: the filter, as the IDE's "Go to file" box (and never the print dialog). Ctrl+Shift+F:
  // find in files, starting from the selected text on one line, else the last search.
  useEffect(() => {
    if (!active) return;
    const onKey = (e: KeyboardEvent) => {
      if ((e.ctrlKey || e.metaKey) && !e.altKey && !e.shiftKey && (e.code === "KeyP" || e.key.toLowerCase() === "p")) {
        e.preventDefault();
        setGrep(null);
        requestAnimationFrame(() => {
          filterBox.current?.focus();
          filterBox.current?.select();
        });
      } else if ((e.ctrlKey || e.metaKey) && !e.altKey && e.shiftKey && (e.code === "KeyF" || e.key.toLowerCase() === "f")) {
        e.preventDefault();
        openGrep();
      } else if (e.altKey && !e.ctrlKey && !e.metaKey && !e.shiftKey && (e.code === "Comma" || e.code === "Period")) {
        // GitLens' previous and next revision, by the keys' places so any layout has them.
        e.preventDefault();
        stepRef.current(e.code === "Comma" ? 1 : -1);
      }
    };
    window.addEventListener("keydown", onKey, true);
    return () => window.removeEventListener("keydown", onKey, true);
  }, [active]);

  useEffect(() => {
    const el = list.current;
    if (!el) return;
    const observer = new ResizeObserver(() => setView({ top: el.scrollTop, height: el.clientHeight }));
    observer.observe(el);
    return () => observer.disconnect();
  }, []);

  const rowPath = (r: Row) => (r.kind === "file" ? r.entry.path : r.folder.path);
  const pickRow = (r: Row) => {
    if (r.kind === "file") openFile(r.entry.path);
    else {
      setCursor(r.folder.path);
      if (!found) toggle(r.folder.path);
    }
  };

  const onTreeKey = (e: KeyEvent) => {
    const at = rows.findIndex((r) => rowPath(r) === cursor);
    const move = (i: number) => {
      const r = rows[Math.max(0, Math.min(rows.length - 1, i))];
      if (!r) return;
      setCursor(rowPath(r));
      showRow(rowPath(r));
    };
    const r = rows[at];
    // JetBrains' Copy Path/Reference key: the path from the repo's root.
    if ((e.ctrlKey || e.metaKey) && e.shiftKey && e.altKey && e.code === "KeyC") {
      if (r) copyPath(rowPath(r));
      e.preventDefault();
      return;
    }
    if (e.key === "ArrowDown") move(at + 1);
    else if (e.key === "ArrowUp") move(at < 0 ? 0 : at - 1);
    else if (e.key === "Home") move(0);
    else if (e.key === "End") move(rows.length - 1);
    else if (e.key === "Enter" && r) pickRow(r);
    else if (e.key === "ArrowRight" && r?.kind === "folder" && !found) toggle(r.folder.path, true);
    else if (e.key === "ArrowLeft" && r) {
      if (r.kind === "folder" && r.open && !found) toggle(r.folder.path, false);
      else {
        const up = rows.slice(0, at).reverse().find((x) => x.kind === "folder" && x.depth === r.depth - 1);
        if (up) move(rows.indexOf(up));
      }
    } else return;
    e.preventDefault();
  };

  const first = Math.max(0, Math.floor(view.top / ROW) - OVERSCAN);
  const last = Math.min(rows.length, Math.ceil((view.top + view.height) / ROW) + OVERSCAN);
  const drawn: ReactNode[] = [];
  for (let i = first; i < last; i++) {
    const r = rows[i];
    const path = rowPath(r);
    const cls = ["ft-row", "fl-row"];
    if (r.kind === "file") cls.push("ft-file");
    if (r.kind === "file" ? r.entry.ignored : r.folder.ignored) cls.push("ignored");
    if (r.kind === "file" && path === file) cls.push("selected");
    if (path === cursor) cls.push("cursor");
    const style = { top: i * ROW, paddingLeft: 6 + r.depth * 16 + (r.kind === "file" ? 14 : 0) };
    if (r.kind === "folder") {
      const read = lazyDirs.has(path) ? ignoredDirs.get(path) : undefined;
      const reading = lazyDirs.has(path) && r.open && read?.stamp !== ignoredStamp;
      const note = r.folder.ignored
        ? `\nGit ignores it: in this checkout only, read from disk${read?.error ? `\n${read.error}` : read?.cut ? "\nOnly its first 20,000 entries are listed" : ""}`
        : "";
      drawn.push(
        <div key={`d${path}`} className={cls.join(" ")} style={style} title={`${displayPath(path)}${note}`} onClick={() => pickRow(r)} onContextMenu={(e) => openMenu(e, path, true)}>
          <span className={r.open ? "bt-chevron open" : "bt-chevron"}>›</span>
          <span className="ft-folder-icon" />
          <span className="ft-dir">{r.name}</span>
          <span className="ft-count">{r.folder.ignored ? (reading ? "…" : "") : r.folder.count.toLocaleString("en-US")}</span>
        </div>,
      );
    } else {
      const e: TreeEntry = r.entry;
      const kind = e.kind === "link" ? "A symbolic link" : e.kind === "module" ? "A submodule" : e.kind === "exec" ? "An executable" : null;
      drawn.push(
        <div
          key={`f${path}`}
          className={cls.join(" ")}
          style={style}
          title={`${displayPath(path)}${e.size !== null ? `\n${size(e.size)}` : ""}${kind ? `\n${kind}` : ""}${e.ignored ? "\nGit ignores it: in this checkout only, read from disk" : ""}`}
          onClick={() => pickRow(r)}
          onContextMenu={(e) => openMenu(e, path, false)}
        >
          <FileIcon name={r.name} />
          <span className="ft-dir">{r.name}</span>
          {e.kind === "link" && <span className="fl-kind">→ link</span>}
          {e.kind === "module" && <span className="fl-kind">submodule</span>}
        </div>,
      );
    }
  }

  const locals = refs?.refs.filter((r) => r.kind === "local") ?? [];
  const remotes = refs?.refs.filter((r) => r.kind === "remote" && !r.name.endsWith("/HEAD")) ?? [];
  const tags = refs?.refs.filter((r) => r.kind === "tag") ?? [];
  const entry = file ? (byPath.get(file) ?? null) : null;
  const total = tree?.entries.length ?? 0;
  // An ignored file opened before its listing or its folders were read waits for them.
  const waiting =
    withIgnored && file !== null && !ignoredError && (!ignored || ancestors(file).some((p) => lazyDirs.has(p) && ignoredDirs.get(p)?.stamp !== ignoredStamp));

  let viewer: ReactNode;
  if (treeError) viewer = <p className="placeholder">{treeError}</p>;
  else if (!tree) viewer = <p className="placeholder">Reading {revLabel}…</p>;
  else if (!file) viewer = <p className="placeholder">Pick a file on the left, or press Ctrl+P and type part of its path.</p>;
  else if (!entry && waiting) viewer = <p className="placeholder">Reading {baseName(file)}…</p>;
  else if (!entry)
    viewer = (
      <p className="placeholder">
        {displayPath(file)} is not in {revLabel}
        {rev === null && !showIgnored ? ", or it is one of the files git ignores, which are hidden" : ""}.
      </p>
    );
  else
    viewer = (
      <FileViewer
        key={`${tree.commit}:${entry.path}`}
        repo={repo}
        commit={tree.commit}
        revLabel={revLabel}
        entry={entry}
        target={target}
        onTargetDone={(seq) => setTarget((t) => (t?.seq === seq ? null : t))}
        topLine={topLine.current}
        stamp={entry.ignored ? ignoredStamp : 0}
        onTopLine={(line) => {
          topLine.current = line;
          saveSoon();
        }}
        active={active}
        blameOn={blameOn}
        onBlame={setBlameOn}
        github={github}
        onFolder={onFolder}
        onOpenPath={onOpenPath}
        checkedOut={rev === null || (head !== null && rev === head.full)}
        onJump={onJump}
        onOpenCommit={onOpenCommit}
        onHistory={onHistory}
        onLineHistory={onLineHistory}
        onShowPath={onShowPath}
        onPrevious={onPrevious}
        findSeed={findSeed}
        onStep={stepTo}
        stepNote={stepNote}
        compareChoices={[
          { group: "Branches", items: locals.map((r) => ({ value: r.full, label: r.name })) },
          { group: "Remote branches", items: remotes.map((r) => ({ value: r.full, label: r.name })) },
          { group: "Tags", items: tags.map((r) => ({ value: r.full, label: r.name })) },
          { group: "Commits", items: commits.filter((c) => c !== tree.commit).map((c) => ({ value: c, label: c.slice(0, 8) })) },
        ]}
        onCompare={(other) => onCompare(other, tree.commit, entry.path)}
      />
    );

  return (
    <div className="files-tab">
      <div className="files-side">
        <div className="files-pick">
          <select
            className="files-rev"
            value={rev ?? ""}
            title="The revision whose files are shown"
            onChange={(e) => {
              setRev(e.target.value === "" ? null : e.target.value);
            }}
          >
            <option value="">{head ? `${head.name} (checked out)` : "HEAD"}</option>
            {locals.length > 0 && (
              <optgroup label="Branches">
                {locals.map((r) => (
                  <option key={r.full} value={r.full}>
                    {r.name}
                  </option>
                ))}
              </optgroup>
            )}
            {remotes.length > 0 && (
              <optgroup label="Remote branches">
                {remotes.map((r) => (
                  <option key={r.full} value={r.full}>
                    {r.name}
                  </option>
                ))}
              </optgroup>
            )}
            {tags.length > 0 && (
              <optgroup label="Tags">
                {tags.map((r) => (
                  <option key={r.full} value={r.full}>
                    {r.name}
                  </option>
                ))}
              </optgroup>
            )}
            {commits.length > 0 && (
              <optgroup label="Commits">
                {commits.map((c) => (
                  <option key={c} value={c}>
                    {c.slice(0, 8)}
                  </option>
                ))}
              </optgroup>
            )}
          </select>
          <div className="search-box files-filter">
            <span className="search-icon">⌕</span>
            <input
              ref={filterBox}
              value={query}
              placeholder="Filter paths (Ctrl+P)"
              spellCheck={false}
              onChange={(e) => setQuery(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Enter") {
                  const hit = rows.find((r) => r.kind === "file");
                  if (hit && hit.kind === "file") openFile(hit.entry.path);
                } else if (e.key === "ArrowDown") {
                  e.preventDefault();
                  list.current?.focus();
                  const firstFile = rows.find((r) => r.kind === "file");
                  if (firstFile) setCursor(rowPath(firstFile));
                } else if (e.key === "Escape") {
                  e.stopPropagation();
                  setQuery("");
                }
              }}
            />
          </div>
        </div>
        {grep && tree ? (
          <FindInFiles
            repoPath={repo.path}
            commit={tree.commit}
            revLabel={revLabel}
            seed={grep}
            input={grepBox}
            onOpen={onGrepOpen}
            onClose={(kept) => {
              lastGrep.current = kept;
              setGrep(null);
              requestAnimationFrame(() => list.current?.focus());
            }}
          />
        ) : (
        <>
        <div className="files-count">
          {copied ? <span className="fv-copied">{copied}</span> : treeError
            ? "Not read"
            : !tree
              ? "Reading…"
              : found
                ? `${found.length.toLocaleString("en-US")} of ${total.toLocaleString("en-US")} match`
                : `${total.toLocaleString("en-US")} ${total === 1 ? "file" : "files"} at ${revLabel}${tree.cut ? " (the first 200,000)" : ""}`}
          {rev === null && tree && !found && (
            <label
              className="files-ignored"
              title={
                ignoredError ??
                "The files and folders git ignores in this checkout, in their own color, read from disk (git ls-files --others --ignored --exclude-standard)"
              }
            >
              <input type="checkbox" checked={showIgnored} onChange={(e) => setShowIgnored(e.target.checked)} />
              ignored{withIgnored && ignored ? ` ${ignored.entries.length.toLocaleString("en-US")}${ignored.cut ? "+" : ""}` : ""}
            </label>
          )}
          {treeError && rev !== null && (
            <button className="link" onClick={() => setRev(null)}>
              Show the checked-out branch
            </button>
          )}
        </div>
        <div className="files-list" ref={list} tabIndex={0} onKeyDown={onTreeKey} onScroll={(e) => setView({ top: e.currentTarget.scrollTop, height: e.currentTarget.clientHeight })}>
          <div className="files-rows" style={{ height: rows.length * ROW }}>
            {drawn}
          </div>
          {found && found.length === 0 && <p className="placeholder">No path holds “{query.trim()}”.</p>}
        </div>
        </>
        )}
      </div>
      <div className="files-main">{viewer}</div>
      {menu &&
        createPortal(
          <div className="context-menu" style={{ left: menu.x, top: menu.y }} onMouseDown={(e) => e.stopPropagation()}>
            <button className="menu-item" title={menu.path} onClick={() => copyPath(menu.path)}>
              Copy path from repo root<span className="menu-key">Ctrl+Shift+Alt+C</span>
            </button>
            {isWindows && (
              <button className="menu-item" title={displayPath(menu.path)} onClick={() => copyPath(menu.path, true)}>
                Copy path with backslashes
              </button>
            )}
            <button className="menu-item" title={baseName(menu.path)} onClick={() => copyText(baseName(menu.path))}>
              Copy {menu.folder ? "folder" : "file"} name
            </button>
          </div>,
          document.body,
        )}
    </div>
  );
}
