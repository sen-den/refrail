/**
 * The Files tab's tree: a revision's entries as folders (folders first, then files, by name),
 * each folder with its file count, folders holding only one folder drawn as one row, and the
 * rows in view of what is open or of what a filter matches. Beside the checked-out revision the
 * entries git ignores come in too: they are not counted, and a folder all of whose entries are
 * ignored, or one ignored whole, is marked ignored.
 */

import type { TreeEntry } from "../types";

export type Folder = { name: string; path: string; folders: Folder[]; files: TreeEntry[]; count: number; ignored: boolean };

export type Row =
  | { kind: "folder"; folder: Folder; name: string; depth: number; open: boolean }
  | { kind: "file"; entry: TreeEntry; name: string; depth: number };

/** The last part of a path. */
export function baseName(path: string): string {
  return path.slice(path.lastIndexOf("/") + 1);
}

/** The folder a path is in, "" at the top. */
export function folderOf(path: string): string {
  const cut = path.lastIndexOf("/");
  return cut < 0 ? "" : path.slice(0, cut);
}

/** Every folder above a path, the top one first: "a", "a/b" for "a/b/c.txt". */
export function ancestors(path: string): string[] {
  const out: string[] = [];
  for (let at = path.indexOf("/"); at >= 0; at = path.indexOf("/", at + 1)) out.push(path.slice(0, at));
  return out;
}

/** Names as a person sorts them: case aside first, then as written. */
function byName(a: string, b: string): number {
  const x = a.toLowerCase();
  const y = b.toLowerCase();
  return x < y ? -1 : x > y ? 1 : a < b ? -1 : a > b ? 1 : 0;
}

export function buildTree(entries: TreeEntry[]): Folder {
  const root: Folder = { name: "", path: "", folders: [], files: [], count: 0, ignored: false };
  const folders = new Map<string, Folder>([["", root]]);
  const folder = (path: string): Folder => {
    const known = folders.get(path);
    if (known) return known;
    const made: Folder = { name: baseName(path), path, folders: [], files: [], count: 0, ignored: false };
    folder(folderOf(path)).folders.push(made);
    folders.set(path, made);
    return made;
  };
  for (const e of entries) {
    // A folder git ignores whole is a folder, its entries read when it is opened.
    if (e.kind === "dir") folder(e.path).ignored = true;
    else folder(folderOf(e.path)).files.push(e);
  }
  const finish = (f: Folder): number => {
    f.folders.sort((a, b) => byName(a.name, b.name));
    f.files.sort((a, b) => byName(baseName(a.path), baseName(b.path)));
    f.count = f.files.filter((e) => !e.ignored).length + f.folders.reduce((n, c) => n + finish(c), 0);
    if (f !== root && !f.ignored && f.files.length + f.folders.length > 0)
      f.ignored = f.files.every((e) => e.ignored) && f.folders.every((c) => c.ignored);
    return f.count;
  };
  finish(root);
  return root;
}

/** A folder that holds one folder and no files, as one row: "src/main/java". */
function compacted(f: Folder): Folder {
  let c = f;
  let name = f.name;
  while (c.files.length === 0 && c.folders.length === 1) {
    c = c.folders[0];
    name += `/${c.name}`;
  }
  return c === f ? f : { ...c, name };
}

/** The rows drawn: each open folder's folders, then its files. */
export function rowsOf(root: Folder, isOpen: (path: string) => boolean): Row[] {
  const out: Row[] = [];
  const walk = (f: Folder, depth: number) => {
    for (const child of f.folders) {
      const c = compacted(child);
      const open = isOpen(c.path);
      out.push({ kind: "folder", folder: c, name: c.name, depth, open });
      if (open) walk(c, depth + 1);
    }
    for (const e of f.files) out.push({ kind: "file", entry: e, name: baseName(e.path), depth });
  };
  walk(root, 0);
  return out;
}

/** The entries whose path holds every word of `query`, case aside. */
export function matching(entries: TreeEntry[], query: string): TreeEntry[] {
  const words = query.toLowerCase().split(/\s+/).filter(Boolean);
  if (words.length === 0) return entries;
  return entries.filter((e) => {
    const p = e.path.toLowerCase();
    return words.every((w) => p.includes(w));
  });
}

/** Bytes as people read them: "812 B", "24 KB", "7.8 MB". */
export function size(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${Math.round(bytes / 1024)} KB`;
  return `${(bytes / 1024 / 1024).toFixed(1)} MB`;
}

/** The checks run from the console (`__refrailChecks.files()`): each failure, or nothing. */
export function filesCases(): string[] {
  const failures: string[] = [];
  const e = (path: string): TreeEntry => ({ path, kind: "file", size: 1 });
  const root = buildTree([e("src/main/java/App.java"), e("src/main/java/Lib.java"), e("README.md"), e("docs/b.md"), e("docs/A.md"), e("a.txt")]);
  const names = (rows: Row[]) => rows.map((r) => `${"  ".repeat(r.depth)}${r.name}${r.kind === "folder" ? `/ ${r.folder.count}` : ""}`).join("|");
  const closed = names(rowsOf(root, () => false));
  if (closed !== "docs/ 2|src/main/java/ 2|a.txt|README.md") failures.push(`closed: ${closed}`);
  const open = names(rowsOf(root, () => true));
  if (open !== "docs/ 2|  A.md|  b.md|src/main/java/ 2|  App.java|  Lib.java|a.txt|README.md") failures.push(`open: ${open}`);
  if (root.count !== 6) failures.push(`count ${root.count}`);
  const found = matching([e("src/main/java/App.java"), e("docs/app.md"), e("README.md")], "APP java").map((x) => x.path);
  if (found.join() !== "src/main/java/App.java") failures.push(`match: ${found}`);
  if (ancestors("a/b/c.txt").join() !== "a,a/b") failures.push(`ancestors: ${ancestors("a/b/c.txt")}`);
  if (ancestors("c.txt").length !== 0) failures.push("ancestors of a top file");
  if (size(812) !== "812 B" || size(24 * 1024) !== "24 KB" || size(7.8 * 1024 * 1024) !== "7.8 MB") failures.push("size");
  // Ignored entries: not counted; a folder ignored whole, or holding only ignored entries, is ignored.
  const ig = (path: string, kind: TreeEntry["kind"] = "file"): TreeEntry => ({ path, kind, size: kind === "dir" ? null : 1, ignored: true });
  const mixed = buildTree([e("app/main.py"), ig("app/x.log"), ig(".env"), ig("node_modules", "dir"), e("a.txt"), ig("logs/a.log")]);
  const marked = rowsOf(mixed, () => true)
    .map((r) => `${r.name}${r.kind === "folder" ? (r.folder.ignored ? "/ ignored" : `/ ${r.folder.count}`) : r.entry.ignored ? " ignored" : ""}`)
    .join("|");
  if (marked !== "app/ 1|main.py|x.log ignored|logs/ ignored|a.log ignored|node_modules/ ignored|.env ignored|a.txt") failures.push(`ignored: ${marked}`);
  if (mixed.count !== 2) failures.push(`ignored count ${mixed.count}`);
  return failures;
}
