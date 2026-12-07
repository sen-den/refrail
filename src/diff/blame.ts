/**
 * The blame column of the diff viewers: which commit wrote each line of each side, how new it is
 * among the commits shown, and what the column writes for it.
 */

import { isoDate } from "../format";
import type { BlameCommit, FileBlame, FileDiff, SectionFile, SideBlame } from "../types";

/** Most sections of a selection with gaps that are blamed (blame::MAX_SECTIONS). */
export const MAX_SECTIONS = 10;

export type BlameSide = "left" | "right";

/** A blamed line under the pointer: its commit and where its card goes. */
export type BlameHover = { commit: number; x: number; y: number };

export type BlameModel = {
  /** Each commit once, however many files and sides it wrote lines of. */
  commits: BlameCommit[];
  /** 0 for the oldest commit shown, 1 for the newest: how strong its band is. */
  age: Float32Array;
  /** 1 for the diff's own commits. */
  own: Uint8Array;
  /** The commit that wrote a line of a section's side, or -1. */
  at: (section: number, side: BlameSide, line: number | null) => number;
};

/** What blame asks about each section: its commit, and the file's path on each side. */
export function sectionFiles(diff: FileDiff): SectionFile[] {
  return diff.sections.map((s) => ({
    oid: s.oid,
    // A rename git did not pair is two patches: the old path from one, the new from the other.
    oldPath: s.patches.find((p) => p.oldPath)?.oldPath ?? null,
    newPath: s.patches.find((p) => p.newPath)?.newPath ?? null,
  }));
}

export function blameModel(sides: SideBlame[], own: ReadonlySet<string>): BlameModel {
  const commits: BlameCommit[] = [];
  const index = new Map<string, number>();
  const lineIndex = (blame: FileBlame | null): Int32Array | null => {
    if (!blame) return null;
    const ids = blame.commits.map((c) => {
      let i = index.get(c.oid);
      if (i === undefined) {
        i = commits.length;
        index.set(c.oid, i);
        commits.push(c);
      }
      return i;
    });
    const end = blame.runs.reduce((m, [start, n]) => Math.max(m, start + n), 1);
    const lines = new Int32Array(end).fill(-1);
    for (const [start, n, c] of blame.runs) lines.fill(ids[c], start, start + n);
    return lines;
  };
  const lines = sides.map((s) => ({ left: lineIndex(s.left), right: lineIndex(s.right) }));
  // By rank rather than by time, so one old commit does not wash out the rest.
  const order = commits.map((_, i) => i).sort((a, b) => (commits[a].time ?? 0) - (commits[b].time ?? 0));
  const age = new Float32Array(commits.length);
  order.forEach((c, rank) => (age[c] = commits.length > 1 ? rank / (commits.length - 1) : 1));
  const mine = new Uint8Array(commits.length);
  commits.forEach((c, i) => (mine[i] = own.has(c.oid) ? 1 : 0));
  return {
    commits,
    age,
    own: mine,
    at: (section, side, line) => {
      const of = lines[section]?.[side];
      if (!of || line === null || line < 1 || line >= of.length) return -1;
      return of[line];
    },
  };
}

/** The column's text for a commit: its day and author. */
export function blameLabel(c: BlameCommit): string {
  return `${c.time === null ? "?" : isoDate(new Date(c.time * 1000))}  ${c.author}`;
}

/**
 * The band behind a commit's lines: the theme's warm tint, stronger the newer it is, as CSS
 * that follows a theme change by itself (a canvas uses blameFill from the theme store).
 */
export function blameShade(age: number): string {
  return `color-mix(in srgb, var(--blame) ${(100 * (0.05 + 0.27 * age)).toFixed(1)}%, transparent)`;
}
