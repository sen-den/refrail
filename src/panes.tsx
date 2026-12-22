import { useCallback, useState } from "react";
import { invoke } from "@tauri-apps/api/core";

/**
 * The panes the user resizes by dragging the divider between two of them, side by side or stacked.
 * Sizes are kept in refrail's store, not the webview's storage, which loses its last writes when
 * refrail quits or an update replaces it.
 */
let sizes: Record<string, number> = {};

/** Where the widths were kept before the store had them: read until the pane is dragged again. */
const oldKey = (name: string) => `refrail.width.${name}`;

/** Reads the kept sizes; main.tsx waits for it, so the panes are first drawn at their size. */
export async function loadPanes(): Promise<void> {
  try {
    sizes = await invoke<Record<string, number>>("pane_sizes");
  } catch {
    // The usual sizes, then.
  }
}

export interface Pane<S extends number | null = number | null> {
  /** In px; the initial one (null: the stylesheet's) until the user drags the divider. */
  size: S;
  resize: (size: number) => void;
  /** Keeps the size: called once when a drag ends, not for every pixel of it. */
  keep: () => void;
  /** Back to the initial size. */
  reset: () => void;
}

export function usePane<S extends number | null>(name: string, initial: S): Pane<S | number> {
  const [size, setSize] = useState<S | number>(() => sizes[name] ?? (Number(localStorage.getItem(oldKey(name))) || initial));
  const resize = useCallback(
    (s: number) => {
      sizes[name] = s;
      setSize(s);
    },
    [name],
  );
  const keep = useCallback(() => {
    localStorage.removeItem(oldKey(name));
    invoke("save_pane_sizes", { sizes }).catch(() => {});
  }, [name]);
  const reset = useCallback(() => {
    delete sizes[name];
    setSize(initial);
    keep();
  }, [name, initial, keep]);
  return { size, resize, keep, reset };
}

const WIDTH_MIN = 120;
const WIDTH_MAX = 900;

/** Drags the width of the pane on its left, or on its right with `invert`; double-click for the usual one. */
export function Splitter({ pane, invert = false }: { pane: Pane<number>; invert?: boolean }) {
  return (
    <Divider
      className="splitter"
      pane={pane}
      begin={(e) => {
        const x0 = e.clientX;
        const w0 = pane.size;
        return (ev) => Math.max(WIDTH_MIN, Math.min(WIDTH_MAX, w0 + (invert ? x0 - ev.clientX : ev.clientX - x0)));
      }}
    />
  );
}

/**
 * The same between stacked panes: drags the height of the element right above it, leaving `rest` px
 * of their parent to what is below. The pane's own style holds it to that when the window shrinks.
 */
export function RowSplitter({ pane, min, rest }: { pane: Pane; min: number; rest: number }) {
  return (
    <Divider
      className="splitter row"
      pane={pane}
      begin={(e) => {
        const above = e.currentTarget.previousElementSibling as HTMLElement;
        const box = e.currentTarget.parentElement!.getBoundingClientRect();
        // As drawn, which is less than the kept height when the window or the content is short.
        const { top, height } = above.getBoundingClientRect();
        const max = Math.max(min, box.bottom - top - rest);
        const y0 = e.clientY;
        return (ev) => Math.max(min, Math.min(max, height + ev.clientY - y0));
      }}
    />
  );
}

function Divider({
  className,
  pane,
  begin,
}: {
  className: string;
  pane: Pane;
  /** At the start of a drag: what gives the pane's size for each move of the pointer. */
  begin: (e: React.PointerEvent<HTMLDivElement>) => (ev: PointerEvent) => number;
}) {
  return (
    <div
      className={className}
      title="Drag to resize; double-click for the usual size"
      onDoubleClick={pane.reset}
      onPointerDown={(e) => {
        if (e.button !== 0) return;
        const target = e.currentTarget;
        const sizeAt = begin(e);
        let moved = false;
        target.setPointerCapture(e.pointerId);
        const move = (ev: PointerEvent) => {
          // A click, or the first of a double one, may report a move that goes nowhere.
          if (!moved && ev.clientX === e.clientX && ev.clientY === e.clientY) return;
          moved = true;
          pane.resize(Math.round(sizeAt(ev)));
        };
        const up = () => {
          target.removeEventListener("pointermove", move);
          target.removeEventListener("pointerup", up);
          target.removeEventListener("pointercancel", up);
          if (moved) pane.keep();
        };
        target.addEventListener("pointermove", move);
        target.addEventListener("pointerup", up);
        target.addEventListener("pointercancel", up);
      }}
    />
  );
}
