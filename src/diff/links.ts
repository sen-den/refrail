/**
 * Lines picked in a diff viewer (a click on a line number, Shift+click for a range) and what is
 * copied from them: a GitHub link to the lines at that side's commit, `path:line`, or their text.
 */

import type { FileDiff, GithubRepo } from "../types";
import type { BlameSide } from "./blame";

/** Lines of one side of one section, by that side's line numbers. */
export type LinePick = { section: number; side: BlameSide; from: number; to: number };

/** A click on line `n` picks it; Shift+click on the same side and section stretches the pick to it. */
export function extendPick(pick: LinePick | null, section: number, side: BlameSide, n: number, shift: boolean): LinePick {
  if (shift && pick && pick.section === section && pick.side === side) {
    const anchor = n < pick.from ? pick.to : pick.from;
    return { section, side, from: Math.min(anchor, n), to: Math.max(anchor, n) };
  }
  return { section, side, from: n, to: n };
}

export function picks(pick: LinePick | null, section: number, side: BlameSide, n: number | null): boolean {
  return !!pick && n !== null && pick.section === section && pick.side === side && n >= pick.from && n <= pick.to;
}

/** `#L12` or `#L12-L20`, as GitHub marks lines. */
function anchor(from: number, to: number): string {
  return from === to ? `#L${from}` : `#L${from}-L${to}`;
}

/**
 * A link to the lines at a commit, never at a branch, so it shows the same lines however the
 * branch moves: https://github.com/{owner}/{name}/blob/{commit}/{path}#L{n}.
 */
export function githubLineLink(repo: GithubRepo, commit: string, path: string, from: number, to: number): string {
  const segments = path.split("/").map(encodeURIComponent).join("/");
  return `https://github.com/${encodeURIComponent(repo.owner)}/${encodeURIComponent(repo.name)}/blob/${commit}/${segments}${anchor(from, to)}`;
}

/** `app/marks.py:12` or `app/marks.py:12-20`. */
export function pathLine(path: string, from: number, to: number): string {
  return from === to ? `${path}:${from}` : `${path}:${from}-${to}`;
}

/** The text of the picked lines the diff holds (a folded diff may lack some), in order. */
export function pickedText(diff: FileDiff, pick: LinePick): string[] {
  const out = new Map<number, string>();
  for (const patch of diff.sections[pick.section]?.patches ?? [])
    for (const hunk of patch.hunks)
      for (const l of hunk.lines) {
        if (l.kind === "\\") continue;
        const n = pick.side === "left" ? (l.kind === "+" ? null : l.old) : l.kind === "-" ? null : l.new;
        if (n !== null && n >= pick.from && n <= pick.to) out.set(n, l.text);
      }
  return [...out.entries()].sort((a, b) => a[0] - b[0]).map(([, text]) => text);
}

/** Cases checked from the console of a check build: `__linkCases()` returns the failures. */
export function linkCases(): string[] {
  const repo = { owner: "team", name: "theta" };
  const cases: [string, string][] = [
    [githubLineLink(repo, "abc123", "app/marks.py", 12, 12), "https://github.com/team/theta/blob/abc123/app/marks.py#L12"],
    [githubLineLink(repo, "abc123", "app/marks.py", 3, 5), "https://github.com/team/theta/blob/abc123/app/marks.py#L3-L5"],
    [githubLineLink(repo, "c0ffee", "docs/a b#c.md", 1, 1), "https://github.com/team/theta/blob/c0ffee/docs/a%20b%23c.md#L1"],
    [githubLineLink(repo, "c0ffee", "тест/файл.py", 2, 2), "https://github.com/team/theta/blob/c0ffee/%D1%82%D0%B5%D1%81%D1%82/%D1%84%D0%B0%D0%B9%D0%BB.py#L2"],
    [pathLine("app/marks.py", 7, 7), "app/marks.py:7"],
    [pathLine("app/marks.py", 7, 9), "app/marks.py:7-9"],
    [JSON.stringify(extendPick({ section: 0, side: "right", from: 10, to: 10 }, 0, "right", 4, true)), JSON.stringify({ section: 0, side: "right", from: 4, to: 10 })],
    [JSON.stringify(extendPick({ section: 0, side: "right", from: 4, to: 10 }, 0, "left", 6, true)), JSON.stringify({ section: 0, side: "left", from: 6, to: 6 })],
  ];
  return cases.filter(([got, want]) => got !== want).map(([got, want]) => `${got} != ${want}`);
}
