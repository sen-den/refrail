import { memo, useEffect, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import Dropdown from "./Dropdown";
import { isoDate } from "../format";
import type { Author, GraphSummary, Identity, LogFilter, OpRequest, Refs, Repo, SearchIn } from "../types";
import { laneCss } from "../branches";
import ViewMenu, { saveGraph, type ViewOptions } from "./ViewMenu";

// The JetBrains log toolbar: a text-or-hash search with regex (.*) and case (Cc) toggles, then
// Branch, User, Date and Paths filters, and the view toggles on the right.

type Props = {
  repo: Repo;
  filter: LogFilter;
  onFilter: (filter: LogFilter) => void;
  refs: Refs | null;
  me: Identity | null;
  summary: GraphSummary | null;
  loading: boolean;
  /** A search of the code under way: when it started (ms) and the commits found so far. */
  searching: { started: number; found: number } | null;
  view: ViewOptions;
  onView: (view: ViewOptions) => void;
  onRefresh: () => void;
  /** Sync and Clean up (moved here from the branch panel). */
  onOperation: (request: OpRequest) => void;
  compareBase: string | null;
  /** The branch highlighted in the graph, if any. */
  highlight: { color: number; name: string } | null;
  onClearHighlight: () => void;
};

const SEARCH_DELAY = 400;

/** The search box's modes: the label in its menu, a short mark on the button, the placeholder. */
const SEARCH_MODES: { value: SearchIn; label: string; mark: string; placeholder: string; title: string }[] = [
  { value: "message", label: "Messages", mark: "Msg", placeholder: "Text or hash", title: "Search commit messages (and ids)" },
  {
    value: "added",
    label: "Added or removed",
    mark: "±",
    placeholder: "Code added or removed",
    title: "Commits that change how many times the text appears in the code (git log -S)",
  },
  {
    value: "changed",
    label: "Changed lines",
    mark: "Δ",
    placeholder: "Code in changed lines",
    title: "Commits with an added or removed line matching the text (git log -G)",
  },
];

/** The search box's mode button and its menu. */
function ModeMenu({ mode, onPick }: { mode: (typeof SEARCH_MODES)[number]; onPick: (mode: SearchIn) => void }) {
  const [open, setOpen] = useState(false);
  const box = useRef<HTMLSpanElement>(null);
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
    <span className="search-mode" ref={box}>
      <button
        className={mode.value === "message" ? "toggle" : "toggle on"}
        title={`Search in: ${mode.label}. ${mode.title}`}
        aria-haspopup="menu"
        aria-expanded={open}
        onClick={() => setOpen((o) => !o)}
      >
        {mode.mark}
      </button>
      {open && (
        <div className="context-menu search-mode-menu" role="menu">
          {SEARCH_MODES.map((m) => (
            <button
              key={m.value}
              className="menu-item"
              role="menuitemradio"
              aria-checked={m.value === mode.value}
              title={m.title}
              onClick={() => {
                setOpen(false);
                if (m.value !== mode.value) onPick(m.value);
              }}
            >
              <span className="menu-check">{m.value === mode.value ? "✓" : ""}</span>
              {m.label}
              <span className="search-mode-mark">{m.mark}</span>
            </button>
          ))}
        </div>
      )}
    </span>
  );
}

/** "searching: 12 found, 8 s", counting the seconds while it runs. */
function SearchCount({ searching }: { searching: { started: number; found: number } }) {
  const [, tick] = useState(0);
  useEffect(() => {
    const timer = setInterval(() => tick((t) => t + 1), 1000);
    return () => clearInterval(timer);
  }, []);
  const seconds = Math.floor((Date.now() - searching.started) / 1000);
  return (
    <span className="log-count searching" title="Searching the code: git reads every commit's diff. Change or clear the search to stop it.">
      searching: {searching.found.toLocaleString()} found, {seconds} s
    </span>
  );
}

/** Branches among hidden refs: a local branch and its origin copy count once. */
function hiddenBranches(hidden: string[]): string {
  const names = new Set(hidden.map((h) => h.replace(/^refs\/(heads|tags)\//, "").replace(/^refs\/remotes\/[^/]+\//, "")));
  return names.size === 1 ? "1 branch" : `${names.size} branches`;
}

// Memoized: the log re-renders while it scrolls, the toolbar has no reason to.
export default memo(function Toolbar(props: Props) {
  const { filter, onFilter, summary } = props;
  return (
    <div className="log-toolbar">
      <SearchBox filter={filter} onFilter={onFilter} />
      <BranchFilter {...props} />
      <UserFilter {...props} />
      <DateFilter filter={filter} onFilter={onFilter} />
      <PathFilter filter={filter} onFilter={onFilter} />
      {props.highlight && (
        <button className="chip" title="Highlighted in the graph: click or press Esc to clear" onClick={props.onClearHighlight}>
          <span className="chip-dot" style={{ background: laneCss(props.highlight.color) }} />
          {props.highlight.name} ×
        </button>
      )}
      {filter.hidden.length > 0 && (
        <button
          className="chip"
          title={`Hidden from the log:\n${filter.hidden.map((h) => h.replace(/^refs\/(heads|remotes|tags)\//, "")).join("\n")}\n\nClick to show them again`}
          onClick={() => onFilter({ ...filter, hidden: [] })}
        >
          {hiddenBranches(filter.hidden)} hidden ×
        </button>
      )}
      {filter.collapseRuns.length > 0 && (
        <button className="chip" title="Branches collapsed into dotted edges: click to expand them all" onClick={() => onFilter({ ...filter, collapseRuns: [] })}>
          {filter.collapseRuns.length} collapsed ×
        </button>
      )}
      <span className="toolbar-gap" />
      <button
        className="tool-icon"
        title="Sync local branches: fast-forward each one that is only behind its origin branch (git fetch origin b:b), skipping checked-out ones…"
        onClick={() => props.onOperation({ kind: "sync" })}
      >
        ⇅
      </button>
      <button
        className="tool-icon"
        title={`Clean up branches merged into ${props.compareBase ?? "the trunk"}, here and on origin, from a list you confirm…`}
        onClick={() => props.onOperation({ kind: "cleanup", selected: null })}
      >
        ✂
      </button>
      {props.loading && props.searching ? (
        <SearchCount searching={props.searching} />
      ) : (
        <span className="log-count">
          {props.loading ? "loading…" : summary ? `${summary.rows.toLocaleString()} ${summary.rows === 1 ? "commit" : "commits"}` : ""}
        </span>
      )}
      <button className="tool-icon" title="Reload the log" onClick={props.onRefresh}>
        ⟳
      </button>
      <button
        className={filter.collapseLinear ? "tool-icon on" : "tool-icon"}
        title={filter.collapseLinear ? "Expand linear branches" : "Collapse linear branches"}
        onClick={() => onFilter({ ...filter, collapseLinear: !filter.collapseLinear, expanded: [] })}
      >
        {filter.collapseLinear ? "⇳" : "⇕"}
      </button>
      {(filter.firstParent || filter.noMerges) && (
        <button
          className="graph-note"
          title="The view menu leaves part of the graph out; click to show it all again"
          onClick={() => {
            saveGraph({ firstParent: false, noMerges: false });
            onFilter({ ...filter, firstParent: false, noMerges: false });
          }}
        >
          {[filter.firstParent && "first parent only", filter.noMerges && "no merges"].filter(Boolean).join(", ")} ×
        </button>
      )}
      <ViewMenu
        view={props.view}
        onView={props.onView}
        graph={{ dateOrder: filter.dateOrder, firstParent: filter.firstParent, noMerges: filter.noMerges }}
        onGraph={(change) => {
          saveGraph(change);
          if (Object.entries(change).some(([k, on]) => filter[k as "dateOrder"] !== on)) onFilter({ ...filter, ...change });
        }}
      />
    </div>
  );
});

function SearchBox({ filter, onFilter }: Pick<Props, "filter" | "onFilter">) {
  const [text, setText] = useState(filter.text ?? "");
  // Follow outside changes (another repo, a cleared filter).
  useEffect(() => setText((t) => ((t.trim() || null) === (filter.text ?? null) ? t : (filter.text ?? ""))), [filter.text]);
  useEffect(() => {
    const wanted = text.trim() || null;
    if (wanted === (filter.text ?? null)) return;
    const timer = setTimeout(() => onFilter({ ...filter, text: wanted }), SEARCH_DELAY);
    return () => clearTimeout(timer);
  }, [text, filter, onFilter]);

  const mode = SEARCH_MODES.find((m) => m.value === (filter.search ?? "message")) ?? SEARCH_MODES[0];
  return (
    <div className={mode.value === "message" ? "search-box" : "search-box code"}>
      <span className="search-icon">⌕</span>
      <input
        value={text}
        placeholder={mode.placeholder}
        spellCheck={false}
        onChange={(e) => setText(e.target.value)}
        onKeyDown={(e) => {
          if (e.key === "Enter") onFilter({ ...filter, text: text.trim() || null });
          if (e.key === "Escape") {
            setText("");
            onFilter({ ...filter, text: null });
          }
        }}
      />
      <button
        className={filter.regex ? "toggle on" : "toggle"}
        title="Regex"
        onClick={() => onFilter({ ...filter, regex: !filter.regex })}
      >
        .*
      </button>
      <button
        className={filter.matchCase ? "toggle on" : "toggle"}
        title="Match case"
        onClick={() => onFilter({ ...filter, matchCase: !filter.matchCase })}
      >
        Cc
      </button>
      <ModeMenu mode={mode} onPick={(m) => onFilter({ ...filter, search: m, text: text.trim() || null })} />
    </div>
  );
}

/** A searchable list of checkable items inside a filter popup. */
function PickList({
  items,
  selected,
  onToggle,
  placeholder,
}: {
  items: { value: string; label: string; note?: string; group?: string }[];
  selected: string[];
  onToggle: (value: string) => void;
  placeholder: string;
}) {
  const [query, setQuery] = useState("");
  const shown = useMemo(() => {
    const q = query.trim().toLowerCase();
    const matching = q ? items.filter((i) => i.label.toLowerCase().includes(q)) : items;
    return matching.slice(0, 300);
  }, [items, query]);
  let group: string | undefined;
  return (
    <div className="pick-list">
      <input autoFocus value={query} placeholder={placeholder} spellCheck={false} onChange={(e) => setQuery(e.target.value)} />
      <ul>
        {shown.map((item) => {
          const header = item.group !== group ? item.group : undefined;
          group = item.group;
          return (
            <li key={item.value}>
              {header && <div className="pick-group">{header}</div>}
              <label className="pick-item">
                <input type="checkbox" checked={selected.includes(item.value)} onChange={() => onToggle(item.value)} />
                <span className="pick-label">{item.label}</span>
                {item.note && <span className="pick-note">{item.note}</span>}
              </label>
            </li>
          );
        })}
        {shown.length === 0 && <li className="pick-empty">Nothing matches.</li>}
      </ul>
    </div>
  );
}

function toggled(list: string[], value: string) {
  return list.includes(value) ? list.filter((v) => v !== value) : [...list, value];
}

function shortRef(full: string) {
  return full.replace(/^refs\/(heads|remotes|tags)\//, "");
}

function summarize(values: string[], name: (v: string) => string) {
  if (values.length === 0) return null;
  return values.length === 1 ? name(values[0]) : `${name(values[0])} +${values.length - 1}`;
}

function BranchFilter({ filter, onFilter, refs }: Props) {
  const items = useMemo(() => {
    const list: { value: string; label: string; group?: string }[] = [{ value: "HEAD", label: "HEAD" }];
    for (const r of refs?.refs ?? []) {
      const group = r.kind === "local" ? "Local" : r.kind === "remote" ? "Remote" : "Tags";
      list.push({ value: r.full, label: r.name, group });
    }
    return list;
  }, [refs]);
  return (
    <Dropdown
      label="Branch"
      value={summarize(filter.branches, shortRef)}
      onClear={() => onFilter({ ...filter, branches: [] })}
    >
      {() => (
        <PickList
          items={items}
          selected={filter.branches}
          placeholder="Branch or tag"
          onToggle={(v) => onFilter({ ...filter, branches: toggled(filter.branches, v) })}
        />
      )}
    </Dropdown>
  );
}

function UserFilter({ repo, filter, onFilter, me }: Props) {
  const [authors, setAuthors] = useState<Author[] | null>(null);
  const requested = useRef<string | null>(null);
  const load = () => {
    if (requested.current === repo.path) return;
    requested.current = repo.path;
    // The authors of the whole history for these branches and paths, not just the matches.
    invoke<GraphSummary>("graph_load", { path: repo.path, filter: { ...filter, users: [], since: null, until: null, text: null, collapseLinear: false, expanded: [] } })
      .then((s) => invoke<Author[]>("graph_authors", { key: s.key }))
      .then(setAuthors)
      .catch(() => setAuthors([]));
  };
  useEffect(() => {
    setAuthors(null);
    requested.current = null;
  }, [repo.path]);
  const myNames = me?.names ?? [];
  const isMe = filter.users.length > 0 && myNames.length > 0 && filter.users.every((u) => myNames.includes(u)) && myNames.every((n) => filter.users.includes(n));
  const items = useMemo(
    () => (authors ?? []).map((a) => ({ value: a.name, label: a.name, note: a.commits.toLocaleString() })),
    [authors],
  );
  return (
    <Dropdown
      label="User"
      value={isMe ? "me" : summarize(filter.users, (u) => u)}
      onClear={() => onFilter({ ...filter, users: [] })}
    >
      {() => {
        load();
        return (
          <div>
            {myNames.length > 0 && (
              <label className="pick-item me">
                <input
                  type="checkbox"
                  checked={isMe}
                  onChange={() => onFilter({ ...filter, users: isMe ? [] : myNames })}
                />
                <span className="pick-label">me</span>
                <span className="pick-note">{myNames.join(", ")}</span>
              </label>
            )}
            {authors ? (
              <PickList
                items={items}
                selected={filter.users}
                placeholder="User"
                onToggle={(v) => onFilter({ ...filter, users: toggled(filter.users, v) })}
              />
            ) : (
              <p className="pick-empty">Reading authors…</p>
            )}
          </div>
        );
      }}
    </Dropdown>
  );
}

const DAY = 86_400_000;
const PRESETS: [string, number][] = [
  ["Last 24 hours", 1],
  ["Last 7 days", 7],
  ["Last 30 days", 30],
  ["Last 90 days", 90],
  ["Last year", 365],
];

function dateLabel(filter: LogFilter) {
  if (!filter.since && !filter.until) return null;
  const preset = filter.since?.match(/^(\d+) days ago$/);
  if (preset && !filter.until) {
    const found = PRESETS.find(([, days]) => String(days) === preset[1]);
    if (found) return found[0];
  }
  const day = (v: string | null) => v?.slice(0, 10) ?? "…";
  return `${day(filter.since)} – ${day(filter.until)}`;
}

function DateFilter({ filter, onFilter }: Pick<Props, "filter" | "onFilter">) {
  const [since, setSince] = useState(filter.since?.match(/^\d{4}-\d\d-\d\d/)?.[0] ?? "");
  const [until, setUntil] = useState(filter.until?.match(/^\d{4}-\d\d-\d\d/)?.[0] ?? "");
  return (
    <Dropdown label="Date" value={dateLabel(filter)} onClear={() => onFilter({ ...filter, since: null, until: null })}>
      {(close) => (
        <div className="date-popup">
          {PRESETS.map(([label, days]) => (
            <button
              key={label}
              className="menu-item"
              onClick={() => {
                onFilter({ ...filter, since: `${days} days ago`, until: null });
                close();
              }}
            >
              {label}
            </button>
          ))}
          <div className="date-range">
            <label>
              From <input type="date" value={since} max={isoDate(new Date(Date.now() + DAY))} onChange={(e) => setSince(e.target.value)} />
            </label>
            <label>
              To <input type="date" value={until} onChange={(e) => setUntil(e.target.value)} />
            </label>
            <button
              className="apply"
              onClick={() => {
                onFilter({
                  ...filter,
                  since: since ? `${since} 00:00:00` : null,
                  until: until ? `${until} 23:59:59` : null,
                });
                close();
              }}
            >
              Apply
            </button>
          </div>
        </div>
      )}
    </Dropdown>
  );
}

function PathFilter({ filter, onFilter }: Pick<Props, "filter" | "onFilter">) {
  const [text, setText] = useState(filter.paths.join("\n"));
  useEffect(() => setText(filter.paths.join("\n")), [filter.paths]);
  return (
    <Dropdown
      label="Paths"
      value={summarize(filter.paths, (p) => p)}
      onClear={() => onFilter({ ...filter, paths: [] })}
    >
      {(close) => (
        <div className="paths-popup">
          <textarea
            autoFocus
            rows={5}
            value={text}
            spellCheck={false}
            placeholder={"One path per line, relative to the repository root\nsrc/shared\npackage.json"}
            onChange={(e) => setText(e.target.value)}
          />
          <button
            className="apply"
            onClick={() => {
              const paths = text
                .split("\n")
                .map((p) => p.trim().split("\\").join("/").replace(/^\/+/, ""))
                .filter(Boolean);
              onFilter({ ...filter, paths });
              close();
            }}
          >
            Apply
          </button>
        </div>
      )}
    </Dropdown>
  );
}
