import { useCallback, useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { charWidth } from "../diff/SideBySide";

// A read-only table of any length: the rows in view drawn, the header and the row numbers kept in
// place, columns as wide as their content up to a limit (a drag on a header's edge widens one),
// numbers right-aligned. A click picks a cell, the arrows move it, Ctrl+C copies it. The CSV view
// and the SQLite view both draw their rows with it; a row not read yet is drawn empty.

const ROW = 22;
const OVERSCAN = 12;
/** Characters a column is sized to at most from its content (the tooltip has the rest). */
const MAX_CHARS = 40;
const MIN_PX = 36;

export type GridColumn = { name: string; numeric: boolean; title?: string };
export type GridCell = { row: number; col: number };

type Props = {
  columns: GridColumn[];
  count: number;
  /** A cell's text; undefined while its row is being read. */
  cell: (row: number, col: number) => string | undefined;
  /** A class of its own for a cell (a NULL, a blob, a cut text). */
  cellClass?: (row: number, col: number) => string | undefined;
  /** What a row's number says: by default its place from 1. */
  rowLabel?: (row: number) => string;
  /** A note on a row that is off (fields missing or extra), shown on its number. */
  rowNote?: (row: number) => string | null;
  /** The cells a find matched, by row, and the one it is at. */
  hits?: Map<number, Set<number>>;
  current?: GridCell | null;
  /** A cell to bring into view and pick; `seq` repeats a request. */
  reveal?: (GridCell & { seq: number }) | null;
  /** The rows in view changed (from, to exclusive), for a view that reads rows as they are needed. */
  onRows?: (from: number, to: number) => void;
  /** The keys of the table are on (its tab shows). */
  active: boolean;
  onCopied?: (what: string) => void;
  /** Rows sampled to size the columns. */
  sample?: number;
  /** Sizes the columns again when it changes: a view that reads rows later bumps it once the first come. */
  sizeKey?: unknown;
};

export default function Grid(props: Props) {
  const { columns, count, cell, cellClass, rowLabel, rowNote, hits, current, reveal, onRows, active, onCopied } = props;
  const scroller = useRef<HTMLDivElement>(null);
  const [view, setView] = useState({ top: 0, height: 0 });
  const [pick, setPick] = useState<GridCell | null>(null);
  const [menu, setMenu] = useState<{ x: number; y: number } | null>(null);
  const [dragged, setDragged] = useState<Map<number, number>>(new Map());
  const charW = charWidth(12.5);

  // Each column as wide as its header and its widest cell among the first rows, within limits.
  const sized = useMemo(() => {
    const sample = Math.min(count, props.sample ?? 200);
    return columns.map((c, col) => {
      let chars = c.name.length + 1;
      for (let r = 0; r < sample; r++) {
        const v = cell(r, col);
        if (v !== undefined) chars = Math.max(chars, Math.min(MAX_CHARS, longestLine(v)));
      }
      return Math.max(MIN_PX, Math.ceil(Math.min(chars, MAX_CHARS) * charW) + 17);
    });
    // Sized when the first rows are there; a later page does not move the columns.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [columns, props.sizeKey, count > 0, charW]);
  const widths = sized.map((w, i) => dragged.get(i) ?? w);
  const lefts: number[] = [];
  let total = 0;
  for (const w of widths) {
    lefts.push(total);
    total += w;
  }
  const numW = Math.max(3, String(count).length) * 8 + 18;

  const measure = useCallback(() => {
    const el = scroller.current;
    if (el) setView({ top: el.scrollTop, height: el.clientHeight });
  }, []);
  useEffect(() => {
    const el = scroller.current;
    if (!el) return;
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(el);
    return () => observer.disconnect();
  }, [measure]);
  const frame = useRef(0);
  const onScroll = () => {
    cancelAnimationFrame(frame.current);
    frame.current = requestAnimationFrame(measure);
  };

  const first = Math.max(0, Math.floor(view.top / ROW) - OVERSCAN);
  const last = Math.min(count, Math.ceil((view.top + view.height) / ROW) + OVERSCAN);
  useEffect(() => {
    if (onRows && last > first) onRows(first, last);
  }, [first, last, onRows]);

  /** Brings a cell into view, below the header and right of the numbers. */
  const show = useCallback(
    (c: GridCell) => {
      const el = scroller.current;
      if (!el) return;
      const y = c.row * ROW;
      const room = el.clientHeight - ROW;
      if (y < el.scrollTop) el.scrollTop = y;
      else if (y + ROW > el.scrollTop + room) el.scrollTop = Math.max(0, y - room / 2);
      const x = lefts[c.col] ?? 0;
      const w = widths[c.col] ?? 0;
      const roomX = el.clientWidth - numW;
      if (x < el.scrollLeft) el.scrollLeft = x;
      else if (x + w > el.scrollLeft + roomX) el.scrollLeft = Math.max(0, x + w - roomX);
    },
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [widths.join(","), numW],
  );

  const seq = reveal?.seq;
  useEffect(() => {
    if (!reveal) return;
    setPick({ row: reveal.row, col: reveal.col });
    show(reveal);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [seq]);

  const copy = (value: string, what: string) => {
    navigator.clipboard.writeText(value);
    onCopied?.(what);
    setMenu(null);
  };
  const rowText = (r: number) => columns.map((_, c) => cell(r, c) ?? "").join("\t");

  // The keys, while the table shows and has the focus: the arrows, Home and End, Page Up and
  // Down move the picked cell; Ctrl+C copies it.
  const onKey = (e: React.KeyboardEvent) => {
    if (!active) return;
    const ctrl = (e.ctrlKey || e.metaKey) && !e.altKey;
    if (ctrl && (e.code === "KeyC" || e.key.toLowerCase() === "c")) {
      if (!pick || (window.getSelection()?.toString() ?? "") !== "") return;
      e.preventDefault();
      copy(cell(pick.row, pick.col) ?? "", "Copied the value");
      return;
    }
    const page = Math.max(1, Math.floor((scroller.current?.clientHeight ?? ROW * 10) / ROW) - 2);
    const moves: Record<string, [number, number]> = {
      ArrowUp: [-1, 0],
      ArrowDown: [1, 0],
      ArrowLeft: [0, -1],
      ArrowRight: [0, 1],
      PageUp: [-page, 0],
      PageDown: [page, 0],
    };
    let next: GridCell | null = null;
    const at = pick ?? { row: 0, col: 0 };
    if (moves[e.key]) {
      const [dr, dc] = moves[e.key];
      next = pick ? { row: at.row + dr, col: at.col + dc } : at;
    } else if (e.key === "Home") next = ctrl ? { row: 0, col: 0 } : { row: at.row, col: 0 };
    else if (e.key === "End") next = ctrl ? { row: count - 1, col: columns.length - 1 } : { row: at.row, col: columns.length - 1 };
    if (!next || count === 0) return;
    e.preventDefault();
    next = { row: clamp(next.row, 0, count - 1), col: clamp(next.col, 0, columns.length - 1) };
    setPick(next);
    show(next);
  };

  useEffect(() => {
    if (!menu) return;
    const close = () => setMenu(null);
    const escape = (e: KeyboardEvent) => e.key === "Escape" && setMenu(null);
    document.addEventListener("mousedown", close);
    document.addEventListener("keydown", escape);
    window.addEventListener("blur", close);
    return () => {
      document.removeEventListener("mousedown", close);
      document.removeEventListener("keydown", escape);
      window.removeEventListener("blur", close);
    };
  }, [menu]);

  // A drag on a header's right edge sets that column's width.
  const resize = (col: number, e: React.MouseEvent) => {
    e.preventDefault();
    e.stopPropagation();
    const from = e.clientX;
    const start = widths[col];
    const move = (m: MouseEvent) => setDragged((d) => new Map(d).set(col, Math.max(MIN_PX, start + m.clientX - from)));
    const up = () => {
      window.removeEventListener("mousemove", move);
      window.removeEventListener("mouseup", up);
    };
    window.addEventListener("mousemove", move);
    window.addEventListener("mouseup", up);
  };

  const rows: ReactNode[] = [];
  for (let r = first; r < last; r++) {
    const note = rowNote?.(r) ?? null;
    const rowHits = hits?.get(r);
    rows.push(
      <div key={r} className={`grid-row${r % 2 ? " odd" : ""}${pick?.row === r ? " picked" : ""}`} style={{ top: (r + 1) * ROW, width: numW + total }}>
        <span className={note ? "grid-num off" : "grid-num"} style={{ width: numW }} title={note ?? undefined}>
          {rowLabel ? rowLabel(r) : r + 1}
        </span>
        {columns.map((c, col) => {
          const v = cell(r, col);
          const own = cellClass?.(r, col);
          const hit = rowHits?.has(col);
          const now = current && current.row === r && current.col === col;
          const cls = ["grid-cell", c.numeric ? "num" : "", own ?? "", hit ? (now ? "hit current" : "hit") : "", pick && pick.row === r && pick.col === col ? "picked" : ""]
            .filter(Boolean)
            .join(" ");
          return (
            <span
              key={col}
              className={cls}
              style={{ left: numW + lefts[col], width: widths[col] }}
              title={v !== undefined && (v.length > MAX_CHARS || v.includes("\n")) ? v : undefined}
              onMouseDown={() => setPick({ row: r, col })}
              onContextMenu={(e) => {
                e.preventDefault();
                setPick({ row: r, col });
                setMenu({ x: e.clientX, y: e.clientY });
              }}
            >
              {v === undefined ? "" : oneLine(v)}
            </span>
          );
        })}
      </div>,
    );
  }

  return (
    <div className="grid-scroll" ref={scroller} onScroll={onScroll} tabIndex={0} onKeyDown={onKey}>
      <div className="grid-content" style={{ height: (count + 1) * ROW + 8, width: numW + total }}>
        <div className="grid-head" style={{ width: numW + total }}>
          <span className="grid-num corner" style={{ width: numW }} />
          {columns.map((c, col) => (
            <span key={col} className={c.numeric ? "grid-th num" : "grid-th"} style={{ left: numW + lefts[col], width: widths[col] }} title={c.title ?? c.name}>
              {c.name}
              <span className="grid-grip" onMouseDown={(e) => resize(col, e)} />
            </span>
          ))}
        </div>
        {rows}
      </div>
      {menu && pick && (
        <div className="context-menu line-menu" style={{ left: Math.min(menu.x, window.innerWidth - 230), top: menu.y }} onMouseDown={(e) => e.stopPropagation()}>
          <button className="menu-item" onClick={() => copy(cell(pick.row, pick.col) ?? "", "Copied the value")}>
            Copy value
          </button>
          <button className="menu-item" title="The row's values, separated by tabs" onClick={() => copy(rowText(pick.row), "Copied the row")}>
            Copy row
          </button>
          <button className="menu-item" onClick={() => copy(columns[pick.col].name, "Copied the column name")}>
            Copy column name
          </button>
        </div>
      )}
    </div>
  );
}

function clamp(n: number, lo: number, hi: number): number {
  return Math.min(hi, Math.max(lo, n));
}

function longestLine(v: string): number {
  if (!v.includes("\n")) return v.length;
  return v.split("\n").reduce((m, l) => Math.max(m, l.length), 0);
}

/** A value with line breaks drawn on one line: each break as ↵. */
function oneLine(v: string): string {
  return v.includes("\n") ? v.replace(/\r?\n/g, " ↵ ") : v;
}
