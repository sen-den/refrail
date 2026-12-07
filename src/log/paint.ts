// Draws the commit graph of the visible rows on a canvas, the way the JetBrains log paints it
// (PaintParameters / SimpleGraphCellPainter / HeadNodePainter, scaled from 22 px rows to ours).

import type { Arrow, GraphRow } from "../types";
import { laneColor } from "../branches";

export const ROW_H = 20;
/** JetBrains: 16 px per lane at 22 px rows. */
export const LANE = 14;
/** Space between the row's left edge and the first lane's left edge. */
export const GRAPH_PAD = 3;
/** Space between the graph and the subject. */
export const GRAPH_GAP = 6;
const RADIUS = 3.6;
const HEAD_RADIUS = 5.5;
const HEAD_RING = 1.5;
const LINE_W = 1.5;
/** JetBrains: arrow arms 0.3 of the row height, about 33 degrees off the edge. */
const ARROW_ARM = 0.3 * ROW_H;
const ARROW_COS = Math.sqrt(0.7);
const ARROW_SIN = Math.sqrt(0.3);

/** A lane's color from its id: see branches.ts (a hue per branch, fixed colors for the trunks). */
export function paint(color: number): string {
  return laneColor(color);
}

/** How dim the lanes of other branches get while one is highlighted. */
const DIMMED = 0.22;
const HIGHLIGHT_W = 2.6;

export const laneX = (lane: number) => GRAPH_PAD + lane * LANE + LANE / 2;

/** Width the row's graph takes, so the subject starts right after it. */
export function graphWidth(row: GraphRow): number {
  let lanes = row.width;
  for (const l of row.lines) lanes = Math.max(lanes, Math.ceil((l.from + l.to) / 2) + 1);
  return GRAPH_PAD + lanes * LANE + GRAPH_GAP;
}

/** Distance from a point to the segment (x1, y1)–(x2, y2). */
function toSegment(x: number, y: number, x1: number, y1: number, x2: number, y2: number): number {
  const dx = x2 - x1;
  const dy = y2 - y1;
  const t = dx || dy ? Math.max(0, Math.min(1, ((x - x1) * dx + (y - y1) * dy) / (dx * dx + dy * dy))) : 0;
  return Math.hypot(x - (x1 + t * dx), y - (y1 + t * dy));
}

/**
 * The branch under a point of the row's graph (x from the row's left edge, y from its top): the
 * color id of the nearest dot, edge or arrow within a few pixels, and whether it is an edge
 * (a click on an edge collapses its branch; a click on a dot selects the commit).
 */
export function colorAt(row: GraphRow, x: number, y: number): { color: number; edge: boolean } | null {
  let best: { color: number; edge: boolean; d: number } | null = null;
  const consider = (color: number, edge: boolean, d: number) => {
    if (d <= 4.5 && (!best || d < best.d)) best = { color, edge, d };
  };
  const mid = ROW_H / 2;
  consider(row.color, false, Math.hypot(x - laneX(row.lane), y - mid) - RADIUS + 1.5);
  for (const l of row.lines) {
    consider(l.color, true, toSegment(x, y, laneX(l.from), mid, (laneX(l.from) + laneX(l.to)) / 2, l.up ? 0 : ROW_H));
  }
  for (const a of row.arrows) {
    consider(a.color, true, toSegment(x, y, laneX(a.lane), mid, laneX(a.lane), a.up ? 0 : ROW_H));
  }
  const found = best as { color: number; edge: boolean; d: number } | null;
  return found && { color: found.color, edge: found.edge };
}

/** The arrow under a point of the row (x from the row's left edge, y from its top). */
export function arrowAt(row: GraphRow, x: number, y: number): Arrow | null {
  for (const a of row.arrows) {
    if (Math.abs(x - laneX(a.lane)) <= LANE / 2 && (a.up ? y < ROW_H / 2 + 2 : y > ROW_H / 2 - 2)) return a;
  }
  return null;
}

export type RowBackground = (row: GraphRow) => string;

/**
 * Paints rows `first..` from `rows` (index = row - first) with the top of row `first` at
 * `top` px. The canvas context is already scaled for the device pixel ratio.
 */
export function paintGraph(
  g: CanvasRenderingContext2D,
  rows: (GraphRow | undefined)[],
  top: number,
  background: RowBackground,
  /** A branch's color id to brighten while the others dim, or null. */
  highlight: number | null = null,
  /** A lane's color from its id: the theme in use, unless a preview draws another. */
  laneOf: (color: number) => string = paint,
) {
  g.lineCap = "round";
  g.lineJoin = "round";
  g.lineWidth = LINE_W;
  // Each mark: dimmed when another branch is highlighted, thicker when its own is.
  const mark = (color: number) => {
    g.globalAlpha = highlight === null || color === highlight ? 1 : DIMMED;
    g.lineWidth = highlight !== null && color === highlight ? HIGHLIGHT_W : LINE_W;
  };
  rows.forEach((row, i) => {
    if (!row) return;
    const y0 = top + i * ROW_H;
    const mid = y0 + ROW_H / 2;
    for (const l of row.lines) {
      mark(l.color);
      g.strokeStyle = laneOf(l.color);
      g.setLineDash(l.dotted ? [2, 4] : []);
      g.beginPath();
      g.moveTo(laneX(l.from), mid);
      g.lineTo((laneX(l.from) + laneX(l.to)) / 2, l.up ? y0 : y0 + ROW_H);
      g.stroke();
    }
    g.setLineDash([]);
    for (const a of row.arrows) {
      const x = laneX(a.lane);
      const dir = a.up ? -1 : 1;
      const end = a.up ? y0 + 1 : y0 + ROW_H - 1;
      const tip = mid + dir * (ROW_H / 2 - 3);
      mark(a.color);
      g.strokeStyle = laneOf(a.color);
      g.beginPath();
      g.moveTo(x, mid);
      g.lineTo(x, end);
      // Two arms pointing back from the tip.
      g.moveTo(x, tip);
      g.lineTo(x - ARROW_ARM * ARROW_SIN, tip - dir * ARROW_ARM * ARROW_COS);
      g.moveTo(x, tip);
      g.lineTo(x + ARROW_ARM * ARROW_SIN, tip - dir * ARROW_ARM * ARROW_COS);
      g.stroke();
    }
    const x = laneX(row.lane);
    mark(row.color);
    const color = laneOf(row.color);
    if (row.isHead) {
      // The current commit: a filled circle, a ring of the row's background, a dot.
      circle(g, x, mid, HEAD_RADIUS, color);
      circle(g, x, mid, HEAD_RADIUS - HEAD_RING, background(row));
      circle(g, x, mid, HEAD_RADIUS - 2 * HEAD_RING - 0.3, color);
    } else {
      circle(g, x, mid, RADIUS, color);
    }
  });
  g.globalAlpha = 1;
  g.lineWidth = LINE_W;
}

function circle(g: CanvasRenderingContext2D, x: number, y: number, r: number, fill: string) {
  g.fillStyle = fill;
  g.beginPath();
  g.arc(x, y, r, 0, 2 * Math.PI);
  g.fill();
}
