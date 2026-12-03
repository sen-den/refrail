/**
 * The code map's model, apart from drawing: the tree the core sends, the replay's steps, the lines
 * alive in each node as of a step, which nodes are shown (open folders show their entries), who owns each, and
 * which shown nodes change together in the commits of a period.
 */

import type { CodeMap } from "../types";

/** An open folder shows its biggest entries; the rest are one "N more" node. */
export const SHOWN_MAX = 40;
/** Two nodes are linked when they changed together this often in the period. */
export const SHARED_MIN = 3;
/** Links drawn at most, the strongest. */
export const LINKS_MAX = 60;
/** People shown at most, the ones holding the most of what is shown. */
export const PEOPLE_MAX = 12;

/** The tree's shape, derived once per map. */
export type Tree = {
  /** The path within its repo ("" for a root). */
  path: string[];
  /** Which repo of the map (its index in `CodeMap.repos`). */
  repo: number[];
  children: number[][];
  /** Unique across the repos: "0:api/views.py". */
  key: string[];
  files: number[];
  roots: number[];
};

export function deriveTree(m: CodeMap): Tree {
  const n = m.nodes.length;
  const path: string[] = new Array(n);
  const repo: number[] = new Array(n);
  const children: number[][] = Array.from({ length: n }, () => []);
  const key: string[] = new Array(n);
  const files: number[] = [];
  const rootRepo = new Map<number, number>();
  m.roots.forEach((r, i) => r !== null && rootRepo.set(r, i));
  // Nodes come after the folder they are in.
  for (let i = 0; i < n; i++) {
    const node = m.nodes[i];
    if (node.parent < 0) {
      path[i] = "";
      repo[i] = rootRepo.get(i) ?? 0;
    } else {
      const parentPath = path[node.parent];
      path[i] = parentPath ? `${parentPath}/${node.name}` : node.name;
      repo[i] = repo[node.parent];
      children[node.parent].push(i);
    }
    key[i] = `${repo[i]}:${path[i]}`;
    if (node.file) files.push(i);
  }
  return { path, repo, children, key, files, roots: m.roots.filter((r): r is number => r !== null) };
}

/** How the replay steps: a week (Monday to Sunday), a month or a quarter, in UTC like the days. */
export type Grain = "week" | "month" | "quarter";
export const GRAINS: Grain[] = ["week", "month", "quarter"];

/** A step of the replay, in days since 1970-01-01 (UTC), its end excluded, and how it is named. */
export type Step = { start: number; end: number; name: string };

const DAY_MS = 86_400_000;
const SHORT_MONTHS = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
const MONTHS = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];

/** The first day of the step a day is in. 1970-01-01 was a Thursday. */
function stepStart(day: number, grain: Grain): number {
  if (grain === "week") return day - ((day + 3) % 7);
  const d = new Date(day * DAY_MS);
  const month = d.getUTCMonth();
  return Date.UTC(d.getUTCFullYear(), grain === "month" ? month : month - (month % 3), 1) / DAY_MS;
}

function stepAfter(start: number, grain: Grain): number {
  if (grain === "week") return start + 7;
  const d = new Date(start * DAY_MS);
  return Date.UTC(d.getUTCFullYear(), d.getUTCMonth() + (grain === "month" ? 1 : 3), 1) / DAY_MS;
}

/** "the week of 2 Mar 2026", "March 2026", "Q1 2026": what follows "By the end of". */
function stepName(start: number, grain: Grain): string {
  const d = new Date(start * DAY_MS);
  const y = d.getUTCFullYear();
  if (grain === "week") return `the week of ${d.getUTCDate()} ${SHORT_MONTHS[d.getUTCMonth()]} ${y}`;
  if (grain === "month") return `${MONTHS[d.getUTCMonth()]} ${y}`;
  return `Q${Math.floor(d.getUTCMonth() / 3) + 1} ${y}`;
}

/** The replay's steps from the one holding the map's first day through the one holding today: the last is "now". */
export function replaySteps(m: CodeMap, grain: Grain): Step[] {
  const steps: Step[] = [];
  for (let start = stepStart(m.firstDay, grain); start <= m.today; ) {
    const end = stepAfter(start, grain);
    steps.push({ start, end, name: stepName(start, grain) });
    start = end;
  }
  return steps;
}

/**
 * Lines alive in each node as of a step: read lines written before `until` (days after the map's
 * first day; Infinity for now), and, for now, the lines not read yet.
 */
export type Totals = { lines: Float64Array; unread: Float64Array };

export function totalsAt(m: CodeMap, t: Tree, until: number): Totals {
  const n = m.nodes.length;
  const lines = new Float64Array(n);
  const unread = new Float64Array(n);
  const latest = until === Infinity;
  for (const f of t.files) {
    const runs = m.nodes[f].runs;
    if (runs === null) {
      // When a file's lines were written is not known until it is read: only "now" shows it.
      if (latest) unread[f] = m.nodes[f].lines;
      continue;
    }
    let sum = 0;
    for (let i = 0; i < runs.length; i += 3) if (runs[i + 1] < until) sum += runs[i + 2];
    lines[f] = sum;
  }
  for (let i = n - 1; i >= 0; i--) {
    const p = m.nodes[i].parent;
    if (p >= 0) {
      lines[p] += lines[i];
      unread[p] += unread[i];
    }
  }
  return { lines, unread };
}

/** A folder holding this share of its parent's lines is opened at a first look. */
const DOMINANT = 0.6;

/**
 * The folders a first look opens: in each repo, the folder holding most of its parent's lines
 * while it holds 60% or more of them (a `src` or `backend` that is most of the repo), three deep at most.
 */
export function firstOpen(m: CodeMap, t: Tree, totals: Totals): Set<string> {
  const open = new Set<string>();
  const size = (i: number) => totals.lines[i] + totals.unread[i];
  for (const root of t.roots) {
    let at = root;
    for (let depth = 0; depth < 3; depth++) {
      let big = -1;
      for (const c of t.children[at]) if (!m.nodes[c].file && (big < 0 || size(c) > size(big))) big = c;
      if (big < 0 || size(big) < DOMINANT * size(at)) break;
      open.add(t.key[big]);
      at = big;
    }
  }
  return open;
}

export type ShownKind = "root" | "hub" | "folder" | "file" | "more";

/** A node on the map: an open folder is a hub its entries hang from. */
export type Shown = {
  key: string;
  kind: ShownKind;
  /** The tree node (for "more", the folder it is in). */
  tree: number;
  /** "N more": the entries it stands for. */
  members: number[];
  /** The shown node it hangs from; -1 for a root. */
  parent: number;
  lines: number;
  unread: number;
};

export function isLeaf(s: Shown): boolean {
  return s.kind === "folder" || s.kind === "file" || s.kind === "more";
}

export type Layout = {
  shown: Shown[];
  /** Each tree node's shown node: itself, or the folded folder or "N more" it is in; -1 when it has no lines then. */
  at: Int32Array;
};

/** What is shown with `open` folders open (roots always are), entries biggest first. */
export function layout(m: CodeMap, t: Tree, totals: Totals, open: Set<string>): Layout {
  const shown: Shown[] = [];
  const at = new Int32Array(m.nodes.length).fill(-1);
  const size = (i: number) => totals.lines[i] + totals.unread[i];
  const mark = (i: number, s: number) => {
    at[i] = s;
    for (const c of t.children[i]) mark(c, s);
  };
  const visit = (i: number, parent: number) => {
    const node = m.nodes[i];
    const isRoot = node.parent < 0;
    if (!node.file && (isRoot || open.has(t.key[i]))) {
      const hub = shown.push({ key: t.key[i], kind: isRoot ? "root" : "hub", tree: i, members: [], parent, lines: totals.lines[i], unread: totals.unread[i] }) - 1;
      at[i] = hub;
      const entries = t.children[i].filter((c) => size(c) > 0).sort((a, b) => size(b) - size(a) || (t.path[a] < t.path[b] ? -1 : 1));
      for (const c of entries.slice(0, SHOWN_MAX)) visit(c, hub);
      const rest = entries.slice(SHOWN_MAX);
      if (rest.length > 0) {
        const more = shown.push({
          key: `${t.key[i]}/…`,
          kind: "more",
          tree: i,
          members: rest,
          parent: hub,
          lines: rest.reduce((s, c) => s + totals.lines[c], 0),
          unread: rest.reduce((s, c) => s + totals.unread[c], 0),
        }) - 1;
        for (const c of rest) mark(c, more);
      }
      return;
    }
    const leaf = shown.push({ key: t.key[i], kind: node.file ? "file" : "folder", tree: i, members: [], parent, lines: totals.lines[i], unread: totals.unread[i] }) - 1;
    mark(i, leaf);
  };
  for (const r of t.roots) visit(r, -1);
  return { shown, at };
}

/** Who holds the lines of each shown leaf as of a step (`until` as in totalsAt): person → lines. */
export function holders(m: CodeMap, t: Tree, l: Layout, until: number): Map<number, number>[] {
  const by: Map<number, number>[] = l.shown.map(() => new Map());
  for (const f of t.files) {
    const s = l.at[f];
    const runs = m.nodes[f].runs;
    if (s < 0 || runs === null) continue;
    const held = by[s];
    for (let i = 0; i < runs.length; i += 3) {
      if (runs[i + 1] >= until) continue;
      held.set(runs[i], (held.get(runs[i]) ?? 0) + runs[i + 2]);
    }
  }
  return by;
}

/** The person holding the most, and their share; null when nothing is read. */
export function mainOwner(held: Map<number, number>): { person: number; share: number } | null {
  let best = -1;
  let most = 0;
  let total = 0;
  for (const [p, n] of held) {
    total += n;
    if (n > most || (n === most && p < best)) {
      best = p;
      most = n;
    }
  }
  return best < 0 || total === 0 ? null : { person: best, share: most / total };
}

export type Pair = { a: number; b: number; shared: number; weight: number };

export type Coupling = {
  /** Commits (or, across repos, person-days) of the period changing each shown leaf. */
  changes: Int32Array;
  /** Every pair that changed together, strongest first. */
  pairs: Pair[];
  /** The commits of the period that changed something shown. */
  commits: number;
};

/**
 * Which shown leaves change together in the commits from `from` to `to` (seconds). In a project,
 * two leaves of different repos count the days one person changed both, each counting its own days.
 */
export function coupling(m: CodeMap, l: Layout, from: number, to: number): Coupling {
  const n = l.shown.length;
  const changes = new Int32Array(n);
  const together = new Map<number, number>();
  const add = (a: number, b: number) => {
    const k = a < b ? a * n + b : b * n + a;
    together.set(k, (together.get(k) ?? 0) + 1);
  };
  const leaf = l.shown.map(isLeaf);
  const repoOf = (s: number) => Number(l.shown[s].key.slice(0, l.shown[s].key.indexOf(":")));
  const project = m.repos.length > 1;
  // person-day → repo → leaves
  const days = new Map<string, Map<number, Set<number>>>();
  const dayChanges = new Int32Array(n);
  let commits = 0;
  let lo = lowerBound(m.commits, from);
  for (; lo < m.commits.length && m.commits[lo].time <= to; lo++) {
    const c = m.commits[lo];
    const seen = new Set<number>();
    for (const node of c.nodes) {
      const s = l.at[node];
      if (s >= 0 && leaf[s]) seen.add(s);
    }
    if (seen.size === 0) continue;
    commits++;
    const list = [...seen];
    for (const s of list) changes[s]++;
    for (let i = 0; i < list.length; i++) for (let j = i + 1; j < list.length; j++) add(list[i], list[j]);
    if (project) {
      const day = `${c.person}|${localDay(c.time)}`;
      let byRepo = days.get(day);
      if (!byRepo) days.set(day, (byRepo = new Map()));
      for (const s of list) {
        const r = repoOf(s);
        let set = byRepo.get(r);
        if (!set) byRepo.set(r, (set = new Set()));
        set.add(s);
      }
    }
  }
  const across = new Map<number, number>();
  for (const byRepo of days.values()) {
    for (const set of byRepo.values()) for (const s of set) dayChanges[s]++;
    if (byRepo.size < 2) continue;
    const repos = [...byRepo.values()];
    for (let i = 0; i < repos.length; i++)
      for (let j = i + 1; j < repos.length; j++)
        for (const a of repos[i])
          for (const b of repos[j]) {
            const k = a < b ? a * n + b : b * n + a;
            across.set(k, (across.get(k) ?? 0) + 1);
          }
  }
  const pairs: Pair[] = [];
  const weigh = (k: number, shared: number, ca: number, cb: number) => {
    const a = Math.floor(k / n);
    const b = k % n;
    pairs.push({ a, b, shared, weight: (shared * shared) / Math.max(1, (ca + cb) / 2) });
  };
  for (const [k, shared] of together) weigh(k, shared, changes[Math.floor(k / n)], changes[k % n]);
  for (const [k, shared] of across) weigh(k, shared, dayChanges[Math.floor(k / n)], dayChanges[k % n]);
  pairs.sort((x, y) => y.weight - x.weight || y.shared - x.shared);
  return { changes, pairs, commits };
}

/** The strongest pairs changed together at least `SHARED_MIN` times, at most `LINKS_MAX`. */
export function strongest(c: Coupling): Pair[] {
  return c.pairs.filter((p) => p.shared >= SHARED_MIN).slice(0, LINKS_MAX);
}

function lowerBound(commits: { time: number }[], time: number): number {
  let lo = 0;
  let hi = commits.length;
  while (lo < hi) {
    const mid = (lo + hi) >> 1;
    if (commits[mid].time < time) lo = mid + 1;
    else hi = mid;
  }
  return lo;
}

function localDay(time: number): number {
  const d = new Date(time * 1000);
  return d.getFullYear() * 400 + d.getMonth() * 32 + d.getDate();
}
