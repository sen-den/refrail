import type { ReactNode } from "react";

// A line of code painted in layers: the words a change changed, the syntax colors, the matches of
// a find and the whitespace marks each give ranges with a class, and every run of characters gets
// the classes of the ranges over it. The text itself never changes, so copying gives the line.

/** A range of a line's characters, and the class it gives them. */
export type Paint = [from: number, to: number, cls: string];

/** Each class layer as ranges; `null` or an empty list paints nothing. */
export type Layers = (readonly Paint[] | null | undefined)[];

export function Painted({ text, layers }: { text: string; layers: Layers }): ReactNode {
  let any = false;
  for (const l of layers) if (l && l.length > 0) any = true;
  if (!any) return text;
  // Where a class starts (+1) and ends (-1).
  const marks: [number, number, string][] = [];
  for (const l of layers) {
    if (!l) continue;
    for (const [from, to, cls] of l) {
      const a = Math.max(0, from);
      const b = Math.min(text.length, to);
      if (b <= a) continue;
      marks.push([a, 1, cls], [b, -1, cls]);
    }
  }
  if (marks.length === 0) return text;
  marks.sort((x, y) => x[0] - y[0]);
  const on = new Map<string, number>();
  const parts: ReactNode[] = [];
  let at = 0;
  let k = 0;
  const flush = (to: number) => {
    if (to <= at) return;
    const cls = [...on.keys()].join(" ");
    const piece = text.slice(at, to);
    parts.push(cls ? (
      <span key={at} className={cls}>
        {piece}
      </span>
    ) : (
      piece
    ));
    at = to;
  };
  while (k < marks.length) {
    const here = marks[k][0];
    flush(here);
    for (; k < marks.length && marks[k][0] === here; k++) {
      const [, step, cls] = marks[k];
      const n = (on.get(cls) ?? 0) + step;
      if (n > 0) on.set(cls, n);
      else on.delete(cls);
    }
  }
  flush(text.length);
  return <>{parts}</>;
}

/** Ranges with one class. */
export const paint = (ranges: readonly (readonly [number, number])[] | null | undefined, cls: string): Paint[] | null =>
  ranges && ranges.length > 0 ? ranges.map(([a, b]) => [a, b, cls] as Paint) : null;

/** The matches of a find, the current one marked as such. */
export function hitPaint(ranges: readonly (readonly [number, number])[] | null | undefined, current: number): Paint[] | null {
  if (!ranges || ranges.length === 0) return null;
  return ranges.map(([a, b]) => [a, b, a === current ? "find-hit current" : "find-hit"] as Paint);
}
