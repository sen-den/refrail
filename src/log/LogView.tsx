import { memo, useContext, useMemo, useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import Toolbar from "./Toolbar";
import RefLabels from "./RefLabels";
import { envMarks, mergeEnv, type EnvMark } from "./EnvLabels";
import { loadView, rowColumns, saveView, type ViewOptions } from "./ViewMenu";
import { ROW_H, arrowAt, colorAt, graphWidth, laneX, paintGraph } from "./paint";
import { BranchMenu, branchRanks, loadFavorites, pickTargets, type BranchActions, type BranchRanks } from "../branches";
import { logDate } from "../format";
import { CiLogContext, CiMark } from "../github";
import { useTheme } from "../theme/store";
import { useCommands } from "../commands";
import { useBookmarks } from "../bookmarks";
import SummaryPopup from "../claude/SummaryPopup";
import { coverage, summarize, useFinished, useRuns, useSummariesVersion } from "../claude/summaries";
import {
  NO_FILTER,
  type Ci,
  type ClaudeStatus,
  type CiInfo,
  type DeployLabels,
  type SummaryMark,
  type Gap,
  type GithubRepo,
  type GraphRow,
  type GraphSummary,
  type Identity,
  type LogFilter,
  type Neighbors,
  type OpRequest,
  type PatchText,
  type RefLabel,
  type Refs,
  type Repo,
  type SearchProgress,
} from "../types";

// The log: a virtualized list of 20 px rows with the lanes painted on a canvas behind the
// subjects. Rows come from Rust in chunks; only the chunks near the viewport are kept.

const CHUNK = 200;
const OVERSCAN = 12;
/// The rendered window moves in steps of this many rows, so scrolling re-renders React once
/// per step instead of once per row (fewer allocations, less garbage to collect).
const STEP = 8;
/// A scroll over more rows than this is followed by a garbage collection once it rests.
const GC_AFTER_ROWS = 200;
const GC_DELAY = 1500;
/** Chunks kept; more only while the window and the selection need them all. */
const MAX_CHUNKS = 30;
/** Commits whose details and files the details pane is given at most. */
const MAX_DETAILS = 100;
/** The check column asks GitHub about the rows in view once scrolling rests this long. */
const CI_DELAY = 400;
/** How often the checks in view that run or wait are asked again, while the Log is shown. */
const CI_POLL_MS = 15_000;


type Props = {
  repo: Repo;
  filter: LogFilter;
  onFilter: (filter: LogFilter) => void;
  refs: Refs | null;
  me: Identity | null;
  /** Bumped when the repo's refs moved: reload, keeping the selection and the scroll. */
  version: number;
  /** Whether the repo's refs moved since the log last read it (and forget that they did). */
  takeMoved: (id: string) => boolean;
  /** Bumped when the "new" marks changed without the refs moving: fetch the rows again. */
  marks: number;
  /** A commit to select and scroll to (from the branch tree). */
  jump: { oid: string; name: string; seq: number } | null;
  /** The selected commits, top first; `stepped` when the keyboard stepped to them (Back skips steps). */
  onSelect: (oids: string[], stepped: boolean) => void;
  /** Plan an operation on a commit (a branch or a tag here). */
  onOperation: (request: OpRequest) => void;
  /** The repo on GitHub, when origin is there and GitHub is connected: the check column. */
  github: GithubRepo | null;
  /** A branch highlighted from the tree or a ref label (its color id and name), or null. */
  highlight: { color: number; name: string } | null;
  /** Clears the highlight (Esc). */
  onClearHighlight: () => void;
  /** The branch menu of a right-clicked ref label. */
  actions: Omit<BranchActions, "onOperation">;
  /** Claude Code here: "Summarize with Claude" in the row menu. Kept summaries show without it. */
  claude: ClaudeStatus | null;
  /** The Log is the tab shown: only then are running deployments read again. */
  active: boolean;
  /** Bumped when a deploy was sent from refrail: read the deploy targets again. */
  deploys: number;
  /** The repo's usual deploy target as read here, for the CI tab's "Deploy to …". */
  onDeployTarget: (repo: string, target: string | null) => void;
};

/** Commits a pick may have at most (claude::summary::MAX_PICK). */
const MAX_PICK = 1000;

/** `step`: the selection moved by stepping (↑ ↓, j k, pages, ← →), not by a jump or a click. */
type Selection = { rows: Set<number>; lead: number; anchor: number; step?: boolean };
const NOTHING: Selection = { rows: new Set(), lead: -1, anchor: -1 };

function range(a: number, b: number): Set<number> {
  const rows = new Set<number>();
  for (let i = Math.min(a, b); i <= Math.max(a, b); i++) rows.add(i);
  return rows;
}

export default function LogView({
  repo,
  filter,
  onFilter,
  refs,
  me,
  version,
  takeMoved,
  marks,
  jump,
  onSelect,
  onOperation,
  github,
  highlight,
  onClearHighlight,
  actions,
  claude,
  active,
  deploys,
  onDeployTarget,
}: Props) {
  /** The branch under the pointer (a color id): highlighted while it stays there. */
  const [hover, setHover] = useState<number | null>(null);
  const [refMenu, setRefMenu] = useState<{ x: number; y: number; refs: RefLabel[] } | null>(null);
  const [summary, setSummary] = useState<GraphSummary | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [loading, setLoading] = useState(false);
  /** A search of the code under way (git log -S or -G): when it started, what it has found. */
  const [searching, setSearching] = useState<{ started: number; found: number } | null>(null);
  const [view, setView] = useState<ViewOptions>(loadView);
  const [sel, setSel] = useState<Selection>(NOTHING);
  const [viewport, setViewport] = useState({ first: 0, height: 600 });
  const [, setTick] = useState(0);
  // Bumped by the reload button: read the history again even though nothing says it moved.
  const [manual, setManual] = useState(0);

  const chunks = useRef(new Map<number, GraphRow[]>());
  const pending = useRef(new Set<number>());
  const cacheId = useRef("");
  const scroller = useRef<HTMLDivElement>(null);
  const canvas = useRef<HTMLCanvasElement>(null);
  const pendingScroll = useRef<number | null>(null);
  const selRef = useRef(sel);
  selRef.current = sel;
  const summaryRef = useRef(summary);
  summaryRef.current = summary;
  const filterRef = useRef(filter);
  filterRef.current = filter;
  const showLongEdgesRef = useRef(view.longEdges);
  showLongEdgesRef.current = view.longEdges;
  /** The rows rendered now (set further down, once the viewport is known). */
  const windowRef = useRef({ from: 0, to: 0 });
  /** The check column: each commit's CI as GitHub told it (null: none). */
  const ci = useRef(new Map<string, Ci | null>());
  const ciAsked = useRef(new Set<string>());
  const [ciTick, setCiTick] = useState(0);

  const rowAt = useCallback((i: number): GraphRow | undefined => chunks.current.get(Math.floor(i / CHUNK))?.[i % CHUNK], []);

  // Drops the chunks farthest from the viewport until MAX_CHUNKS are left, never one the window
  // or the selection needs. Dropping by distance from the chunk that just arrived instead made
  // a selection at the top and a view deep in the history evict each other's chunk in a loop:
  // the rows under a chunk boundary flickered until a click moved the selection into view.
  const evict = useCallback(() => {
    const { from, to } = windowRef.current;
    const needed = new Set<number>();
    for (let c = Math.floor(from / CHUNK); c <= Math.floor(Math.max(from, to - 1) / CHUNK); c++) needed.add(c);
    for (const r of [...selRef.current.rows].sort((a, b) => a - b).slice(0, MAX_DETAILS)) needed.add(Math.floor(r / CHUNK));
    const centre = (from + to) / 2 / CHUNK;
    const spare = [...chunks.current.keys()]
      .filter((c) => !needed.has(c))
      .sort((a, b) => Math.abs(b - centre) - Math.abs(a - centre));
    for (const c of spare) {
      if (chunks.current.size <= MAX_CHUNKS) break;
      chunks.current.delete(c);
    }
  }, []);

  const fetchChunk = useCallback((chunk: number) => {
    const s = summaryRef.current;
    if (!s || chunks.current.has(chunk) || pending.current.has(chunk)) return;
    if (chunk * CHUNK >= s.rows) return;
    const id = cacheId.current;
    pending.current.add(chunk);
    invoke<GraphRow[]>("graph_rows", { key: s.key, offset: chunk * CHUNK, count: CHUNK, showLongEdges: id.endsWith("|long") })
      .then((rows) => {
        if (cacheId.current !== id) return;
        pending.current.delete(chunk);
        chunks.current.set(chunk, rows);
        if (chunks.current.size > MAX_CHUNKS) evict();
        setTick((t) => t + 1);
      })
      .catch((e) => {
        pending.current.delete(chunk);
        if (cacheId.current === id) setError(String(e));
      });
  }, [evict]);

  const resetCache = useCallback((key: string, long: boolean) => {
    cacheId.current = `${key}|${long ? "long" : "cut"}`;
    chunks.current.clear();
    pending.current.clear();
  }, []);

  /** Oids of the selected rows that are loaded, top first, at most MAX_DETAILS. */
  const selectedOids = useCallback(() => {
    const rows = [...selRef.current.rows].sort((a, b) => a - b).slice(0, MAX_DETAILS);
    return rows.map(rowAt).filter((r): r is GraphRow => !!r).map((r) => r.oid);
  }, [rowAt]);

  // Load the view whenever the repo, the filter or the refs change.
  const filterJson = JSON.stringify(filter);
  const loadedPath = useRef<string | null>(null);
  const loadedVersion = useRef(version);
  const loadedManual = useRef(manual);
  // Set at once when a load starts (state would only change on the next render), so a jump
  // asked for in the same render waits for the view it is meant for.
  const loadingRef = useRef(false);
  useEffect(() => {
    let cancelled = false;
    const samePath = loadedPath.current === repo.path;
    // Refs that moved while another repo was open make the view kept for this one stale too.
    const moved = takeMoved(repo.id);
    const reload = moved || (samePath && (loadedVersion.current !== version || loadedManual.current !== manual));
    loadedVersion.current = version;
    loadedManual.current = manual;
    const keep = samePath ? selectedOids() : [];
    const el = scroller.current;
    const top = el ? Math.floor(el.scrollTop / ROW_H) : 0;
    const topOid = samePath && reload ? rowAt(top)?.oid : undefined;
    const topOffset = el ? el.scrollTop - top * ROW_H : 0;
    loadingRef.current = true;
    setLoading(true);
    setNotice(null);
    // Another repo: show its loading state instead of the old rows.
    if (!samePath) setSummary(null);
    const asked = JSON.parse(filterJson) as LogFilter;
    let done = false;
    let unlisten: (() => void) | null = null;
    if (asked.text && asked.search !== "message") {
      // A search of the code takes seconds to minutes: count what git has found so far.
      setSearching({ started: Date.now(), found: 0 });
      listen<SearchProgress>("graph-search", (e) => {
        const p = e.payload;
        if (cancelled || p.path !== repo.path || p.text !== asked.text || p.search !== asked.search) return;
        setSearching((s) => (s ? { ...s, found: p.found } : s));
      }).then((un) => {
        if (cancelled) un();
        else unlisten = un;
      });
    } else {
      setSearching(null);
    }
    invoke<GraphSummary>("graph_load", { path: repo.path, filter: asked, reload })
      .then(async (s) => {
        const wanted = topOid ? [...keep, topOid] : keep;
        const found = wanted.length ? await invoke<(number | null)[]>("graph_find", { key: s.key, oids: wanted }) : [];
        if (cancelled) return;
        loadedPath.current = repo.path;
        resetCache(s.key, showLongEdgesRef.current);
        const rows = found.slice(0, keep.length).filter((r): r is number => r !== null);
        const topRow = topOid ? found[found.length - 1] : null;
        if (rows.length) {
          const lead = rows[0];
          setSel({ rows: new Set(rows), lead, anchor: lead });
          const height = scroller.current?.clientHeight ?? 600;
          pendingScroll.current =
            topRow !== null && topRow !== undefined ? topRow * ROW_H + topOffset : Math.max(0, lead * ROW_H - height / 2);
        } else {
          setSel(s.rows > 0 ? { rows: new Set([0]), lead: 0, anchor: 0 } : NOTHING);
          pendingScroll.current = topRow !== null && topRow !== undefined ? topRow * ROW_H + topOffset : 0;
        }
        setError(null);
        setSummary(s);
      })
      .catch((e) => {
        if (cancelled) return;
        setError(String(e));
        setSummary(null);
      })
      .finally(() => {
        done = true;
        if (cancelled) return;
        loadingRef.current = false;
        setLoading(false);
        setSearching(null);
      });
    return () => {
      cancelled = true;
      unlisten?.();
      // The search changed, or the repo: stop git rather than let it read the rest.
      if (!done) invoke("graph_cancel", { path: repo.path, filter: asked }).catch(() => {});
    };
  }, [repo.path, repo.id, filterJson, version, manual, resetCache, rowAt, selectedOids, takeMoved]);

  const changeView = useCallback(
    (next: ViewOptions) => {
      saveView(next);
      setView(next);
      // Long edges change the rows Rust draws; the other options only change their painting.
      if (next.longEdges !== showLongEdgesRef.current && summaryRef.current) resetCache(summaryRef.current.key, next.longEdges);
      setTick((t) => t + 1);
    },
    [resetCache],
  );
  const refresh = useCallback(() => setManual((m) => m + 1), []);
  const bookmarkList = useBookmarks(repo.id);
  const bookmarked = useMemo(() => new Map(bookmarkList.map((b) => [b.oid, b.mark])), [bookmarkList]);
  // Deploy targets (phase 56): where each one is, read from the repo's Woodpecker when the repo
  // opens, when its refs move (at most every 5 minutes: agents move refs all day), and after a
  // deploy from refrail; while a deployment runs and the Log is shown, the newest page again every
  // 10 s, merged into what is shown. Nothing is read with the labels off.
  const ciActions = useContext(CiLogContext);
  const [ciInfo, setCiInfo] = useState<CiInfo | null>(null);
  const [envLabels, setEnvLabels] = useState<DeployLabels | null>(null);
  const envRead = useRef<{ repo: string; at: number; deploys: number } | null>(null);
  const envOn = view.environments !== "off";
  useEffect(() => {
    setCiInfo(null);
    setEnvLabels(null);
    envRead.current = null;
  }, [repo.id]);
  // Read whenever the Log is shown (it is local), so a token added in the CI tab counts.
  useEffect(() => {
    if (!active) return;
    let cancelled = false;
    invoke<CiInfo>("ci_info", { id: repo.id, path: repo.path })
      .then((i) => !cancelled && setCiInfo(i))
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, [repo.id, repo.path, active]);
  const deployable = !!ciInfo?.ci && ciInfo.token;
  useEffect(() => {
    if (!deployable || !envOn) return;
    const last = envRead.current;
    if (last && last.repo === repo.id && last.deploys === deploys && Date.now() - last.at < 300_000) return;
    const id = repo.id;
    envRead.current = { repo: id, at: Date.now(), deploys };
    // Not cancelled when the refs move again: a later read may be skipped, so this one lands.
    const mine = () => envRead.current?.repo === id;
    invoke<DeployLabels | null>("deploy_labels", { id, path: repo.path, known: null })
      .then((l) => mine() && setEnvLabels(l))
      .catch(() => mine() && setEnvLabels(null));
  }, [deployable, envOn, repo.id, repo.path, version, deploys]);
  const deploying = (envLabels?.environments.running.length ?? 0) > 0;
  useEffect(() => {
    if (!deploying || !active || !envOn) return;
    const known = envLabels?.known ?? null;
    const timer = window.setInterval(() => {
      if (document.hidden) return;
      const id = repo.id;
      invoke<DeployLabels | null>("deploy_labels", { id, path: repo.path, known })
        .then((l) => l && envRead.current?.repo === id && setEnvLabels((old) => (old ? mergeEnv(old, l) : l)))
        .catch(() => {});
    }, 10_000);
    return () => window.clearInterval(timer);
  }, [deploying, active, envOn, repo.id, repo.path, envLabels?.known]);
  useEffect(() => onDeployTarget(repo.id, envLabels?.default ?? null), [repo.id, envLabels?.default, onDeployTarget]);
  const envByOid = useMemo(() => envMarks(envLabels, view.environments), [envLabels, view.environments]);

  // The palette's view commands: "log.view.hash" turns the hash column on or off.
  useCommands((id) => {
    const k = id.startsWith("log.view.") ? (id.slice(9) as keyof ViewOptions) : null;
    if (k && k in view && typeof view[k] === "boolean") changeView({ ...view, [k]: !view[k] });
  });

  // The repo was opened again: the same view, its rows with fresh "new" marks.
  const markedFor = useRef(marks);
  useEffect(() => {
    if (markedFor.current === marks) return;
    markedFor.current = marks;
    if (summaryRef.current) resetCache(summaryRef.current.key, showLongEdgesRef.current);
    setTick((t) => t + 1);
  }, [marks, resetCache]);

  // Apply a scroll position chosen while loading, once the spacer has its new height.
  useLayoutEffect(() => {
    const el = scroller.current;
    if (pendingScroll.current === null || !el) return;
    el.scrollTop = pendingScroll.current;
    pendingScroll.current = null;
    setViewport((v) => ({ ...v, first: Math.floor(el.scrollTop / ROW_H / STEP) * STEP }));
  }, [summary]);

  // Track the viewport size.
  useEffect(() => {
    const el = scroller.current;
    if (!el) return;
    const observer = new ResizeObserver(() => setViewport((v) => ({ ...v, height: el.clientHeight })));
    observer.observe(el);
    return () => observer.disconnect();
  }, []);

  const total = summary?.rows ?? 0;
  // The window always spans the same number of rows, so a row leaving at one end hands its
  // element (keyed by slot) to the row entering at the other: scrolling patches rows in place
  // instead of creating and dropping DOM, whose garbage the webview collects only lazily.
  const span = Math.ceil(viewport.height / ROW_H) + STEP + 2 * OVERSCAN;
  const from = Math.max(0, Math.min(viewport.first - OVERSCAN, total - span));
  const to = Math.min(total, from + span);
  windowRef.current = { from, to };

  // The check column: GitHub's CI for the rows in view, asked once scrolling rests.
  const ciFor = github ? `${github.owner}/${github.name}` : null;
  useEffect(() => {
    ci.current.clear();
    ciAsked.current.clear();
    setCiTick((t) => t + 1);
  }, [ciFor, repo.path]);
  useEffect(() => {
    // Refs moved: what was still running or missing may have changed.
    for (const [oid, c] of ci.current) if (!c || c.state === "pending" || c.state === "waiting") ci.current.delete(oid);
    ciAsked.current.clear();
  }, [version]);
  useEffect(() => {
    if (!ciFor || !summary) return;
    const timer = setTimeout(() => {
      const oids: string[] = [];
      for (let i = from; i < to; i++) {
        const oid = rowAt(i)?.oid;
        if (oid && !ci.current.has(oid) && !ciAsked.current.has(oid)) oids.push(oid);
      }
      if (!oids.length) return;
      oids.forEach((o) => ciAsked.current.add(o));
      const asked = ciFor;
      invoke<Record<string, Ci | null>>("github_checks", { path: repo.path, oids })
        .then((found) => {
          if (asked !== ciFor) return;
          for (const [oid, c] of Object.entries(found)) ci.current.set(oid, c);
          setCiTick((t) => t + 1);
        })
        // Not connected or unreachable: the status bar says so; leave the column empty.
        .catch(() => {});
    }, CI_DELAY);
    return () => clearTimeout(timer);
  });

  // A check that runs or waits changes with no ref moving, so while the Log is shown those in
  // view are asked again: on coming back to it (from the CI tab, say) and every 15 s. The core
  // keeps what cannot have changed, so this mostly costs one small read per open pipeline.
  const openInView = useCallback(() => {
    const oids: string[] = [];
    for (let i = windowRef.current.from; i < windowRef.current.to; i++) {
      const oid = rowAt(i)?.oid;
      const state = oid && ci.current.get(oid)?.state;
      if (oid && (state === "pending" || state === "waiting")) oids.push(oid);
    }
    return oids;
  }, [rowAt]);
  // eslint-disable-next-line react-hooks/exhaustive-deps
  const anyOpen = useMemo(() => openInView().length > 0, [openInView, ciTick, from, to]);
  useEffect(() => {
    if (!ciFor || !active || !anyOpen) return;
    let cancelled = false;
    let reading = false;
    const read = () => {
      const oids = document.hidden || reading ? [] : openInView();
      if (!oids.length) return;
      reading = true;
      invoke<Record<string, Ci | null>>("github_checks", { path: repo.path, oids })
        .then((found) => {
          if (cancelled) return;
          const moved = Object.entries(found).filter(([oid, c]) => JSON.stringify(c) !== JSON.stringify(ci.current.get(oid)));
          for (const [oid, c] of moved) ci.current.set(oid, c);
          if (moved.length) setCiTick((t) => t + 1);
        })
        // Unreachable: the marks stay as they were.
        .catch(() => {})
        .finally(() => (reading = false));
    };
    read();
    const timer = window.setInterval(read, CI_POLL_MS);
    document.addEventListener("visibilitychange", read);
    return () => {
      cancelled = true;
      window.clearInterval(timer);
      document.removeEventListener("visibilitychange", read);
    };
  }, [ciFor, repo.path, active, anyOpen, openInView]);

  // Fetch the chunks the window needs.
  useEffect(() => {
    if (!summary) return;
    for (let c = Math.floor(from / CHUNK); c <= Math.floor((to - 1) / CHUNK); c++) fetchChunk(c);
  });

  // Hand the selected commits to the details pane once their rows are loaded.
  const sentOids = useRef("");
  useEffect(() => {
    const rows = [...sel.rows].sort((a, b) => a - b).slice(0, MAX_DETAILS);
    const missing = rows.filter((r) => !rowAt(r));
    if (missing.length) {
      new Set(missing.map((r) => Math.floor(r / CHUNK))).forEach(fetchChunk);
      return;
    }
    const oids = rows.map((r) => rowAt(r)!.oid);
    const joined = oids.join(",");
    if (joined !== sentOids.current) {
      sentOids.current = joined;
      onSelect(oids, !!sel.step);
    }
  });

  const reveal = useCallback((row: number, center = false) => {
    const el = scroller.current;
    if (!el) return;
    const top = row * ROW_H;
    if (center) el.scrollTop = Math.max(0, top - el.clientHeight / 2 + ROW_H / 2);
    else if (top < el.scrollTop) el.scrollTop = top;
    else if (top + ROW_H > el.scrollTop + el.clientHeight) el.scrollTop = top + ROW_H - el.clientHeight;
  }, []);

  const selectOnly = useCallback(
    (row: number, center = false) => {
      setSel({ rows: new Set([row]), lead: row, anchor: row });
      reveal(row, center);
    },
    [reveal],
  );

  // Jump to a commit picked in the branch tree (or a project's Stats, in another repo: that one
  // waits for the repo's own view).
  const jumped = useRef(0);
  useEffect(() => {
    if (!jump || !summary || jump.seq === jumped.current) return;
    if (loadingRef.current || !summary.key.startsWith(`${repo.path}\n`)) return;
    jumped.current = jump.seq;
    invoke<(number | null)[]>("graph_find", { key: summary.key, oids: [jump.oid] })
      .then(([row]) => {
        if (row === null || row === undefined) setNotice(`${jump.name} is not in this view.`);
        else {
          setNotice(null);
          selectOnly(row, true);
          scroller.current?.focus();
        }
      })
      .catch((e) => setNotice(String(e)));
    // Only a new jump request moves the selection, once its repo's view is there.
  }, [jump?.seq, summary?.key, loading]);

  const onRowDown = useCallback(
    (e: React.MouseEvent<HTMLDivElement>, i: number) => {
      if (e.button !== 0) return;
      const row = rowAt(i);
      const rect = e.currentTarget.getBoundingClientRect();
      const x = e.clientX - rect.left;
      const y = e.clientY - rect.top;
      const arrow = row && arrowAt(row, x, y);
      if (arrow && arrow.target !== null) {
        selectOnly(arrow.target, true);
        return;
      }
      const f = filterRef.current;
      const collapsed = f.collapseLinear || f.collapseRuns.length > 0;
      const gap = row && collapsed ? row.lines.find((l) => l.gap && Math.abs(x - laneX(l.from)) <= 4 && (l.up ? y < ROW_H / 2 : y > ROW_H / 2))?.gap : undefined;
      const shown = summaryRef.current;
      if (gap && shown) {
        // Open just this gap, as JetBrains expands one collapsed fragment per click.
        invoke<Gap>("graph_gap", { key: shown.key, up: gap[0], down: gap[1], runs: f.collapseRuns })
          .then((g) => {
            const runs = f.collapseRuns.filter((r) => !g.runs.includes(r));
            if (!f.collapseLinear && runs.length === f.collapseRuns.length) {
              setNotice("This dotted edge stands for commits the filters hide, not a collapsed branch.");
              return;
            }
            onFilter({ ...f, collapseRuns: runs, expanded: f.collapseLinear ? [...f.expanded, [g.up, g.down]] : f.expanded });
          })
          .catch((e) => setNotice(String(e)));
        return;
      }
      const hit = row && x < graphWidth(row) ? colorAt(row, x, y) : null;
      if (hit?.edge) {
        // Collapse the run of the branch this edge belongs to: the nearest commit of its color.
        for (let d = 0; d < 400; d++) {
          for (const r of d === 0 ? [i] : [i - d, i + d]) {
            const near = rowAt(r);
            if (near && near.color === hit.color) {
              setHover(null);
              onFilter({ ...f, collapseRuns: [...f.collapseRuns, near.oid] });
              return;
            }
          }
        }
      }
      const s = selRef.current;
      if (e.ctrlKey || e.metaKey) {
        const rows = new Set(s.rows);
        if (rows.has(i)) rows.delete(i);
        else rows.add(i);
        setSel({ rows, lead: i, anchor: i });
      } else if (e.shiftKey && s.anchor >= 0) {
        setSel({ rows: range(s.anchor, i), lead: i, anchor: s.anchor });
      } else {
        setSel({ rows: new Set([i]), lead: i, anchor: i });
      }
    },
    [rowAt, selectOnly, onFilter],
  );

  // A row's context menu: operations on its commit.
  /**
   * The row menu; `pair` holds two selected commits, older first, to compare, `picks` the
   * commits a cherry-pick takes (null while a selected row is not loaded), and `rows` the rows
   * a summary takes, top first (loaded or not: the core reads them from the view).
   */
  const [menu, setMenu] = useState<{ x: number; y: number; oid: string; pair: [string, string] | null; picks: string[] | null; rows: number[] } | null>(null);
  useEffect(() => {
    if (!menu) return;
    const close = () => setMenu(null);
    const escape = (e: KeyboardEvent) => e.key === "Escape" && close();
    document.addEventListener("mousedown", close);
    document.addEventListener("keydown", escape);
    window.addEventListener("blur", close);
    return () => {
      document.removeEventListener("mousedown", close);
      document.removeEventListener("keydown", escape);
      window.removeEventListener("blur", close);
    };
  }, [menu]);
  const onRowMenu = useCallback(
    (e: React.MouseEvent<HTMLDivElement>, i: number) => {
      e.preventDefault();
      const row = rowAt(i);
      if (!row) return;
      const rows = selRef.current.rows;
      if (!rows.has(i)) setSel({ rows: new Set([i]), lead: i, anchor: i });
      // Two commits picked: the lower row is the older one, the left side.
      const two = rows.has(i) && rows.size === 2 ? [...rows].sort((a, b) => b - a).map((r) => rowAt(r)?.oid) : [];
      const pair: [string, string] | null = two.length === 2 && two[0] && two[1] ? [two[0], two[1]] : null;
      const picked = rows.has(i) ? [...rows].sort((a, b) => a - b).map((r) => rowAt(r)?.oid) : [row.oid];
      const picks = picked.every((o): o is string => !!o) ? picked : null;
      const summed = rows.has(i) ? [...rows].sort((a, b) => a - b) : [i];
      setMenu({ x: e.clientX, y: e.clientY, oid: row.oid, pair, picks, rows: summed });
    },
    [rowAt],
  );

  const ranks = useMemo(() => branchRanks(refs?.refs ?? [], loadFavorites(repo.id), me), [refs, me, repo.id]);
  const onRefMenu = useCallback((e: React.MouseEvent, labels: RefLabel[]) => {
    setRefMenu({ x: e.clientX, y: e.clientY, refs: labels });
  }, []);

  // Claude's summaries kept on their commits: an AI mark on the row each sits on, its commits
  // tinted while it is hovered or open, and its popup.
  const [aiMarks, setAiMarks] = useState<SummaryMark[]>([]);
  const [aiHover, setAiHover] = useState<SummaryMark | null>(null);
  /** The open popup: the summaries on the row it opened from, and where. */
  const [popup, setPopup] = useState<{ ids: number[]; x: number; y: number } | null>(null);
  /** The summary the popup shows, whose commits stay tinted. */
  const [shown, setShown] = useState<SummaryMark | null>(null);
  const summariesVersion = useSummariesVersion(repo.id);
  useEffect(() => {
    setAiHover(null);
    if (!summary || !summary.key.startsWith(`${repo.path}\n`)) {
      setAiMarks([]);
      return;
    }
    let cancelled = false;
    invoke<SummaryMark[]>("claude_summaries", { id: repo.id, key: summary.key })
      .then((m) => !cancelled && setAiMarks(m))
      .catch(() => !cancelled && setAiMarks([]));
    return () => {
      cancelled = true;
    };
    // Every load of the view (a reload moves rows) and every change to the kept summaries.
  }, [summary, repo.id, repo.path, summariesVersion]);
  useEffect(() => {
    setPopup(null);
    setShown(null);
  }, [repo.id]);
  /** The marks of each row, newest first. */
  const aiByRow = useMemo(() => {
    const by = new Map<number, SummaryMark[]>();
    for (const m of aiMarks) by.set(m.row, [...(by.get(m.row) ?? []), m]);
    return by;
  }, [aiMarks]);
  const popupMarks = useMemo(
    () => (popup ? popup.ids.map((id) => aiMarks.find((m) => m.id === id)).filter((m): m is SummaryMark => !!m) : []),
    [popup, aiMarks],
  );
  // Its summaries deleted, or no longer in the view: the popup closes.
  useEffect(() => {
    if (popup && popupMarks.length === 0 && !loading) {
      setPopup(null);
      setShown(null);
    }
  }, [popup, popupMarks.length, loading]);
  const closePopup = useCallback(() => {
    setPopup(null);
    setShown(null);
  }, []);
  const tintedMark = aiHover ?? (popup ? shown : null);
  const tinted = useMemo(() => new Set(tintedMark?.rows ?? []), [tintedMark]);

  // Summaries being asked for, by the commit their mark will sit on; and the last one finished.
  const runs = useRuns();
  const running = useMemo(() => new Set(runs.filter((r) => r.repoId === repo.id).map((r) => r.anchor)), [runs, repo.id]);
  const runningCount = runs.filter((r) => r.repoId === repo.id).reduce((n, r) => n + r.count, 0);
  const finished = useFinished();
  const finishedSeen = useRef(finished?.seq ?? 0);
  const openWhenMarked = useRef<number | null>(null);

  /** Opens the popup of the summaries on `row`, below its AI mark (scrolled into view first). */
  const openPopupAt = useCallback(
    (row: number, ids: number[]) => {
      const el = scroller.current;
      if (!el) return;
      reveal(row, row * ROW_H < el.scrollTop || (row + 1) * ROW_H > el.scrollTop + el.clientHeight);
      const rect = el.getBoundingClientRect();
      const shownRow = rowAt(row);
      const x = rect.left + (shownRow ? graphWidth(shownRow) : 40);
      const y = rect.top + row * ROW_H - el.scrollTop + ROW_H + 2;
      setPopup({ ids, x, y });
    },
    [reveal, rowAt],
  );
  useEffect(() => {
    if (!finished || finished.seq === finishedSeen.current) return;
    finishedSeen.current = finished.seq;
    // Only in the repo it was asked in, while the Log shows it.
    if (finished.repoId !== repo.id) return;
    if (finished.error) setNotice(finished.error);
    else if (finished.summary) openWhenMarked.current = finished.summary.id;
  }, [finished, repo.id]);
  useEffect(() => {
    const want = openWhenMarked.current;
    if (want === null) return;
    const mark = aiMarks.find((m) => m.id === want);
    if (!mark) return;
    openWhenMarked.current = null;
    openPopupAt(mark.row, (aiByRow.get(mark.row) ?? [mark]).map((m) => m.id));
  }, [aiMarks, aiByRow, openPopupAt]);

  const onAi = useCallback(
    (e: React.MouseEvent<HTMLSpanElement>, row: number, how: "enter" | "leave" | "click") => {
      const marks = aiByRow.get(row);
      if (how === "leave") setAiHover(null);
      if (!marks) return;
      if (how === "enter") setAiHover(marks[0]);
      if (how === "click") {
        const r = e.currentTarget.getBoundingClientRect();
        setAiHover(null);
        setPopup((p) => (p && p.ids[0] === marks[0].id ? null : { ids: marks.map((m) => m.id), x: r.left, y: r.bottom + 4 }));
      }
    },
    [aiByRow],
  );

  /** A commit a summary cites: selected in this view, or a note that the view does not show it. */
  const jumpTo = useCallback(
    (oid: string, short: string) => {
      const s = summaryRef.current;
      if (!s) return;
      invoke<(number | null)[]>("graph_find", { key: s.key, oids: [oid] })
        .then(([row]) => {
          if (row === null || row === undefined) setNotice(`${short} is not in this view.`);
          else selectOnly(row, true);
        })
        .catch((e) => setNotice(String(e)));
    },
    [selectOnly],
  );

  const onRowMove = useCallback(
    (e: React.MouseEvent<HTMLDivElement>, i: number) => {
      const row = rowAt(i);
      if (!row) return;
      const rect = e.currentTarget.getBoundingClientRect();
      const x = e.clientX - rect.left;
      const y = e.clientY - rect.top;
      const arrow = arrowAt(row, x, y);
      const hit = x < graphWidth(row) ? colorAt(row, x, y) : null;
      setHover(hit ? hit.color : null);
      const el = e.currentTarget;
      el.style.cursor = arrow?.target != null || hit?.edge ? "pointer" : "";
      el.title = arrow
        ? arrow.target === null
          ? "The parent is not in the log"
          : `Jump to the other end of this edge (row ${(arrow.target + 1).toLocaleString()})`
        : hit?.edge
          ? "Click to collapse this branch's commits into a dotted edge (a click on a dotted edge opens it)"
          : "";
    },
    [rowAt],
  );

  /** ← and →: the selected commit's first parent or nearest child, as the JetBrains log has them. */
  const toNeighbor = (row: number, which: "parent" | "child") => {
    const s = summaryRef.current;
    if (!s) return;
    invoke<Neighbors>("graph_neighbors", { key: s.key, row })
      .then((n) => {
        if (summaryRef.current?.key !== s.key || selRef.current.lead !== row) return;
        const to = which === "parent" ? n.parent : n.child;
        if (to === null) {
          setNotice(
            which === "child"
              ? "No commit in this view has it as a parent."
              : n.parentHidden
                ? "Its parent is not in this view."
                : "This is a first commit: it has no parent.",
          );
          return;
        }
        setNotice(null);
        const next: Selection = { rows: new Set([to]), lead: to, anchor: to, step: true };
        selRef.current = next;
        setSel(next);
        reveal(to);
      })
      .catch((e) => setNotice(String(e)));
  };

  /** When g was pressed alone: a second g within a second goes to the top (Vim's gg). */
  const gPressed = useRef(0);
  const onKeyDown = (e: React.KeyboardEvent) => {
    if (!total) return;
    const page = Math.max(1, Math.floor(viewport.height / ROW_H) - 1);
    // The ref, not the render's state: two keys can land before React renders again.
    const current = selRef.current;
    const lead = current.lead;
    const plain = !e.ctrlKey && !e.metaKey && !e.altKey;
    const gg = e.key === "g" && plain && Date.now() - gPressed.current < 1000;
    gPressed.current = e.key === "g" && plain && !gg ? Date.now() : 0;
    let target: number | null = null;
    // Steps move the current place of Back and Forward; jumps (Home, End, G, gg) make a new one.
    let step = true;
    // Shift extends the selection with the arrows and pages, not with the Vim keys.
    let extend = e.shiftKey;
    switch (e.key) {
      case "Escape":
        if (highlight) {
          e.preventDefault();
          onClearHighlight();
        }
        return;
      case "ArrowDown":
        target = lead + 1;
        break;
      case "ArrowUp":
        target = lead < 0 ? 0 : lead - 1;
        break;
      case "ArrowLeft":
      case "ArrowRight":
        // Alt (and Ctrl+Alt) with the arrows are Back and Forward, handled by the app.
        if (!plain || e.shiftKey) return;
        e.preventDefault();
        if (lead >= 0) toNeighbor(lead, e.key === "ArrowLeft" ? "parent" : "child");
        return;
      case "PageDown":
        target = lead + page;
        break;
      case "PageUp":
        target = lead - page;
        break;
      case "Home":
        target = 0;
        step = false;
        break;
      case "End":
        target = total - 1;
        step = false;
        break;
      case "j":
      case "k":
        if (!plain || e.shiftKey) return;
        target = e.key === "j" ? lead + 1 : lead < 0 ? 0 : lead - 1;
        extend = false;
        break;
      case "G":
        if (!plain) return;
        target = total - 1;
        step = false;
        extend = false;
        break;
      case "g":
        if (!gg) return;
        target = 0;
        step = false;
        break;
      case "d":
      case "u":
        // Vim's Ctrl+D and Ctrl+U: half a page.
        if (!e.ctrlKey || e.altKey || e.shiftKey) return;
        target = lead + (e.key === "d" ? 1 : -1) * Math.max(1, Math.floor(page / 2));
        extend = false;
        break;
      case "/":
      case "l":
        // Vim's / and the JetBrains log's Ctrl+L: the search box.
        if (e.key === "/" ? !plain : !(e.ctrlKey && !e.altKey && !e.shiftKey)) return;
        e.preventDefault();
        scroller.current?.closest(".log")?.querySelector<HTMLInputElement>(".search-box input")?.select();
        return;
      case "a":
        if (e.ctrlKey || e.metaKey) {
          e.preventDefault();
          setSel({ rows: range(0, total - 1), lead: Math.max(lead, 0), anchor: 0 });
        }
        return;
      default:
        return;
    }
    e.preventDefault();
    target = Math.max(0, Math.min(total - 1, target));
    const next: Selection =
      extend && current.anchor >= 0
        ? { rows: range(current.anchor, target), lead: target, anchor: current.anchor, step }
        : { rows: new Set([target]), lead: target, anchor: target, step };
    selRef.current = next;
    setSel(next);
    reveal(target);
  };

  const scrolledRows = useRef(0);
  const gcTimer = useRef<number | undefined>(undefined);
  const onScroll = () => {
    const el = scroller.current;
    if (!el) return;
    const first = Math.floor(el.scrollTop / ROW_H / STEP) * STEP;
    if (first === viewport.first) return;
    scrolledRows.current += Math.abs(first - viewport.first);
    setViewport((v) => ({ ...v, first }));
    // After a long scroll comes to rest, collect its garbage at once rather than whenever the
    // webview gets to it (the window flags expose gc; see tauri.conf.json).
    window.clearTimeout(gcTimer.current);
    gcTimer.current = window.setTimeout(() => {
      const gc = (window as unknown as { gc?: () => void }).gc;
      if (gc && scrolledRows.current > GC_AFTER_ROWS) gc();
      scrolledRows.current = 0;
    }, GC_DELAY);
  };

  // Paint the lanes of the rendered window, again when the theme changes.
  const theme = useTheme();
  const windowRows: (GraphRow | undefined)[] = [];
  for (let i = from; i < to; i++) windowRows.push(rowAt(i));
  const canvasWidth = Math.max(40, ...windowRows.map((r) => (r ? graphWidth(r) : 0)));
  useLayoutEffect(() => {
    const c = canvas.current;
    if (!c) return;
    const dpr = window.devicePixelRatio || 1;
    const w = canvasWidth;
    const h = Math.max(1, (to - from) * ROW_H);
    if (c.width !== Math.round(w * dpr) || c.height !== Math.round(h * dpr)) {
      c.width = Math.round(w * dpr);
      c.height = Math.round(h * dpr);
      c.style.width = `${w}px`;
      c.style.height = `${h}px`;
    }
    const g = c.getContext("2d");
    if (!g) return;
    g.setTransform(dpr, 0, 0, dpr, 0, 0);
    g.clearRect(0, 0, w, h);
    // The head commit's ring is cut in the row's own background.
    const { bg, current, selected } = theme.vars;
    const aiRow = theme.vars["ai-row"];
    paintGraph(
      g,
      windowRows,
      0,
      (row) => (sel.rows.has(row.row) ? selected : tinted.has(row.row) ? aiRow : row.inHead && view.tintCurrent ? current : bg),
      hover ?? highlight?.color ?? null,
    );
  });

  // While a summary's commits are tinted, ticks along the scrollbar's edge show where those out of
  // view are, one per quarter percent of the track at most.
  const scrolls = total * ROW_H > viewport.height;
  const ticks = useMemo(() => {
    if (!tinted.size || !total || !scrolls) return [];
    const at = new Set<number>();
    for (const r of tinted) at.add(Math.round((r / total) * 400) / 4);
    return [...at];
  }, [tinted, total, scrolls]);

  const isMine = (row: GraphRow) =>
    view.boldMine && !!me && (me.emails.includes(row.email.toLowerCase()) || me.names.includes(row.author));
  const columns = rowColumns(view);

  return (
    <div className="log">
      <Toolbar
        repo={repo}
        filter={filter}
        onFilter={onFilter}
        refs={refs}
        me={me}
        summary={summary}
        loading={loading}
        searching={searching}
        view={view}
        onView={changeView}
        onRefresh={refresh}
        onOperation={onOperation}
        compareBase={actions.compareBase}
        highlight={highlight}
        onClearHighlight={onClearHighlight}
      />
      <div className="log-body">
        <div className="log-scroll" ref={scroller} tabIndex={0} onScroll={onScroll} onKeyDown={onKeyDown} onMouseLeave={() => setHover(null)}>
          <div className="log-spacer" style={{ height: total * ROW_H }}>
            <div className="log-window" style={{ top: from * ROW_H }}>
              <canvas ref={canvas} className="log-canvas" />
            </div>
            {windowRows.map((row, k) => {
              const i = from + k;
              return (
                <LogRow
                  key={i % span}
                  index={i}
                  row={row}
                  selected={sel.rows.has(i)}
                  mine={row ? isMine(row) : false}
                  ci={row ? ci.current.get(row.oid) : undefined}
                  env={row ? envByOid.get(row.oid.toLowerCase()) : undefined}
                  bookmark={row ? bookmarked.get(row.oid) : undefined}
                  ai={aiByRow.get(i)}
                  aiRunning={!!row && running.has(row.oid)}
                  tinted={tinted.has(i)}
                  github={github}
                  view={view}
                  columns={columns}
                  ranks={ranks}
                  onRefMenu={onRefMenu}
                  onDown={onRowDown}
                  onMove={onRowMove}
                  onMenu={onRowMenu}
                  onAi={onAi}
                />
              );
            })}
          </div>
        </div>
        {ticks.length > 0 && (
          <div className="ai-ticks" aria-hidden>
            {ticks.map((t) => (
              <div key={t} style={{ top: `${t}%` }} />
            ))}
          </div>
        )}
        {runningCount > 0 && (
          <div className="log-notice ai-running">
            <span className="fetching" aria-hidden />
            Claude is reading {runningCount === 1 ? "1 commit" : `${runningCount.toLocaleString("en-US")} commits`}…
          </div>
        )}
        {popup && popupMarks.length > 0 && (
          <SummaryPopup
            repo={repo}
            marks={popupMarks}
            x={popup.x}
            y={popup.y}
            claude={claude}
            running={running}
            onShow={setShown}
            onClose={closePopup}
            onJump={jumpTo}
            onSelect={(m) => {
              setSel({ rows: new Set(m.rows), lead: m.row, anchor: m.row });
              reveal(m.row, true);
              setPopup(null);
              setShown(null);
              scroller.current?.focus();
            }}
            onAgain={(s) => summarize(repo, { oids: s.oids }, s.anchor, true)}
          />
        )}
        {error && <div className="log-message warn">{error}</div>}
        {!error && summary && total === 0 && (
          <div className="log-message">{JSON.stringify({ ...filter, dateOrder: false }) === JSON.stringify(NO_FILTER) ? "No commits yet." : "No commits match the filters."}</div>
        )}
        {!error && !summary && loading && <div className="log-message">Reading the history of {repo.name}…</div>}
        {notice && (
          <div className="log-notice" onClick={() => setNotice(null)}>
            {notice}
          </div>
        )}
        {refMenu &&
          (() => {
            const prefix = { local: "refs/heads/", remote: "refs/remotes/", tag: "refs/tags/" } as Record<string, string>;
            const found = refMenu.refs
              .map((l) => refs?.refs.find((r) => r.full === `${prefix[l.kind] ?? ""}${l.name}`))
              .filter((r): r is NonNullable<typeof r> => !!r);
            return (
              found.length > 0 && (
                <BranchMenu {...actions} onOperation={onOperation} x={refMenu.x} y={refMenu.y} refs={found} onClose={() => setRefMenu(null)} />
              )
            );
          })()}
        {menu && (
          <div className="context-menu" style={{ left: menu.x, top: menu.y }} onMouseDown={(e) => e.stopPropagation()}>
            {claude?.installed && (
              <>
                <button
                  className="menu-item"
                  disabled={!claude.loggedIn || menu.rows.length > MAX_PICK || !summary}
                  title={
                    !claude.loggedIn
                      ? "Sign in to Claude Code first: click Claude in the status bar"
                      : menu.rows.length > MAX_PICK
                        ? `Pick at most ${MAX_PICK.toLocaleString("en-US")} commits to summarize`
                        : "Claude Code reads their messages and the files they changed (read only, nothing runs) and writes a summary, kept on the topmost of them"
                  }
                  onClick={() => {
                    const s = summaryRef.current;
                    setMenu(null);
                    if (!s) return;
                    summarize(repo, { key: s.key, rows: menu.rows }, rowAt(menu.rows[0])?.oid ?? "", false);
                  }}
                >
                  {menu.rows.length > 1 ? `Summarize these ${menu.rows.length.toLocaleString("en-US")} with Claude` : "Summarize with Claude"}
                  {menu.rows.length > MAX_PICK && <span className="menu-command">at most {MAX_PICK.toLocaleString("en-US")}</span>}
                </button>
                <div className="menu-separator" />
              </>
            )}
            {menu.pair && (
              <>
                <button
                  className="menu-item"
                  title={`Every difference from ${menu.pair[0].slice(0, 8)} (older, left) to ${menu.pair[1].slice(0, 8)} (right): git diff A B`}
                  onClick={() => {
                    if (menu.pair) actions.onBetween(menu.pair[0], menu.pair[1]);
                    setMenu(null);
                  }}
                >
                  Compare these two
                </button>
                <div className="menu-separator" />
              </>
            )}
            {deployable && ciActions?.deploy && (
              <>
                {envLabels?.default && (
                  <button
                    className="menu-item"
                    title="Opens the deploy dialog for this commit: nothing is sent before you confirm there"
                    onClick={() => {
                      ciActions.deploy?.(menu.oid, envLabels.default);
                      setMenu(null);
                    }}
                  >
                    Deploy to {envLabels.default}…
                  </button>
                )}
                <button
                  className="menu-item"
                  title="Deploy this commit to a target you choose"
                  onClick={() => {
                    ciActions.deploy?.(menu.oid, null);
                    setMenu(null);
                  }}
                >
                  Deploy…
                </button>
                <div className="menu-separator" />
              </>
            )}
            <button
              className="menu-item"
              onClick={() => {
                onOperation({ kind: "create", tag: false, name: "", at: menu.oid, push: false });
                setMenu(null);
              }}
            >
              New branch at {menu.oid.slice(0, 8)}…
            </button>
            <button
              className="menu-item"
              onClick={() => {
                onOperation({ kind: "create", tag: true, name: "", at: menu.oid, push: false });
                setMenu(null);
              }}
            >
              New tag at {menu.oid.slice(0, 8)}…
            </button>
            <button
              className="menu-item"
              disabled={!menu.picks}
              title={
                menu.picks
                  ? "Copy the commits, oldest first, onto a local branch with git replay, without a checkout"
                  : "Part of the selection is not loaded: scroll through it first"
              }
              onClick={() => {
                if (!menu.picks) return;
                const onto = pickTargets(refs?.refs ?? [], loadFavorites(repo.id), me).find((t) => !t.disabled)?.name ?? "";
                onOperation({ kind: "cherryPick", commits: menu.picks, onto, push: false });
                setMenu(null);
              }}
            >
              {menu.picks && menu.picks.length > 1 ? `Cherry-pick these ${menu.picks.length} onto…` : "Cherry-pick onto…"}
            </button>
            <div className="menu-separator" />
            <button
              className="menu-item"
              onClick={() => {
                navigator.clipboard.writeText(menu.oid);
                setMenu(null);
              }}
            >
              Copy the commit hash
            </button>
            <button
              className="menu-item"
              disabled={!menu.picks}
              title={
                menu.picks
                  ? "The commits, oldest first, as git format-patch writes them (message, author, date and diff), which git am applies"
                  : "Part of the selection is not loaded: scroll through it first"
              }
              onClick={() => {
                const oids = menu.picks ? [...menu.picks].reverse() : [];
                setMenu(null);
                if (!oids.length) return;
                invoke<PatchText>("commit_patch", { path: repo.path, oids })
                  .then((p) => {
                    if (!p.commits) {
                      setNotice("A merge has no patch of its own: nothing was copied.");
                      return;
                    }
                    navigator.clipboard.writeText(p.text);
                    const size = p.text.length < 1024 ? `${p.text.length} bytes` : `${Math.round(p.text.length / 1024).toLocaleString("en-US")} KB`;
                    setNotice(
                      `Copied the patch of ${p.commits === 1 ? "1 commit" : `${p.commits} commits`} (${size})` +
                        (p.merges ? `; ${p.merges === 1 ? "a merge was" : `${p.merges} merges were`} left out (a merge has no patch of its own)` : "") +
                        (p.cut ? "; cut at 5 MB" : "") +
                        ".",
                    );
                  })
                  .catch((e) => setNotice(String(e)));
              }}
            >
              {menu.picks && menu.picks.length > 1 ? `Copy these ${menu.picks.length} as a patch` : "Copy as patch"}
            </button>
          </div>
        )}
      </div>
    </div>
  );
}

type RowProps = {
  index: number;
  row: GraphRow | undefined;
  selected: boolean;
  mine: boolean;
  ci: Ci | null | undefined;
  /** The row's bookmark: its letter or digit, null for one without, undefined for none. */
  bookmark: string | null | undefined;
  /** Claude's summaries whose AI mark sits on this row, newest first. */
  ai: SummaryMark[] | undefined;
  /** A summary to be marked here is being asked for. */
  aiRunning: boolean;
  /** One of the commits of the summary hovered or open. */
  tinted: boolean;
  /** Deploy targets on this commit. */
  env: EnvMark[] | undefined;
  github: GithubRepo | null;
  view: ViewOptions;
  columns: string;
  ranks: BranchRanks;
  onRefMenu: (e: React.MouseEvent, refs: RefLabel[]) => void;
  onDown: (e: React.MouseEvent<HTMLDivElement>, index: number) => void;
  onMove: (e: React.MouseEvent<HTMLDivElement>, index: number) => void;
  onMenu: (e: React.MouseEvent<HTMLDivElement>, index: number) => void;
  onAi: (e: React.MouseEvent<HTMLSpanElement>, index: number, how: "enter" | "leave" | "click") => void;
};

const LogRow = memo(function LogRow({ index, row, selected, mine, ci, env, bookmark, ai, aiRunning, tinted, github, view, columns, ranks, onRefMenu, onDown, onMove, onMenu, onAi }: RowProps) {
  const base = selected ? "lrow selected" : row?.inHead && view.tintCurrent ? "lrow current" : "lrow";
  const dimmed = view.dimMerges && row && row.parents > 1 ? `${base} merge-dim` : base;
  const cls = tinted ? `${dimmed} ai-covered` : dimmed;
  return (
    <div
      className={cls}
      style={{ top: index * ROW_H, gridTemplateColumns: columns }}
      onMouseDown={(e) => onDown(e, index)}
      onMouseMove={(e) => onMove(e, index)}
      onContextMenu={(e) => onMenu(e, index)}
    >
      {/* The same cells whether or not the row has arrived, so a recycled element keeps them. */}
      <div className={view.refsLeft ? "c-subject refs-left" : "c-subject"} style={{ paddingLeft: row ? graphWidth(row) : 0 }}>
        {row?.unseen && (
          <span className="unseen-tag" title="New on origin since you last opened this repo">
            new
          </span>
        )}
        {bookmark !== undefined && (
          <span className="bm" title={bookmark ? `Bookmark ${bookmark}: Ctrl+${bookmark} or ' then ${bookmark} comes back here` : "Bookmarked (F11)"}>
            {bookmark ?? "★"}
          </span>
        )}
        {row && (ai || aiRunning) && (
          <span
            className={aiRunning ? "ai-mark running" : "ai-mark"}
            title={
              aiRunning
                ? "Claude is reading these commits…"
                : ai
                  ? `${ai[0].headline}\n${coverage(ai[0])}${ai.length > 1 ? `, and ${ai.length - 1} more ${ai.length === 2 ? "summary" : "summaries"}` : ""}. Click to read it.`
                  : ""
            }
            onMouseDown={(e) => e.stopPropagation()}
            onMouseEnter={(e) => onAi(e, index, "enter")}
            onMouseLeave={(e) => onAi(e, index, "leave")}
            onClick={(e) => ai && onAi(e, index, "click")}
          >
            {aiRunning ? "AI …" : ai && ai.length > 1 ? `AI ${ai.length}` : "AI"}
          </span>
        )}
        <span className="subject-text">{row?.subject}</span>
        {row && <RefLabels refs={row.refs} ranks={ranks} onMenu={onRefMenu} tagNames={view.tagNames} compact={view.compactRefs} env={env} />}
      </div>
      {view.author && <div className={mine ? "c-author mine" : "c-author"}>{row?.author}</div>}
      {view.date && <div className="c-date">{row && logDate(row.time)}</div>}
      {view.hash && <div className="c-hash">{row?.oid.slice(0, 8)}</div>}
      {view.ci && <div className="c-ci">{row && ci && github && <CiMark ci={ci} repo={github} oid={row.oid} />}</div>}
    </div>
  );
});
