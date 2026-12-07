/**
 * A file's diff cut into what the viewers draw: the changed words of each line, the changes to
 * step through, and for the side-by-side viewer the blocks its two sides are made of.
 */

import { displayPath } from "../format";
import type { FileDiff, Hunk, Patch } from "../types";
import { blockWords, type Range } from "./words";

/** The changed words of each line of a hunk; null for a line outside a changed pair of runs. */
export function hunkWords(hunk: Hunk): (Range[] | null)[] {
  const out: (Range[] | null)[] = hunk.lines.map(() => null);
  for (const [start, end] of changeRuns(hunk)) {
    const removed: number[] = [];
    const added: number[] = [];
    for (let i = start; i < end; i++) {
      if (hunk.lines[i].kind === "-") removed.push(i);
      else if (hunk.lines[i].kind === "+") added.push(i);
    }
    const words = blockWords(
      removed.map((i) => hunk.lines[i].text),
      added.map((i) => hunk.lines[i].text),
    );
    if (!words) continue;
    removed.forEach((i, k) => (out[i] = words.removed[k]));
    added.forEach((i, k) => (out[i] = words.added[k]));
  }
  return out;
}

/** The runs of removed and added lines of a hunk, [start, end): a change each. */
export function changeRuns(hunk: Hunk): [number, number][] {
  const runs: [number, number][] = [];
  const lines = hunk.lines;
  let i = 0;
  while (i < lines.length) {
    if (lines[i].kind !== "-" && lines[i].kind !== "+") {
      i++;
      continue;
    }
    const start = i;
    // "No newline at end of file" stays inside the run it follows.
    while (i < lines.length && lines[i].kind !== " ") i++;
    runs.push([start, i]);
  }
  return runs;
}

/** The changes of a diff: what F7 steps through. */
export function changeCount(diff: FileDiff): number {
  let n = 0;
  for (const s of diff.sections) for (const p of s.patches) for (const h of p.hunks) n += changeRuns(h).length;
  return n;
}

/** One side's line, with the section of the diff it belongs to (for its blame). */
export type SideLine = { n: number | null; text: string; words: Range[] | null; s: number };

export type ChangeKind = "modify" | "insert" | "delete";

/** What the side-by-side viewer is made of, top to bottom; each block has its rows on both sides. */
export type Block =
  | { kind: "same"; left: SideLine[]; right: SideLine[] }
  | { kind: ChangeKind; left: SideLine[]; right: SideLine[] }
  /** Unchanged lines left out between two hunks, and the hunk header's context. */
  | { kind: "fold"; hidden: number; context: string }
  /** A commit of a selection with gaps, a file of the patch, or a note such as "Binary file". */
  | { kind: "head"; hash: string | null; text: string; note: string }
  /** Empty rows on the shorter side, so that a commit's header starts level on both. */
  | { kind: "pad"; left: number; right: number };

export function rowsOf(b: Block): [number, number] {
  if (b.kind === "pad") return [b.left, b.right];
  return b.kind === "fold" || b.kind === "head" ? [1, 1] : [b.left.length, b.right.length];
}

export function isChange(b: Block): b is Extract<Block, { kind: ChangeKind }> {
  return b.kind === "modify" || b.kind === "insert" || b.kind === "delete";
}

function patchName(p: Patch): string {
  return p.oldPath && p.newPath && p.oldPath !== p.newPath
    ? `${displayPath(p.oldPath)} → ${displayPath(p.newPath)}`
    : displayPath(p.newPath ?? p.oldPath ?? "");
}

/** The function or class git names after a hunk's line numbers. */
function hunkContext(header: string): string {
  const at = header.indexOf("@@", 2);
  return at < 0 ? "" : header.slice(at + 2).trim();
}

function hunkBlocks(hunk: Hunk, s: number, push: (b: Block) => void) {
  const words = hunkWords(hunk);
  const runs = changeRuns(hunk);
  let i = 0;
  const side = (k: number): SideLine => {
    const l = hunk.lines[k];
    return { n: l.kind === "+" ? l.new : l.old, text: l.text, words: words[k], s };
  };
  for (const [start, end] of [...runs, [hunk.lines.length, hunk.lines.length] as [number, number]]) {
    if (i < start) {
      const same = hunk.lines.slice(i, start).filter((l) => l.kind === " ");
      if (same.length > 0)
        push({
          kind: "same",
          left: same.map((l) => ({ n: l.old, text: l.text, words: null, s })),
          right: same.map((l) => ({ n: l.new, text: l.text, words: null, s })),
        });
    }
    if (start < end) {
      const left: SideLine[] = [];
      const right: SideLine[] = [];
      for (let k = start; k < end; k++) {
        if (hunk.lines[k].kind === "-") left.push(side(k));
        else if (hunk.lines[k].kind === "+") right.push(side(k));
      }
      const kind: ChangeKind = left.length === 0 ? "insert" : right.length === 0 ? "delete" : "modify";
      push({ kind, left, right });
    }
    i = end;
  }
}

/** The side-by-side blocks of a diff: headers, folds between hunks, unchanged runs and changes. */
export function sideBlocks(diff: FileDiff): Block[] {
  const blocks: Block[] = [];
  let left = 0;
  let right = 0;
  const push = (b: Block) => {
    const [l, r] = rowsOf(b);
    left += l;
    right += r;
    blocks.push(b);
  };
  diff.sections.forEach((section, s) => {
    if (left !== right) push({ kind: "pad", left: Math.max(0, right - left), right: Math.max(0, left - right) });
    if (section.oid) push({ kind: "head", hash: section.oid.slice(0, 8), text: section.subject ?? "", note: "" });
    for (const patch of section.patches) {
      if (section.patches.length > 1 || patch.notes.length > 0)
        push({ kind: "head", hash: null, text: patchName(patch), note: patch.notes.join(" · ") });
      if (patch.binary) push({ kind: "head", hash: null, text: "", note: "Binary file; no text diff." });
      else if (patch.hunks.length === 0) push({ kind: "head", hash: null, text: "", note: "No changes to the content." });
      let lastOld = 0;
      for (const hunk of patch.hunks) {
        const firstOld = hunk.lines.find((l) => l.old !== null)?.old ?? null;
        if (firstOld !== null && firstOld - lastOld > 1) push({ kind: "fold", hidden: firstOld - lastOld - 1, context: hunkContext(hunk.header) });
        hunkBlocks(hunk, s, push);
        for (const l of hunk.lines) if (l.old !== null) lastOld = l.old;
      }
    }
  });
  return blocks;
}
