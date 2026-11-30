import { useEffect, useRef, useState, type ReactNode } from "react";

// A toolbar filter button with a popup panel, like the JetBrains log's "Branch ▾".
// The panel closes on Escape, on a click outside, or when its content calls close().

type Props = {
  label: string;
  /** Shown after the label when the filter is set: "Branch: dev". */
  value: string | null;
  onClear: () => void;
  children: (close: () => void) => ReactNode;
  title?: string;
};

export default function Dropdown({ label, value, onClear, children, title }: Props) {
  const [open, setOpen] = useState(false);
  const box = useRef<HTMLDivElement>(null);

  useEffect(() => {
    if (!open) return;
    const outside = (e: MouseEvent) => {
      if (box.current && !box.current.contains(e.target as Node)) setOpen(false);
    };
    const escape = (e: KeyboardEvent) => {
      if (e.key === "Escape") setOpen(false);
    };
    document.addEventListener("mousedown", outside);
    document.addEventListener("keydown", escape);
    return () => {
      document.removeEventListener("mousedown", outside);
      document.removeEventListener("keydown", escape);
    };
  }, [open]);

  return (
    <div className="dropdown" ref={box}>
      <button
        className={value ? "filter-button set" : "filter-button"}
        title={title ?? (value ? `${label}: ${value}` : label)}
        onClick={() => setOpen((o) => !o)}
      >
        {value ? (
          <>
            {label}: <span className="filter-value">{value}</span>
          </>
        ) : (
          label
        )}
        {value ? (
          <span
            className="filter-clear"
            title={`Clear the ${label.toLowerCase()} filter`}
            onClick={(e) => {
              e.stopPropagation();
              onClear();
            }}
          >
            ×
          </span>
        ) : (
          <span className="caret">⌄</span>
        )}
      </button>
      {open && <div className="popup">{children(() => setOpen(false))}</div>}
    </div>
  );
}
