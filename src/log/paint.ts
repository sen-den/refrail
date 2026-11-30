// Draws the commit graph of the visible rows on a canvas, the way the JetBrains log paints it
// (PaintParameters / SimpleGraphCellPainter / HeadNodePainter, scaled from 22 px rows to ours).

import type { Arrow, GraphRow } from "../types";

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

// Lane colors for the dark theme. Branch colors are ids (13 * the name's Java hashCode, as in
// JetBrains), mapped to this list; the order puts dev on the olive and the next ones on hues
// that stay apart.
export const PALETTE = [
  "#5b8ad6", // blue
  "#a3a84a", // olive (dev)
  "#c98257", // amber
  "#4ea79a", // teal
  "#a77fd6", // violet
  "#d0708c", // rose
  "#68ab6c", // green
  "#c9a53f", // gold
  "#7189cf", // indigo
  "#bd6b5f", // brick
  "#4aa2c4", // cyan
  "#5f86c7", // steel blue
];

export function paint(color: number): string {
  const n = PALETTE.length;
  return PALETTE[((color % n) + n) % n];
}

export const laneX = (lane: number) => GRAPH_PAD + lane * LANE + LANE / 2;

/** Width the row's graph takes, so the subject starts right after it. */
export function graphWidth(row: GraphRow): number {
  let lanes = row.width;
  for (const l of row.lines) lanes = Math.max(lanes, Math.ceil((l.from + l.to) / 2) + 1);
  return GRAPH_PAD + lanes * LANE + GRAPH_GAP;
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
) {
  g.lineCap = "round";
  g.lineJoin = "round";
  g.lineWidth = LINE_W;
  rows.forEach((row, i) => {
    if (!row) return;
    const y0 = top + i * ROW_H;
    const mid = y0 + ROW_H / 2;
    for (const l of row.lines) {
      g.strokeStyle = paint(l.color);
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
      g.strokeStyle = paint(a.color);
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
    const color = paint(row.color);
    if (row.isHead) {
      // The current commit: a filled circle, a ring of the row's background, a dot.
      circle(g, x, mid, HEAD_RADIUS, color);
      circle(g, x, mid, HEAD_RADIUS - HEAD_RING, background(row));
      circle(g, x, mid, HEAD_RADIUS - 2 * HEAD_RING - 0.3, color);
    } else {
      circle(g, x, mid, RADIUS, color);
    }
  });
}

function circle(g: CanvasRenderingContext2D, x: number, y: number, r: number, fill: string) {
  g.fillStyle = fill;
  g.beginPath();
  g.arc(x, y, r, 0, 2 * Math.PI);
  g.fill();
}
