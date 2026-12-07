/**
 * Lines moved within a file: a run removed in one place and added unchanged in another is drawn
 * as moved rather than as a removal and an addition, with a way to the other end.
 *
 * Runs of removed lines are matched against runs of added lines of the same section, comparing
 * lines without their trailing whitespace (without any whitespace when the viewer ignores it). A
 * match pairs when it is at least 3 lines and 20 non-space characters long and its lines appear
 * once on each side; the longest matches pair first. Lines moved between files, and lines moved
 * and then edited, are not looked for.
 */

import type { FileDiff } from "../types";
import type { BlameSide } from "./blame";

/** The other end of a moved line: its side, where the moved run starts there, and its length. */
export type MoveEnd = { side: BlameSide; start: number; len: number; first: boolean };
/** Per section, `left:<old line>` or `right:<new line>` to the other end. */
export type Moves = Map<string, MoveEnd>[];

const MIN_LINES = 3;
const MIN_CHARS = 20;
/** Changed lines past which a diff is not searched. */
const MAX_CHANGED = 5000;
/** A line repeated more often than this (a brace, a blank) never starts a match. */
const MAX_BUCKET = 50;

type Line = { n: number; key: string; run: number; chars: number };

/** Each line of a section that one side changed, with the run it belongs to. */
function sideLines(diff: FileDiff, section: number, side: "-" | "+", ignoreWs: boolean): Line[] {
  const out: Line[] = [];
  let run = 0;
  let last = -2;
  for (const patch of diff.sections[section].patches) {
    run++;
    for (const hunk of patch.hunks) {
      run++;
      for (const l of hunk.lines) {
        const n = side === "-" ? l.old : l.new;
        if (l.kind !== side || n === null) {
          if (l.kind !== "\\") run++;
          continue;
        }
        if (n !== last + 1) run++;
        last = n;
        const key = ignoreWs ? l.text.replace(/\s+/g, "") : l.text.replace(/\s+$/, "");
        out.push({ n, key, run, chars: l.text.replace(/\s+/g, "").length });
      }
    }
  }
  return out;
}

function index(lines: Line[]): Map<string, number[]> {
  const m = new Map<string, number[]>();
  lines.forEach((l, i) => {
    const at = m.get(l.key);
    if (at) at.push(i);
    else m.set(l.key, [i]);
  });
  return m;
}

/** Whether `lines[p..p+len)` is one run and reads as `ref[r..r+len)`. */
function same(lines: Line[], p: number, ref: Line[], r: number, len: number): boolean {
  if (p + len > lines.length) return false;
  for (let k = 0; k < len; k++) {
    if (lines[p + k].key !== ref[r + k].key) return false;
    if (k > 0 && lines[p + k].run !== lines[p].run) return false;
  }
  return true;
}

/** How many times the run `ref[r..r+len)` appears in `lines`. */
function occurrences(lines: Line[], at: Map<string, number[]>, ref: Line[], r: number, len: number): number {
  return (at.get(ref[r].key) ?? []).filter((p) => same(lines, p, ref, r, len)).length;
}

export function movedLines(diff: FileDiff, ignoreWs: boolean): Moves {
  const moves: Moves = diff.sections.map(() => new Map());
  let changed = 0;
  for (const s of diff.sections) for (const p of s.patches) for (const h of p.hunks) for (const l of h.lines) if (l.kind === "-" || l.kind === "+") changed++;
  if (changed > MAX_CHANGED) return moves;

  diff.sections.forEach((_, s) => {
    const removed = sideLines(diff, s, "-", ignoreWs);
    const added = sideLines(diff, s, "+", ignoreWs);
    if (removed.length < MIN_LINES || added.length < MIN_LINES) return;
    const atRemoved = index(removed);
    const atAdded = index(added);
    // Every maximal run of equal lines, starting where the lines before it differ.
    const found: { i: number; j: number; len: number }[] = [];
    removed.forEach((r, i) => {
      if (!r.key) return;
      const js = atAdded.get(r.key);
      if (!js || js.length > MAX_BUCKET) return;
      for (const j of js) {
        const before =
          i > 0 && j > 0 && removed[i - 1].run === r.run && added[j - 1].run === added[j].run && removed[i - 1].key === added[j - 1].key;
        if (before) continue;
        let len = 1;
        while (
          i + len < removed.length &&
          j + len < added.length &&
          removed[i + len].run === r.run &&
          added[j + len].run === added[j].run &&
          removed[i + len].key === added[j + len].key
        )
          len++;
        if (len >= MIN_LINES) found.push({ i, j, len });
      }
    });
    found.sort((a, b) => b.len - a.len || a.i - b.i);
    const usedR = new Uint8Array(removed.length);
    const usedA = new Uint8Array(added.length);
    for (const { i, j, len } of found) {
      let chars = 0;
      let free = true;
      for (let k = 0; k < len; k++) {
        chars += removed[i + k].chars;
        if (usedR[i + k] || usedA[j + k]) free = false;
      }
      if (!free || chars < MIN_CHARS) continue;
      if (occurrences(removed, atRemoved, removed, i, len) !== 1 || occurrences(added, atAdded, removed, i, len) !== 1) continue;
      for (let k = 0; k < len; k++) {
        usedR[i + k] = 1;
        usedA[j + k] = 1;
        moves[s].set(`left:${removed[i + k].n}`, { side: "right", start: added[j].n, len, first: k === 0 });
        moves[s].set(`right:${added[j + k].n}`, { side: "left", start: removed[i].n, len, first: k === 0 });
      }
    }
  });
  return moves;
}

/** "Moved to lines 40–51" or "Moved from line 12". */
export function moveLabel(end: MoveEnd): string {
  const where = end.len === 1 ? `line ${end.start}` : `lines ${end.start}–${end.start + end.len - 1}`;
  return end.side === "right" ? `Moved to ${where}` : `Moved from ${where}`;
}

/** Cases checked from the console of a check build: `__refrailChecks.moved()` returns the failures. */
export function movedCases(): string[] {
  const line = (kind: " " | "+" | "-", old: number | null, n: number | null, text: string) => ({ kind, old, new: n, text });
  const fn = ["def total(xs):", "    s = 0", "    for x in xs:", "        s += x", "    return s"];
  const diffOf = (hunks: ReturnType<typeof line>[][]) => ({
    sections: [{ oid: null, subject: null, patches: [{ oldPath: "a.py", newPath: "a.py", notes: [], binary: false, hunks: hunks.map((lines) => ({ header: "@@", lines })) }] }],
    combined: true,
    truncated: false,
  });
  const failures: string[] = [];
  const expect = (name: string, got: unknown, want: unknown) => {
    if (JSON.stringify(got) !== JSON.stringify(want)) failures.push(`${name}: ${JSON.stringify(got)} != ${JSON.stringify(want)}`);
  };
  // A function moved down by 20 lines: both ends found, each pointing at the other.
  const moved = movedLines(
    diffOf([fn.map((t, k) => line("-", 2 + k, null, t)), fn.map((t, k) => line("+", null, 20 + k, t))]),
    false,
  )[0];
  expect("moved down", [moved.get("left:2"), moved.get("right:24")], [
    { side: "right", start: 20, len: 5, first: true },
    { side: "left", start: 2, len: 5, first: false },
  ]);
  // Two lines are below the floor.
  const short = movedLines(diffOf([fn.slice(0, 2).map((t, k) => line("-", 2 + k, null, t)), fn.slice(0, 2).map((t, k) => line("+", null, 20 + k, t))]), false)[0];
  expect("too short", short.size, 0);
  // Three short lines are below the character floor.
  const tiny = ["a", "b", "c"];
  expect("too few characters", movedLines(diffOf([tiny.map((t, k) => line("-", 1 + k, null, t)), tiny.map((t, k) => line("+", null, 9 + k, t))]), false)[0].size, 0);
  // The same run added twice is not paired.
  const twice = movedLines(
    diffOf([fn.map((t, k) => line("-", 2 + k, null, t)), [...fn.map((t, k) => line("+", null, 20 + k, t)), line(" ", 30, 25, "x"), ...fn.map((t, k) => line("+", null, 26 + k, t))]]),
    false,
  )[0];
  expect("repeated", twice.size, 0);
  // Reindented: moved only when whitespace is ignored.
  const indented = fn.map((t) => `    ${t}`);
  const reindent = diffOf([fn.map((t, k) => line("-", 2 + k, null, t)), indented.map((t, k) => line("+", null, 20 + k, t))]);
  expect("reindented, whitespace kept", movedLines(reindent, false)[0].size, 0);
  expect("reindented, whitespace ignored", movedLines(reindent, true)[0].size, 10);
  return failures;
}
