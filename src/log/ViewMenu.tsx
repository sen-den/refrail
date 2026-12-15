import { useEffect, useRef, useState } from "react";
import type { EnvMode } from "./EnvLabels";

// The JetBrains log's eye menu: how the log is ordered and drawn, and which columns it shows.
// The order changes what git reads (it is part of the filter); the rest only changes drawing
// and is kept in the webview's storage.

export type ViewOptions = {
  /** Draw long edges whole instead of cutting them into arrows. */
  longEdges: boolean;
  /** Tag labels with their names, not only an icon. */
  tagNames: boolean;
  /** Only the first label of a commit with its name; the rest as icons. */
  compactRefs: boolean;
  /** Labels before the subject instead of at the right end. */
  refsLeft: boolean;
  /** Your own commits in bold. */
  boldMine: boolean;
  /** Commits on the current branch tinted. */
  tintCurrent: boolean;
  /** Merge commits in the muted color. */
  dimMerges: boolean;
  author: boolean;
  date: boolean;
  hash: boolean;
  ci: boolean;
  /** Deploy targets' labels: every target, the usual one only, or none (phase 56). */
  environments: EnvMode;
};

const KEY = "refrail.view";
const DATE_ORDER = "refrail.dateOrder";

const DEFAULTS: ViewOptions = {
  longEdges: false,
  tagNames: true,
  compactRefs: false,
  refsLeft: false,
  boldMine: true,
  tintCurrent: true,
  dimMerges: false,
  author: true,
  date: true,
  hash: false,
  ci: true,
  environments: "all",
};

export function loadView(): ViewOptions {
  let saved: Partial<ViewOptions> = {};
  try {
    saved = JSON.parse(localStorage.getItem(KEY) ?? "{}");
  } catch {
    saved = {};
  }
  // The long-edges switch was kept on its own before the menu existed.
  const longEdges = localStorage.getItem("refrail.longEdges");
  if (saved.longEdges === undefined && longEdges !== null) saved.longEdges = longEdges === "1";
  return { ...DEFAULTS, ...saved };
}

export function saveView(view: ViewOptions) {
  localStorage.setItem(KEY, JSON.stringify(view));
}

/** How new logs read the graph: the order, first parent only, merges left out. The menu keeps them across repos and restarts. */
export type GraphOptions = { dateOrder: boolean; firstParent: boolean; noMerges: boolean };
const GRAPH_KEYS: Record<keyof GraphOptions, string> = { dateOrder: DATE_ORDER, firstParent: "refrail.firstParent", noMerges: "refrail.noMerges" };

export function savedGraph(): GraphOptions {
  return {
    dateOrder: localStorage.getItem(GRAPH_KEYS.dateOrder) === "1",
    firstParent: localStorage.getItem(GRAPH_KEYS.firstParent) === "1",
    noMerges: localStorage.getItem(GRAPH_KEYS.noMerges) === "1",
  };
}

export function saveGraph(change: Partial<GraphOptions>) {
  for (const [k, on] of Object.entries(change)) localStorage.setItem(GRAPH_KEYS[k as keyof GraphOptions], on ? "1" : "0");
}

/** The grid columns of a log row for these options. */
export function rowColumns(view: ViewOptions): string {
  return [
    "minmax(0, 1fr)",
    view.author && "150px",
    view.date && "118px",
    view.hash && "74px",
    view.ci && "24px",
  ]
    .filter(Boolean)
    .join(" ");
}

type Props = {
  view: ViewOptions;
  onView: (view: ViewOptions) => void;
  graph: GraphOptions;
  onGraph: (change: Partial<GraphOptions>) => void;
};

export default function ViewMenu({ view, onView, graph, onGraph }: Props) {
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

  const toggle = (key: keyof ViewOptions, label: string, title?: string) => (
    <button className="menu-item check" title={title} onClick={() => onView({ ...view, [key]: !view[key] })}>
      <span className="check-mark">{view[key] ? "✓" : ""}</span>
      {label}
    </button>
  );
  const env = (mode: EnvMode, label: string, title: string) => (
    <button className="menu-item check" title={title} onClick={() => onView({ ...view, environments: mode })}>
      <span className="check-mark">{view.environments === mode ? "●" : ""}</span>
      {label}
    </button>
  );
  const sort = (on: boolean, label: string, title: string) => (
    <button className="menu-item check" title={title} onClick={() => onGraph({ dateOrder: on })}>
      <span className="check-mark">{graph.dateOrder === on ? "●" : ""}</span>
      {label}
    </button>
  );
  const flag = (key: "firstParent" | "noMerges", label: string, title: string) => (
    <button className="menu-item check" title={title} onClick={() => onGraph({ [key]: !graph[key] })}>
      <span className="check-mark">{graph[key] ? "✓" : ""}</span>
      {label}
    </button>
  );

  return (
    <div className="dropdown" ref={box}>
      <button className={open ? "tool-icon on" : "tool-icon"} title="View options" onClick={() => setOpen((o) => !o)}>
        <svg width="16" height="16" viewBox="0 0 16 16" aria-hidden>
          <path d="M1.5 8C3.2 4.9 5.4 3.5 8 3.5s4.8 1.4 6.5 4.5c-1.7 3.1-3.9 4.5-6.5 4.5S3.2 11.1 1.5 8Z" fill="none" stroke="currentColor" strokeWidth="1.2" />
          <circle cx="8" cy="8" r="2.1" fill="none" stroke="currentColor" strokeWidth="1.2" />
        </svg>
      </button>
      {open && (
        <div className="popup right view-menu">
          <div className="menu-heading">Sort</div>
          {sort(false, "IntelliSort", "A branch's commits stay together, below the merge that brought them in (git log --topo-order)")}
          {sort(true, "By date", "Newest first across branches, a parent never above its children (git log --date-order)")}
          <div className="menu-separator" />
          {flag("firstParent", "Show first parent only", "Follow only each merge's first parent (git log --first-parent): a merged branch's own commits leave the log")}
          {flag("noMerges", "No merge commits", "Merge commits leave the view; the commits around them join by dotted edges")}
          <div className="menu-separator" />
          {toggle("longEdges", "Show long edges", "Draw edges that span many rows whole, instead of arrows at both ends")}
          {toggle("tagNames", "Show tag names")}
          {toggle("compactRefs", "Compact references", "Only a commit's first label shows its name; the others show their icon, with the name on hover")}
          {toggle("refsLeft", "References on the left", "Labels before the subject instead of at the right end")}
          <div className="menu-separator" />
          <div className="menu-heading">Highlight</div>
          {toggle("boldMine", "My commits")}
          {toggle("tintCurrent", "Current branch")}
          {toggle("dimMerges", "Merge commits dimmed", "Merge commits in the muted color, so the work stands out")}
          <div className="menu-separator" />
          <div className="menu-heading">Columns</div>
          {toggle("author", "Author")}
          {toggle("date", "Date")}
          {toggle("hash", "Hash")}
          {toggle("ci", "CI", "The check column, for repositories on GitHub")}
          <div className="menu-separator" />
          <div className="menu-heading">Environments</div>
          {env("all", "All targets", "Label the commit each deploy target is at (◆ prod), for a repo with a Woodpecker")}
          {env("default", "Usual target only", "Only the repo's usual target, prod unless set otherwise in its CI settings")}
          {env("off", "Off", "No deploy labels")}
        </div>
      )}
    </div>
  );
}
