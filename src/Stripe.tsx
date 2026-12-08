import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { useTheme } from "./theme/store";

// The stripe beside a viewer's scroll bar, after PyCharm's error stripe and VS Code's overview
// ruler: the whole content scaled to the stripe's height, a mark at each change and each match
// of a find, and a click (or a drag) that scrolls there.

/** A mark: where it is in the content, in pixels, and a CSS color variable ("--hit"). */
export type StripeMark = { top: number; height: number; color: string };

/** Marks drawn at most; a find with more draws the first ones. */
export const MAX_MARKS = 5000;

export default function Stripe({ total, marks, onPick, title }: {
  /** The content's height in pixels. */
  total: number;
  marks: StripeMark[];
  /** Scroll so that this point of the content shows. */
  onPick: (y: number) => void;
  title?: string;
}) {
  const canvas = useRef<HTMLCanvasElement>(null);
  const [size, setSize] = useState({ w: 0, h: 0 });
  const theme = useTheme();

  useLayoutEffect(() => {
    const el = canvas.current;
    if (!el) return;
    const read = () => setSize({ w: el.clientWidth, h: el.clientHeight });
    read();
    const observer = new ResizeObserver(read);
    observer.observe(el);
    return () => observer.disconnect();
  }, []);

  const scale = size.h > 0 ? size.h / Math.max(total, size.h) : 1;

  useEffect(() => {
    const el = canvas.current;
    if (!el || size.h === 0) return;
    const dpr = window.devicePixelRatio || 1;
    el.width = Math.round(size.w * dpr);
    el.height = Math.round(size.h * dpr);
    const ctx = el.getContext("2d");
    if (!ctx) return;
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    ctx.clearRect(0, 0, size.w, size.h);
    const css = getComputedStyle(el);
    const colors = new Map<string, string>();
    const color = (name: string) => {
      let c = colors.get(name);
      if (c === undefined) {
        c = css.getPropertyValue(name).trim() || "#888";
        colors.set(name, c);
      }
      return c;
    };
    for (const m of marks.slice(0, MAX_MARKS)) {
      ctx.fillStyle = color(m.color);
      const y = Math.min(size.h - 3, m.top * scale);
      ctx.fillRect(1, y, size.w - 2, Math.max(3, m.height * scale));
    }
  }, [marks, size, scale, theme]);

  const pick = (clientY: number) => {
    const el = canvas.current;
    if (!el) return;
    const y = clientY - el.getBoundingClientRect().top;
    onPick(Math.max(0, y / scale));
  };

  return (
    <div className="stripe" title={title}>
      <canvas
        ref={canvas}
        onMouseDown={(e) => {
          if (e.button !== 0) return;
          e.preventDefault();
          pick(e.clientY);
          const move = (ev: MouseEvent) => pick(ev.clientY);
          const up = () => {
            window.removeEventListener("mousemove", move);
            window.removeEventListener("mouseup", up);
          };
          window.addEventListener("mousemove", move);
          window.addEventListener("mouseup", up);
        }}
      />
    </div>
  );
}
