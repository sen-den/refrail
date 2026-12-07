/**
 * The blame column's width, one for every viewer (the Files tab and both diff viewers). It is
 * dragged by the column's edge, as the side panels are, and kept between runs. The unified diff
 * reads it from the CSS variable `--blame-w`; the others re-render through `useBlameWidth`.
 */

import { useEffect, useState, type CSSProperties, type PointerEvent as ReactPointerEvent } from "react";

const KEY = "blame.width";
/** The width a double-click on the edge goes back to. */
export const BLAME_DEFAULT = 150;
const MIN = 80;
const MAX = 480;

const clamp = (w: number) => Math.min(MAX, Math.max(MIN, Math.round(w)));
let width = clamp(Number(localStorage.getItem(KEY)) || BLAME_DEFAULT);
const listeners = new Set<(w: number) => void>();
const paint = () => document.documentElement.style.setProperty("--blame-w", `${width}px`);
paint();

function setWidth(w: number) {
  const next = clamp(w);
  if (next === width) return;
  width = next;
  paint();
  for (const f of listeners) f(width);
}

/** The blame column's width, followed while it is dragged. */
export function useBlameWidth(): number {
  const [w, setW] = useState(width);
  useEffect(() => {
    listeners.add(setW);
    setW(width);
    return () => {
      listeners.delete(setW);
    };
  }, []);
  return w;
}

/** A click that ends a drag lands on whatever is under the pointer; it must not pick a commit. */
function swallowNextClick() {
  const swallow = (e: MouseEvent) => {
    e.stopPropagation();
    e.preventDefault();
  };
  window.addEventListener("click", swallow, { capture: true, once: true });
  setTimeout(() => window.removeEventListener("click", swallow, { capture: true }), 0);
}

/**
 * A handle on the blame column's inner edge: drag it to widen or narrow every blame column,
 * double-click it for the usual width. `dir` is -1 for a column whose inner edge is its left one
 * (the side-by-side viewer's right side). Its parent must be positioned.
 */
export function BlameGrip({ dir = 1, style }: { dir?: 1 | -1; style?: CSSProperties }) {
  const start = (e: ReactPointerEvent) => {
    if (e.button !== 0) return;
    e.preventDefault();
    e.stopPropagation();
    const x0 = e.clientX;
    const w0 = width;
    let moved = false;
    document.body.classList.add("bl-resizing");
    const move = (ev: PointerEvent) => {
      if (Math.abs(ev.clientX - x0) > 2) moved = true;
      setWidth(w0 + dir * (ev.clientX - x0));
    };
    const up = () => {
      window.removeEventListener("pointermove", move);
      window.removeEventListener("pointerup", up);
      window.removeEventListener("pointercancel", up);
      document.body.classList.remove("bl-resizing");
      localStorage.setItem(KEY, String(width));
      if (moved) swallowNextClick();
    };
    window.addEventListener("pointermove", move);
    window.addEventListener("pointerup", up);
    window.addEventListener("pointercancel", up);
  };
  return (
    <span
      className="bl-grip"
      style={style}
      title="Drag to widen or narrow the blame column; double-click for its usual width"
      onPointerDown={start}
      onMouseDown={(e) => {
        e.preventDefault();
        e.stopPropagation();
      }}
      onMouseMove={(e) => e.stopPropagation()}
      onClick={(e) => e.stopPropagation()}
      onDoubleClick={(e) => {
        e.stopPropagation();
        setWidth(BLAME_DEFAULT);
        localStorage.setItem(KEY, String(width));
      }}
    />
  );
}
