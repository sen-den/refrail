import { useCallback, useEffect, useImperativeHandle, useLayoutEffect, useMemo, useRef, useState, type ReactNode, type Ref } from "react";
import type { FileDiff } from "../types";
import { blameLabel, type BlameHover, type BlameModel, type BlameSide } from "./blame";
import { blameFill, useTheme } from "../theme/store";
import { BlameGrip, useBlameWidth } from "./blameWidth";
import { isChange, rowsOf, sideBlocks, type Block, type SideLine } from "./blocks";
import { picks, type LinePick } from "./links";
import { moveLabel, type MoveEnd, type Moves } from "./moved";
import { ReviewMark, type ReviewMarks } from "./review";
import { hitPaint, paint, Painted, type Layers, type Paint } from "../paint";
import { START, tokenizeLine, wsPaint, type Lang } from "../syntax";
import Stripe, { type StripeMark } from "../Stripe";
import type { Range } from "./words";

/** A click (or, with `menu`, a right-click) on a line number of a section's side. */
export type NumberHandler = (section: number, side: BlameSide, n: number, e: { clientX: number; clientY: number; shiftKey: boolean }, menu: boolean) => void;

// The side-by-side viewer, after PyCharm's: the old file on the left, the new one on the right,
// each in its own scrolling pane. The pane you scroll leads and the other follows, so that the
// same place shows on both sides; between them a canvas draws both line numbers and the bands
// joining each change to its other side, and with blame on, who wrote each line beside its
// number. Rows have one height, so positions are arithmetic and only the rows in view are drawn.

/** Row height, as the unified view's line height. */
export const LINE = 19;
/** Rows drawn above and below the visible ones. */
const OVERSCAN = 12;
/** Space under the last row. */
const PAD = 24;

export type SplitHandle = {
  /** Scrolls to the next (1) or previous (-1) change. */
  step: (by: 1 | -1) => void;
  /** Scrolls a side to a section's line, a third of the way down, outlining it unless `flash` is false. */
  reveal: (side: BlameSide, section: number, n: number, flash?: boolean) => void;
  /** Where a section's line is, in pixels down the right side (a left line where it shows against the right). */
  y: (side: BlameSide, section: number, n: number) => number;
  /** How far the right side is scrolled. */
  top: () => number;
};

/** A change's mark on the stripe: PyCharm's blue, green and grey, as readable as the file list's. */
const STRIPE_COLOR = { modify: "--modified", insert: "--added", delete: "--deleted" };

/** The matches of a find, by `side:section:line`, and the current one. */
export type SplitFind = { hits: Map<string, Range[]>; current: { key: string; from: number } | null };

type Side = "left" | "right";
type RowRef = { block: number; line: SideLine | null };

type Layout = {
  blocks: Block[];
  /** Each block's first row and number of rows, per side. */
  top: Record<Side, Int32Array>;
  size: Record<Side, Int32Array>;
  rows: Record<Side, RowRef[]>;
  /** The blocks that are changes, in order. */
  changes: number[];
  /** Digits of the biggest line number, and the longest line of each side in characters. */
  digits: number;
  chars: Record<Side, number>;
};

/** A tab counts as four characters, as `tab-size` draws it. */
const charsOf = (t: string) => t.length + 3 * (t.split("\t").length - 1);

function layoutOf(blocks: Block[]): Layout {
  const n = blocks.length;
  const lay: Layout = {
    blocks,
    top: { left: new Int32Array(n), right: new Int32Array(n) },
    size: { left: new Int32Array(n), right: new Int32Array(n) },
    rows: { left: [], right: [] },
    changes: [],
    digits: 3,
    chars: { left: 0, right: 0 },
  };
  let biggest = 0;
  blocks.forEach((b, i) => {
    const [l, r] = rowsOf(b);
    lay.top.left[i] = lay.rows.left.length;
    lay.top.right[i] = lay.rows.right.length;
    lay.size.left[i] = l;
    lay.size.right[i] = r;
    if (isChange(b)) lay.changes.push(i);
    if (b.kind === "fold" || b.kind === "head" || b.kind === "pad") {
      for (let k = 0; k < l; k++) lay.rows.left.push({ block: i, line: null });
      for (let k = 0; k < r; k++) lay.rows.right.push({ block: i, line: null });
      return;
    }
    for (const [side, lines] of [["left", b.left], ["right", b.right]] as const)
      for (const line of lines) {
        lay.rows[side].push({ block: i, line });
        biggest = Math.max(biggest, line.n ?? 0);
        lay.chars[side] = Math.max(lay.chars[side], charsOf(line.text));
      }
  });
  lay.digits = Math.max(3, String(biggest).length);
  return lay;
}

/**
 * Where a point of one side (pixels from the top) is on the other: inside a block, at the same
 * share of the other side's rows; past every block, as far past the other side's last.
 */
function across(y: number, lay: Layout, from: Side): number {
  const to: Side = from === "left" ? "right" : "left";
  const n = lay.blocks.length;
  if (n === 0) return y;
  const row = y / LINE;
  const tops = lay.top[from];
  // The last block starting at or before the point.
  let lo = 0;
  let hi = n - 1;
  while (lo < hi) {
    const mid = (lo + hi + 1) >> 1;
    if (tops[mid] <= row) lo = mid;
    else hi = mid - 1;
  }
  const i = lo;
  const start = tops[i];
  const size = lay.size[from][i];
  if (row < start) return y;
  if (row < start + size) return (lay.top[to][i] + ((row - start) / size) * lay.size[to][i]) * LINE;
  return (lay.top[to][i] + lay.size[to][i] + (row - start - size)) * LINE;
}

let measured: number | null = null;
/** The width of a character of the code font at the viewer's size. */
export function charWidth(size: number): number {
  if (measured === null) {
    const ctx = document.createElement("canvas").getContext("2d");
    const mono = getComputedStyle(document.documentElement).getPropertyValue("--mono") || "monospace";
    if (ctx) ctx.font = `12.5px ${mono}`;
    measured = ctx ? ctx.measureText("0000000000").width / 10 : 7.5;
  }
  return (measured * size) / 12.5;
}

/** A line's text with its changed words marked, and other layers (matches of a find) over them. */
export function Marked({ text, words, extra = [] }: { text: string; words: [number, number][] | null; extra?: Layers }) {
  return <Painted text={text} layers={[paint(words, "w"), ...extra]} />;
}

const plural = (n: number, one: string, many: string) => `${n.toLocaleString("en-US")} ${n === 1 ? one : many}`;

type Props = {
  diff: FileDiff;
  /** What each side is: "3f2a1b9c^" and "3f2a1b9c", or a base and a branch. */
  titles: [string, string];
  /** A fold was clicked: show the whole file. */
  onExpand: () => void;
  /** Who wrote each line, when blame is on and read. */
  blame: BlameModel | null;
  onBlameHover: (h: BlameHover | null) => void;
  onBlamePick: (commit: number, alt: boolean) => void;
  /** The lines picked on their numbers, marked on both the numbers and the rows. */
  pick: LinePick | null;
  onNumber: NumberHandler;
  /** Lines moved within the file, and a click on a moved run's tag. */
  moves: Moves;
  onMove: (section: number, end: MoveEnd) => void;
  /** The pull request's review threads at their lines. */
  review?: ReviewMarks | null;
  /** The matches of the find bar, when it is open. */
  find?: SplitFind | null;
  /** The file's language when syntax colors are on, and whether spaces and tabs show. */
  lang?: Lang | null;
  ws?: boolean;
  ref?: Ref<SplitHandle>;
};

/** A label cut to fit a width, with an ellipsis. */
function fit(ctx: CanvasRenderingContext2D, text: string, width: number): string {
  if (ctx.measureText(text).width <= width) return text;
  let lo = 0;
  let hi = text.length;
  while (lo < hi) {
    const mid = (lo + hi + 1) >> 1;
    if (ctx.measureText(`${text.slice(0, mid)}…`).width <= width) lo = mid;
    else hi = mid - 1;
  }
  return `${text.slice(0, lo)}…`;
}

/** A line of one side: marked when picked, violet with a tag at its first line when moved. */
function SideRow({ kind, line, side, style, pick, moves, onMove, flash, review, hits, current, syntax, ws }: {
  kind: string;
  line: SideLine;
  side: Side;
  style: { top: number };
  pick: LinePick | null;
  moves: Moves;
  onMove: (section: number, end: MoveEnd) => void;
  /** Outlined for a moment: the line a moved run's tag went to. */
  flash: boolean;
  review: ReviewMarks | null;
  hits: Range[] | undefined;
  /** Where the current match starts, when it is on this line; else -1. */
  current: number;
  syntax: Paint[] | undefined;
  ws: boolean;
}) {
  const end = kind !== "same" && line.n !== null ? moves[line.s]?.get(`${side}:${line.n}`) : undefined;
  const at = review && line.s === 0 && line.n !== null ? `${side}:${line.n}` : null;
  const threads = at ? (review?.at.get(at) ?? []) : [];
  const ranged = at !== null && !!review?.range.has(at);
  const cls = `sr ${kind}${end ? " moved" : ""}${picks(pick, line.s, side, line.n) ? " picked" : ""}${flash ? " flash" : ""}${ranged ? " rv-range" : ""}`;
  return (
    <div className={cls} style={style} title={end ? moveLabel(end) : undefined}>
      <Marked text={line.text} words={end ? null : line.words} extra={[syntax, ws ? wsPaint(line.text) : null, hitPaint(hits, current)]} />
      {end?.first && (
        <button className="mv-tag" title="Go to the other end" onClick={() => onMove(line.s, end)}>
          {moveLabel(end)} ↗
        </button>
      )}
      {threads.length > 0 && review && <ReviewMark threads={threads} onOpen={review.onOpen} />}
    </div>
  );
}

export default function SideBySide({ diff, titles, onExpand, blame, onBlameHover, onBlamePick, pick, onNumber, moves, onMove, review = null, find = null, lang = null, ws = false, ref }: Props) {
  const lay = useMemo(() => layoutOf(sideBlocks(diff)), [diff]);
  /** Each side's rows colored in order; a fold or a heading starts afresh. */
  const colors = useMemo(() => {
    if (!lang) return null;
    const out: Record<Side, Paint[][]> = { left: [], right: [] };
    for (const side of ["left", "right"] as const) {
      let state = START;
      lay.rows[side].forEach((row, r) => {
        if (!row.line) {
          if (lay.blocks[row.block].kind !== "pad") state = START;
          return;
        }
        const [p, next] = tokenizeLine(row.line.text, lang, state);
        state = next;
        out[side][r] = p;
      });
    }
    return out;
  }, [lay, lang]);
  /** Each numbered line's row, by `side:section:line`. */
  const rowIndex = useMemo(() => {
    const at = new Map<string, number>();
    for (const side of ["left", "right"] as const)
      lay.rows[side].forEach((row, r) => {
        if (row.line && row.line.n !== null) at.set(`${side}:${row.line.s}:${row.line.n}`, r);
      });
    return at;
  }, [lay]);
  const panes = { left: useRef<HTMLDivElement>(null), right: useRef<HTMLDivElement>(null) };
  const gutter = useRef<HTMLCanvasElement>(null);
  const box = useRef<HTMLDivElement>(null);
  /** The pane the reader scrolls; the other follows it. */
  const lead = useRef<Side>("left");
  const [view, setView] = useState({ left: 0, right: 0, height: 0 });
  const frame = useRef(0);
  /** The line a moved run's tag went to, outlined while its animation runs; `at` restarts it on a second jump. */
  const [glow, setGlow] = useState<{ side: Side; s: number; n: number; at: number } | null>(null);
  useEffect(() => {
    if (!glow) return;
    const timer = setTimeout(() => setGlow(null), 1200);
    return () => clearTimeout(timer);
  }, [glow]);

  const charW = charWidth(12.5);
  const numW = Math.ceil(lay.digits * charWidth(11.5) + 16);
  /** Each side's blame column, at the gutter's outer edges. */
  const blameWidth = useBlameWidth();
  const blameW = blame ? blameWidth : 0;
  const gutterW = numW * 2 + 40 + blameW * 2;

  /** The blamed commit under a point of the gutter, or -1. */
  const blameAt = (clientX: number, clientY: number): number => {
    const canvas = gutter.current;
    if (!blame || !canvas) return -1;
    const box = canvas.getBoundingClientRect();
    const x = clientX - box.left;
    const side: BlameSide | null = x < blameW ? "left" : x >= box.width - blameW ? "right" : null;
    if (!side) return -1;
    const line = lay.rows[side][Math.floor((clientY - box.top + view[side]) / LINE)]?.line;
    return line ? blame.at(line.s, side, line.n) : -1;
  };

  /** The numbered line under a point of the gutter's number columns. */
  const numberAt = (clientX: number, clientY: number): { side: BlameSide; line: SideLine } | null => {
    const canvas = gutter.current;
    if (!canvas) return null;
    const box = canvas.getBoundingClientRect();
    const x = clientX - box.left;
    const side: BlameSide | null = x >= blameW && x < blameW + numW ? "left" : x >= box.width - blameW - numW && x < box.width - blameW ? "right" : null;
    if (!side) return null;
    const line = lay.rows[side][Math.floor((clientY - box.top + view[side]) / LINE)]?.line;
    return line && line.n !== null ? { side, line } : null;
  };

  const read = useCallback(() => {
    frame.current = 0;
    const l = panes.left.current;
    const r = panes.right.current;
    if (l && r) setView({ left: l.scrollTop, right: r.scrollTop, height: l.clientHeight });
    // The refs are stable.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);
  const schedule = useCallback(() => {
    if (!frame.current) frame.current = requestAnimationFrame(read);
  }, [read]);
  useEffect(() => () => cancelAnimationFrame(frame.current), []);

  /** Moves the other pane to where the leading one is: the point at the same share of each viewport. */
  const follow = (from: Side) => {
    const a = panes[from].current;
    const b = panes[from === "left" ? "right" : "left"].current;
    if (!a || !b) return;
    const maxA = a.scrollHeight - a.clientHeight;
    const maxB = b.scrollHeight - b.clientHeight;
    // At the top the point is the viewport's top edge, at the bottom its bottom edge.
    const at = maxA > 0 ? (a.scrollTop * a.scrollHeight) / maxA : 0;
    const there = across(at, lay, from);
    b.scrollTop = maxB > 0 ? (there * maxB) / b.scrollHeight : 0;
    b.scrollLeft = a.scrollLeft;
  };

  const onScroll = (side: Side) => () => {
    if (lead.current === side) follow(side);
    schedule();
  };
  const leadBy = (side: Side) => () => {
    lead.current = side;
  };

  // A new diff starts at the top.
  useLayoutEffect(() => {
    for (const p of [panes.left.current, panes.right.current]) if (p) p.scrollTo(0, 0);
    lead.current = "left";
    read();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [lay]);

  useEffect(() => {
    const el = box.current;
    if (!el) return;
    const observer = new ResizeObserver(schedule);
    observer.observe(el);
    return () => observer.disconnect();
  }, [schedule]);

  useImperativeHandle(
    ref,
    () => ({
      step(by) {
        const l = panes.left.current;
        if (!l || lay.changes.length === 0) return;
        const third = l.clientHeight / 3;
        // The change a third of the way down is the current one.
        const here = l.scrollTop + third;
        const tops = lay.changes.map((i) => lay.top.left[i] * LINE);
        const target = by > 0 ? tops.find((t) => t > here + 1) : [...tops].reverse().find((t) => t < here - 1);
        if (target === undefined) return;
        lead.current = "left";
        l.scrollTop = target - third;
      },
      reveal(side, section, n, flash = true) {
        const pane = panes[side].current;
        const r = rowIndex.get(`${side}:${section}:${n}`) ?? -1;
        if (!pane || r < 0) return;
        lead.current = side;
        pane.scrollTop = r * LINE - pane.clientHeight / 3;
        if (flash) setGlow({ side, s: section, n, at: Date.now() });
      },
      y(side, section, n) {
        const r = rowIndex.get(`${side}:${section}:${n}`) ?? 0;
        return side === "right" ? r * LINE : across(r * LINE, lay, "left");
      },
      top() {
        return panes.right.current?.scrollTop ?? 0;
      },
    }),
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [lay, rowIndex],
  );

  // The stripe: each change where it is on the right side, and the lines with a match.
  const findHits = find?.hits;
  const findCurrent = find?.current?.key;
  const stripeMarks = useMemo(() => {
    const out: StripeMark[] = [];
    for (const i of lay.changes)
      out.push({ top: lay.top.right[i] * LINE, height: lay.size.right[i] * LINE, color: STRIPE_COLOR[lay.blocks[i].kind as "modify" | "insert" | "delete"] });
    if (!findHits || findHits.size === 0) return out;
    let current: StripeMark | null = null;
    for (const side of ["left", "right"] as const)
      lay.rows[side].forEach((row, r) => {
        const l = row.line;
        // An unchanged line shows on both sides; its right one is enough.
        if (!l || l.n === null || (side === "left" && lay.blocks[row.block].kind === "same")) return;
        const key = `${side}:${l.s}:${l.n}`;
        if (!findHits.has(key)) return;
        const mark = { top: side === "right" ? r * LINE : across(r * LINE, lay, "left"), height: LINE, color: "--hit" };
        if (key === findCurrent) current = { ...mark, color: "--hit-current" };
        else out.push(mark);
      });
    if (current) out.push(current);
    return out;
  }, [lay, findHits, findCurrent]);

  // The gutter: both sides' line numbers and the bands between them, drawn again on a theme change.
  const theme = useTheme();
  useEffect(() => {
    const canvas = gutter.current;
    if (!canvas) return;
    const dpr = window.devicePixelRatio || 1;
    const w = canvas.clientWidth;
    const h = canvas.clientHeight;
    if (canvas.width !== Math.round(w * dpr) || canvas.height !== Math.round(h * dpr)) {
      canvas.width = Math.round(w * dpr);
      canvas.height = Math.round(h * dpr);
    }
    const ctx = canvas.getContext("2d");
    if (!ctx) return;
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    ctx.clearRect(0, 0, w, h);
    const css = getComputedStyle(canvas);
    const color = (name: string) => css.getPropertyValue(name).trim();
    // Left to right: left blame, left numbers, the bands, right numbers, right blame.
    const L = blameW;
    const x0 = L + numW;
    const x1 = w - L - numW;
    const xm = (x0 + x1) / 2;
    for (let i = 0; i < lay.blocks.length; i++) {
      const b = lay.blocks[i];
      if (b.kind === "same" || b.kind === "pad") continue;
      const l1 = lay.top.left[i] * LINE - view.left;
      const l2 = l1 + lay.size.left[i] * LINE;
      const r1 = lay.top.right[i] * LINE - view.right;
      const r2 = r1 + lay.size.right[i] * LINE;
      if ((l2 < 0 && r2 < 0) || (l1 > h && r1 > h)) continue;
      ctx.fillStyle = color(`--sbs-${b.kind}`);
      ctx.fillRect(L, l1, numW, l2 - l1);
      ctx.fillRect(x1, r1, numW, r2 - r1);
      ctx.beginPath();
      ctx.moveTo(x0, l1);
      ctx.bezierCurveTo(xm, l1, xm, r1, x1, r1);
      ctx.lineTo(x1, r2);
      ctx.bezierCurveTo(xm, r2, xm, l2, x0, l2);
      ctx.closePath();
      ctx.fill();
      if (!isChange(b)) continue;
      // The band's edges, and a line where one side has nothing.
      ctx.strokeStyle = color(`--sbs-${b.kind}-edge`);
      ctx.lineWidth = 1;
      ctx.beginPath();
      ctx.moveTo(L, l1 + 0.5);
      ctx.lineTo(x0, l1 + 0.5);
      ctx.bezierCurveTo(xm, l1 + 0.5, xm, r1 + 0.5, x1, r1 + 0.5);
      ctx.lineTo(w - L, r1 + 0.5);
      ctx.moveTo(L, l2 - 0.5);
      ctx.lineTo(x0, l2 - 0.5);
      ctx.bezierCurveTo(xm, l2 - 0.5, xm, r2 - 0.5, x1, r2 - 0.5);
      ctx.lineTo(w - L, r2 - 0.5);
      ctx.stroke();
    }
    const mono = getComputedStyle(document.documentElement).getPropertyValue("--mono") || "monospace";
    ctx.textBaseline = "middle";
    const faint = color("--faint");
    const muted = color("--muted");
    if (blame) {
      // Each run of lines from one commit: a band by its age, its day and author at the top
      // (or at the top of the view, when the run starts above it).
      ctx.font = `11px ${mono}`;
      ctx.textAlign = "left";
      const link = color("--link");
      for (const [side, x] of [["left", 0], ["right", w - L]] as const) {
        const rows = lay.rows[side];
        const top = view[side];
        const from = Math.max(0, Math.floor(top / LINE));
        const end = Math.min(rows.length, Math.ceil((top + h) / LINE));
        const owner = (r: number) => {
          const line = rows[r]?.line;
          return line ? blame.at(line.s, side, line.n) : -1;
        };
        for (let r = from; r < end; r++) {
          const c = owner(r);
          if (c < 0) continue;
          const y = r * LINE - top;
          ctx.fillStyle = blameFill(theme, blame.age[c]);
          ctx.fillRect(x + 1, y, L - 2, LINE);
          if (r > from && owner(r - 1) === c) continue;
          ctx.fillStyle = blame.own[c] ? link : muted;
          ctx.fillText(fit(ctx, blameLabel(blame.commits[c]), L - 12), x + 6, y + LINE / 2 + 0.5);
        }
      }
    }
    ctx.font = `11.5px ${mono}`;
    ctx.textAlign = "right";
    const picked = color("--sbs-picked");
    for (const [side, x] of [["left", x0 - 7], ["right", w - L - 7]] as const) {
      const rows = lay.rows[side];
      const top = view[side];
      const end = Math.min(rows.length, Math.ceil((top + h) / LINE));
      for (let r = Math.max(0, Math.floor(top / LINE)); r < end; r++) {
        const line = rows[r].line;
        const n = line?.n;
        if (n === undefined || n === null) continue;
        if (line && picks(pick, line.s, side, n)) {
          ctx.fillStyle = picked;
          ctx.fillRect(side === "left" ? L : x1, r * LINE - top, numW, LINE);
        }
        ctx.fillStyle = lay.blocks[rows[r].block].kind === "same" ? faint : muted;
        ctx.fillText(String(n), x, r * LINE - top + LINE / 2 + 0.5);
      }
    }
  }, [lay, view, numW, blame, blameW, pick, theme]);

  const rowsOfSide = (side: Side) => {
    const rows = lay.rows[side];
    const top = view[side];
    const from = Math.max(0, Math.floor(top / LINE) - OVERSCAN);
    const to = Math.min(rows.length, Math.ceil((top + view.height) / LINE) + OVERSCAN);
    const out: ReactNode[] = [];
    for (let r = from; r < to; r++) {
      const row = rows[r];
      const b = lay.blocks[row.block];
      const style = { top: r * LINE };
      if (b.kind === "pad") out.push(<div key={r} className="sr pad" style={style} />);
      else if (b.kind === "fold")
        out.push(
          <div key={r} className="sr fold" style={style} title="Show the whole file" onClick={onExpand}>
            ⋯ {plural(b.hidden, "unchanged line", "unchanged lines")}
            {b.context && <span className="sr-context">{b.context}</span>}
          </div>,
        );
      else if (b.kind === "head")
        out.push(
          <div key={r} className="sr head" style={style}>
            {b.hash && <span className="hash">{b.hash}</span>}
            {b.text && <span>{b.text}</span>}
            {b.note && <span className="sr-note">{b.note}</span>}
          </div>,
        );
      else {
        const line = row.line!;
        const flash = glow !== null && glow.side === side && glow.s === line.s && glow.n === line.n;
        const key = `${side}:${line.s}:${line.n}`;
        out.push(
          <SideRow
            key={flash ? `${r}@${glow?.at}` : r}
            kind={b.kind}
            line={line}
            side={side}
            style={style}
            pick={pick}
            moves={moves}
            onMove={onMove}
            flash={flash}
            review={review}
            hits={find?.hits.get(key)}
            current={find?.current?.key === key ? find.current.from : -1}
            syntax={colors?.[side][r]}
            ws={ws}
          />,
        );
      }
    }
    // Where a change has no lines on this side, a line marks its place.
    for (const i of lay.changes) {
      const at = lay.top[side][i];
      if (lay.size[side][i] === 0 && at >= from && at <= to)
        out.push(<div key={`gap${i}`} className={`sr-gap ${lay.blocks[i].kind}`} style={{ top: at * LINE }} />);
    }
    return out;
  };

  const pane = (side: Side) => (
    <div
      className="sbs-pane"
      ref={panes[side]}
      tabIndex={0}
      onScroll={onScroll(side)}
      onWheel={leadBy(side)}
      onPointerDown={leadBy(side)}
      onKeyDown={leadBy(side)}
    >
      <div className="sbs-content" style={{ height: lay.rows[side].length * LINE + PAD, width: `max(100%, ${Math.ceil(lay.chars[side] * charW) + 32}px)` }}>
        {rowsOfSide(side)}
      </div>
    </div>
  );

  return (
    <div className="sbs-view">
      <div className="sbs-titles" style={{ gridTemplateColumns: `1fr ${gutterW}px 1fr 11px` }}>
        <span title={titles[0]}>{titles[0]}</span>
        <span />
        <span title={titles[1]}>{titles[1]}</span>
        <span />
      </div>
      <div className="sbs" ref={box} style={{ gridTemplateColumns: `1fr ${gutterW}px 1fr 11px` }}>
        {pane("left")}
        <div className="sbs-gutter">
          <canvas
            ref={gutter}
            onWheel={(e) => {
              lead.current = "left";
              panes.left.current?.scrollBy(e.deltaX, e.deltaY);
            }}
            onMouseMove={(e) => {
              const c = blameAt(e.clientX, e.clientY);
              e.currentTarget.style.cursor = c >= 0 || numberAt(e.clientX, e.clientY) ? "pointer" : "";
              onBlameHover(c >= 0 ? { commit: c, x: e.clientX, y: e.clientY } : null);
            }}
            onMouseLeave={() => onBlameHover(null)}
            onClick={(e) => {
              const c = blameAt(e.clientX, e.clientY);
              if (c >= 0) return onBlamePick(c, e.altKey);
              const at = numberAt(e.clientX, e.clientY);
              if (at) onNumber(at.line.s, at.side, at.line.n!, e, false);
            }}
            onContextMenu={(e) => {
              const at = numberAt(e.clientX, e.clientY);
              if (!at) return;
              e.preventDefault();
              onNumber(at.line.s, at.side, at.line.n!, e, true);
            }}
          />
          {blame && (
            <>
              <BlameGrip style={{ left: blameW - 5, right: "auto" }} />
              <BlameGrip dir={-1} style={{ right: blameW - 5 }} />
            </>
          )}
        </div>
        {pane("right")}
        <Stripe
          total={lay.rows.right.length * LINE + PAD}
          marks={stripeMarks}
          title="The changes (and the matches of a find) over the whole file; click to go there"
          onPick={(y) => {
            const p = panes.right.current;
            if (!p) return;
            lead.current = "right";
            p.scrollTop = Math.max(0, y - p.clientHeight / 2);
          }}
        />
      </div>
    </div>
  );
}
