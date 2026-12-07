import type { DiffSpec, FileChange } from "../types";

// Files ticked "Viewed" in a diff tab, as on GitHub: kept in the webview's storage by repo, tab
// and path, each with what the file was when ticked, so a file whose content changes since is
// not ticked any more.

const KEY = "refrail.viewed";
/** The most ticks kept; the oldest go first. */
const MAX = 5000;

type Tick = { version: string; at: number };

let ticks: Map<string, Tick> | null = null;

function load(): Map<string, Tick> {
  if (ticks) return ticks;
  ticks = new Map();
  try {
    const raw = JSON.parse(localStorage.getItem(KEY) ?? "[]") as [string, string, number][];
    for (const [key, version, at] of raw) ticks.set(key, { version, at });
  } catch {
    // A broken entry starts the list again.
  }
  return ticks;
}

function save() {
  const kept = [...load()].sort((a, b) => a[1].at - b[1].at).slice(-MAX);
  ticks = new Map(kept);
  localStorage.setItem(KEY, JSON.stringify(kept.map(([key, t]) => [key, t.version, t.at])));
}

/**
 * What a tab compares, as named: a branch stays its name, so a tick outlives the branch moving
 * and the file's version decides whether it still holds.
 */
export function tabKey(spec: DiffSpec): string {
  switch (spec.kind) {
    case "commits":
      return `commits:${spec.oids.join(",")}`;
    case "compare":
      return `compare:${spec.base}...${spec.head}`;
    case "between":
      return `between:${spec.from}..${spec.to}`;
    case "worktree":
      return `worktree:${spec.path}`;
  }
}

const tickKey = (repo: string, tab: string, path: string) => `${repo}\u0001${tab}\u0001${path}`;

/** A listing without versions (an older core) still ticks, by what it says of the file. */
const versionOf = (f: FileChange) => f.version ?? `${f.status}:${f.oldPath ?? ""}`;

/** The paths of `files` ticked as they are now; a tick on a file that changed since is dropped. */
export function viewedPaths(repo: string, tab: string, files: FileChange[]): Set<string> {
  const all = load();
  const out = new Set<string>();
  let dropped = false;
  for (const f of files) {
    const key = tickKey(repo, tab, f.path);
    const t = all.get(key);
    if (!t) continue;
    if (t.version === versionOf(f)) out.add(f.path);
    else {
      all.delete(key);
      dropped = true;
    }
  }
  if (dropped) save();
  return out;
}

export function setViewed(repo: string, tab: string, file: FileChange, on: boolean) {
  const all = load();
  const key = tickKey(repo, tab, file.path);
  if (on) all.set(key, { version: versionOf(file), at: Date.now() });
  else all.delete(key);
  save();
}
