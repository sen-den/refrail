import { useCallback, useEffect, useMemo, useRef, useState, type MouseEvent as ReactMouseEvent, type PointerEvent as ReactPointerEvent } from "react";
import { invoke } from "@tauri-apps/api/core";
import type { CodeMap, Repo } from "../types";
import type { Palette } from "../theme/palette";
import { getPalette, uiFontStack, useTheme } from "../theme/store";
import type { StatsScope } from "./StatsView";
import { Simulation, type SimLink, type SimNode } from "./force";
import {
  coupling,
  deriveTree,
  firstOpen,
  holders,
  isLeaf,
  layout,
  GRAINS,
  mainOwner,
  PEOPLE_MAX,
  SHARED_MIN,
  SHOWN_MAX,
  strongest,
  replaySteps,
  totalsAt,
  type Grain,
  type Pair,
  type Shown,
  type ShownKind,
} from "./mapModel";

/** Categorical slots 1–7 of the theme's chart palette (validated per mode) for the seven people holding the most lines; the rest are neutral. */
const SLOTS = 7;
const PEOPLE_KEY = "stats.map.people";
const LINKS_KEY = "stats.map.links";
const GRAIN_KEY = "stats.map.step";
/** While blame reads in the background, the map is asked for again this often. */
const POLL_MS = 5000;
/** A step of the replay, by its length. */
const PLAY_MS: Record<Grain, number> = { week: 120, month: 350, quarter: 700 };
/** A share of the canvas the circles of the whole tip cover at the first look. */
const COVER = 0.12;
/** A person is joined to this many of the nodes they hold the most of, the biggest. */
const PERSON_LINKS = 8;

const count = (n: number) => Math.round(n).toLocaleString("en-US");
const plural = (n: number, one: string, many: string) => `${count(n)} ${Math.round(n) === 1 ? one : many}`;
const percent = (part: number, whole: number) => (whole > 0 ? `${Math.round((part / whole) * 100)}%` : "—");
/** A person's slot's color in the theme drawn with; -1 is the neutral "other". */
const personColor = (t: Palette, p: number) => (p >= 0 && p < SLOTS ? t.series[p] : t.vars["series-other"]);

type Props = {
  scope: StatsScope;
  /** The period of the links: the commits of this many days up to the step shown (0: all). */
  days: number;
  /** Bumped when a repo's refs move. */
  version: number;
  /** Filters a repo's log to a path and shows it. */
  onShowPath: (repo: Repo, path: string) => void;
  /** Filters the log to an author and shows it; a project has no one log. */
  onShowAuthor: ((name: string) => void) | null;
  /** A file's history up to the map's trunk tip, in a History tab of its repo. */
  onShowHistory: ((repo: Repo, path: string, rev: string) => void) | null;
  /** A file as the map's trunk tip has it, in the Files tab of its repo. */
  onOpenFile: ((repo: Repo, path: string, rev: string) => void) | null;
};

type View = { x: number; y: number; k: number };

/** What the map keeps of a repo or project while the app runs: leaving the tab keeps the layout. */
type Memory = {
  open: Set<string>;
  /** The first look opened its folders (a repo's dominant one): later looks keep what the user left. */
  opened: boolean;
  pos: Map<string, { x: number; y: number }>;
  view: View | null;
  /** The view was panned or zoomed by hand: a first look does not fit it. */
  touched: boolean;
  /** The end of the step shown (days since 1970-01-01, excluded); null for now. */
  until: number | null;
  scale: number | null;
  selected: string | null;
};
const memories = new Map<string, Memory>();
function memoryOf(id: string): Memory {
  let m = memories.get(id);
  if (!m) memories.set(id, (m = { open: new Set(), opened: false, pos: new Map(), view: null, touched: false, until: null, scale: null, selected: null }));
  return m;
}

/** A node as drawn: a shown node of the tree, or a person. */
type Drawn = SimNode & {
  kind: ShownKind | "person";
  /** Index into the layout's shown nodes; -1 for a person. */
  shown: number;
  person: number;
  /** The color's person slot (see personColor). */
  color: number;
  unread: boolean;
  label: string;
};
type DrawnLink = SimLink & { kind: "tree" | "couple" | "person"; weight: number; pair: Pair | null };

/** The code map: the trunk's folders and files as a graph you can open, drag and replay. */
export default function MapView({ scope, days, version, onShowPath, onShowAuthor, onShowHistory, onOpenFile }: Props) {
  const memory = memoryOf(scope.id);
  const [loaded, setLoaded] = useState<{ key: string; data: CodeMap | null; error: string | null; at: number } | null>(null);
  const [tick, setTick] = useState(0);
  const reposJson = JSON.stringify(scope.repos.map((r) => ({ id: r.id, name: r.name, path: r.path })));
  const key = `${scope.id}|${scope.repos.map((r) => r.id).join(",")}|${version}`;

  useEffect(() => {
    let cancelled = false;
    invoke<CodeMap>("code_map", { repos: JSON.parse(reposJson) })
      .then((data) => !cancelled && setLoaded({ key, data, error: null, at: Date.now() / 1000 }))
      .catch((e) => !cancelled && setLoaded({ key, data: null, error: String(e), at: Date.now() / 1000 }));
    return () => {
      cancelled = true;
    };
  }, [key, reposJson, tick]);

  const data = loaded?.key.startsWith(`${scope.id}|`) ? loaded.data : null;
  const running = data?.repos.some((r) => r.running) ?? false;
  useEffect(() => {
    if (!running) return;
    const timer = setTimeout(() => setTick((t) => t + 1), POLL_MS);
    return () => clearTimeout(timer);
  }, [running, data]);

  if (loaded?.error && loaded.key.startsWith(`${scope.id}|`)) return <div className="placeholder error">{loaded.error}</div>;
  if (!data) return <div className="placeholder">Reading the trunk's files and history…</div>;
  return <MapBody data={data} loadedAt={loaded!.at} scope={scope} days={days} memory={memory} onShowPath={onShowPath} onShowAuthor={onShowAuthor} onShowHistory={onShowHistory} onOpenFile={onOpenFile} />;
}

function MapBody({
  data,
  loadedAt,
  scope,
  days,
  memory,
  onShowPath,
  onShowAuthor,
  onShowHistory,
  onOpenFile,
}: {
  data: CodeMap;
  loadedAt: number;
  scope: StatsScope;
  days: number;
  memory: Memory;
  onShowPath: (repo: Repo, path: string) => void;
  onShowAuthor: ((name: string) => void) | null;
  /** A file's history up to the map's trunk tip, in a History tab. */
  onShowHistory: ((repo: Repo, path: string, rev: string) => void) | null;
  onOpenFile: ((repo: Repo, path: string, rev: string) => void) | null;
}) {
  const [grain, setGrainState] = useState<Grain>(() => {
    const g = localStorage.getItem(GRAIN_KEY) as Grain | null;
    return g && GRAINS.includes(g) ? g : "month";
  });
  const steps = useMemo(() => replaySteps(data, grain), [data, grain]);
  const latest = steps.length - 1;
  const [until, setUntilState] = useState(memory.until);
  const tree = useMemo(() => deriveTree(data), [data]);
  const [open, setOpenState] = useState<Set<string>>(() => {
    if (!memory.opened) {
      memory.open = firstOpen(data, tree, totalsAt(data, tree, Infinity));
      memory.opened = true;
    }
    return new Set(memory.open);
  });
  const [showPeople, setShowPeople] = useState(() => localStorage.getItem(PEOPLE_KEY) !== "0");
  const [showLinks, setShowLinks] = useState(() => localStorage.getItem(LINKS_KEY) !== "0");
  const [selected, setSelectedState] = useState<string | null>(memory.selected);
  const [hover, setHover] = useState<{ key: string; x: number; y: number } | null>(null);
  const [playing, setPlaying] = useState(false);

  const setStep = (i: number) => {
    memory.until = i >= latest ? null : steps[i].end;
    setUntilState(memory.until);
  };
  // Another length of step keeps the moment shown: the step holding its last day.
  const setGrain = (g: Grain) => {
    localStorage.setItem(GRAIN_KEY, g);
    setGrainState(g);
    if (memory.until !== null) {
      const next = replaySteps(data, g);
      const i = next.findIndex((s) => s.end >= memory.until!);
      memory.until = i < 0 || i >= next.length - 1 ? null : next[i].end;
      setUntilState(memory.until);
    }
  };
  const setOpen = (next: Set<string>) => {
    memory.open = next;
    setOpenState(next);
  };
  const setSelected = (k: string | null) => {
    memory.selected = k;
    setSelectedState(k);
  };
  // Now follows new data; a step of the replay stays.
  const at = until === null ? latest : Math.min(latest, Math.max(0, steps.findIndex((s) => s.end >= until)));
  const past = at < latest;
  const untilDay = past ? steps[at].end - data.firstDay : Infinity;

  const totals = useMemo(() => totalsAt(data, tree, untilDay), [data, tree, untilDay]);
  const lay = useMemo(() => layout(data, tree, totals, open), [data, tree, totals, open]);
  const held = useMemo(() => holders(data, tree, lay, untilDay), [data, tree, lay, untilDay]);
  const owners = useMemo(() => held.map(mainOwner), [held]);
  const to = past ? steps[at].end * 86_400 : loadedAt;
  const from = days > 0 ? to - days * 86_400 : -Infinity;
  const coup = useMemo(() => coupling(data, lay, from, to), [data, lay, from, to]);
  const links = useMemo(() => (showLinks ? strongest(coup) : []), [coup, showLinks]);
  // The people holding the most of what is shown, by the lines they hold most of.
  const people = useMemo(() => {
    if (!showPeople) return [];
    const owned = new Map<number, number>();
    lay.shown.forEach((s, i) => {
      const o = owners[i];
      if (o && isLeaf(s)) owned.set(o.person, (owned.get(o.person) ?? 0) + s.lines);
    });
    return [...owned].sort((a, b) => b[1] - a[1] || a[0] - b[0]).slice(0, PEOPLE_MAX).map(([p]) => p);
  }, [showPeople, lay, owners]);
  const windowCommits = useMemo(() => {
    const by = new Map<number, number>();
    for (const c of data.commits) if (c.time > from && c.time <= to) by.set(c.person, (by.get(c.person) ?? 0) + 1);
    return by;
  }, [data, from, to]);

  // ---------------------------------------------------------------------------------------------
  // The simulation, kept across renders; its nodes keep their place by key.

  const wrapRef = useRef<HTMLDivElement>(null);
  const canvasRef = useRef<HTMLCanvasElement>(null);
  const simRef = useRef<Simulation>(null);
  if (!simRef.current) simRef.current = new Simulation();
  const sim = simRef.current;
  const pool = useRef(new Map<string, Drawn>());
  const view = useRef<View>(memory.view ?? { x: 0, y: 0, k: 1 });
  const size = useRef({ w: 0, h: 0 });
  const frame = useRef(0);
  const touched = useRef(memory.touched);
  const scene = useRef<{ nodes: Drawn[]; links: DrawnLink[]; selected: string | null; hover: string | null; shares: Map<string, number> | null }>({
    nodes: [],
    links: [],
    selected: null,
    hover: null,
    shares: null,
  });

  const draw = useCallback(() => {
    const canvas = canvasRef.current;
    if (!canvas) return;
    const ctx = canvas.getContext("2d");
    if (!ctx) return;
    const dpr = window.devicePixelRatio || 1;
    const { w, h } = size.current;
    const { x: vx, y: vy, k } = view.current;
    const { nodes, links, selected: sel, hover: hov, shares } = scene.current;
    // The theme's colors, read at each frame so a theme change shows at the next one.
    const t = getPalette();
    const OTHER = t.vars["series-other"];
    const SURFACE = t.vars.bg;
    const UNREAD = t.vars["viz-empty"];
    const TEXT = t.vars.text;
    const MUTED = t.vars.muted;
    const col = (slot: number) => personColor(t, slot);
    const font = uiFontStack();
    // The bitmap follows the box and the display's scale (a window moved to another screen).
    const bw = Math.max(1, Math.round(w * dpr));
    const bh = Math.max(1, Math.round(h * dpr));
    if (canvas.width !== bw || canvas.height !== bh) {
      canvas.width = bw;
      canvas.height = bh;
    }
    ctx.setTransform(1, 0, 0, 1, 0, 0);
    ctx.clearRect(0, 0, canvas.width, canvas.height);
    ctx.setTransform(dpr * k, 0, 0, dpr * k, dpr * vx, dpr * vy);
    const focus = sel ?? null;
    const related = new Set<string>();
    if (focus) {
      related.add(focus);
      for (const l of links) {
        // An open folder's entries stay bright with it; a file's links to its folder do not count.
        if (l.kind === "tree" && l.source.key !== focus) continue;
        if (l.source.key === focus) related.add(l.target.key);
        if (l.target.key === focus) related.add(l.source.key);
      }
    }
    const faded = (key: string) => focus !== null && shares === null && !related.has(key);

    // Links: the tree faint, change coupling light by strength, people in their color.
    ctx.lineWidth = 1 / k;
    ctx.strokeStyle = t.vars["map-tree-link"];
    ctx.beginPath();
    for (const l of links) {
      if (l.kind !== "tree") continue;
      ctx.moveTo(l.source.x, l.source.y);
      ctx.lineTo(l.target.x, l.target.y);
    }
    ctx.stroke();
    const strongestWeight = Math.max(1e-9, ...links.filter((l) => l.kind === "couple").map((l) => l.weight));
    for (const l of links) {
      if (l.kind === "tree") continue;
      const touches = focus !== null && (l.source.key === focus || l.target.key === focus);
      if (l.kind === "couple") {
        const f = l.weight / strongestWeight;
        ctx.globalAlpha = focus === null ? 0.18 + 0.45 * f : touches ? 0.85 : 0.06;
        ctx.strokeStyle = t.vars["map-couple-link"];
        ctx.lineWidth = (1 + 3 * f) / k;
        ctx.setLineDash([]);
      } else {
        ctx.globalAlpha = focus === null ? 0.4 : touches ? 0.9 : 0.08;
        ctx.strokeStyle = col((l.source as Drawn).kind === "person" ? (l.source as Drawn).color : (l.target as Drawn).color);
        ctx.lineWidth = 1.2 / k;
        ctx.setLineDash([3 / k, 3 / k]);
      }
      ctx.beginPath();
      ctx.moveTo(l.source.x, l.source.y);
      ctx.lineTo(l.target.x, l.target.y);
      ctx.stroke();
    }
    ctx.setLineDash([]);
    ctx.globalAlpha = 1;

    // Nodes: the code by size, biggest first; people last.
    for (const d of nodes) {
      const share = shares ? (shares.get(d.key) ?? 0) : null;
      ctx.globalAlpha = share !== null && d.kind !== "person" && d.kind !== "hub" && d.kind !== "root" ? 0.12 + 0.88 * share : faded(d.key) ? 0.25 : 1;
      if (d.kind === "person") {
        ctx.beginPath();
        ctx.arc(d.x, d.y, d.r, 0, Math.PI * 2);
        ctx.fillStyle = SURFACE;
        ctx.fill();
        ctx.lineWidth = 3 / k;
        ctx.strokeStyle = col(d.color);
        ctx.stroke();
      } else if (d.kind === "hub" || d.kind === "root") {
        ctx.beginPath();
        ctx.arc(d.x, d.y, d.r, 0, Math.PI * 2);
        ctx.fillStyle = d.kind === "root" ? MUTED : OTHER;
        ctx.fill();
      } else {
        ctx.beginPath();
        ctx.arc(d.x, d.y, d.r, 0, Math.PI * 2);
        ctx.fillStyle = d.unread ? UNREAD : col(d.color);
        ctx.fill();
        ctx.lineWidth = 2 / k;
        ctx.strokeStyle = SURFACE;
        if (d.unread) {
          ctx.setLineDash([3 / k, 3 / k]);
          ctx.strokeStyle = OTHER;
          ctx.lineWidth = 1.2 / k;
        }
        ctx.stroke();
        ctx.setLineDash([]);
        if (d.kind === "folder" || d.kind === "more") {
          // A folder that opens: an inner ring.
          ctx.beginPath();
          ctx.arc(d.x, d.y, Math.max(0, d.r - 4 / k), 0, Math.PI * 2);
          ctx.lineWidth = 1 / k;
          ctx.strokeStyle = t.vars["map-ring"];
          ctx.stroke();
        }
      }
      if (d.key === sel || d.key === hov) {
        ctx.globalAlpha = 1;
        ctx.beginPath();
        ctx.arc(d.x, d.y, d.r + 3 / k, 0, Math.PI * 2);
        ctx.lineWidth = (d.key === sel ? 2 : 1.2) / k;
        ctx.strokeStyle = TEXT;
        ctx.stroke();
      }
    }

    // Labels: open folders and people always; a file or folder when it is big enough on screen.
    ctx.textAlign = "center";
    ctx.textBaseline = "middle";
    ctx.lineJoin = "round";
    for (const d of nodes) {
      const onScreen = d.r * k;
      const always = d.kind === "hub" || d.kind === "root" || d.kind === "person";
      if (!always && onScreen < 16 && d.key !== hov && d.key !== sel) continue;
      const share = shares ? (shares.get(d.key) ?? 0) : null;
      ctx.globalAlpha = share !== null && !always ? 0.3 + 0.7 * share : faded(d.key) ? 0.35 : 1;
      // A big circle's name grows with it, up to 16 px.
      const px = d.kind === "root" ? 13 : always ? 11.5 : Math.max(11.5, Math.min(16, onScreen / 5));
      ctx.font = `${d.kind === "root" || d.kind === "hub" ? 600 : 400} ${px / k}px ${font}`;
      const width = ctx.measureText(d.label).width;
      let y = d.y + d.r + (px * 0.9) / k;
      if (d.kind === "hub" || d.kind === "root") y = d.y - d.r - (px * 0.8) / k;
      else if (d.kind !== "person" && width < d.r * 1.8) y = d.y;
      ctx.lineWidth = 3 / k;
      ctx.strokeStyle = SURFACE;
      ctx.strokeText(d.label, d.x, y);
      ctx.fillStyle = d.kind === "hub" || d.kind === "more" ? MUTED : TEXT;
      ctx.fillText(d.label, d.x, y);
    }
    ctx.globalAlpha = 1;
  }, []);

  const loop = useCallback(() => {
    frame.current = 0;
    if (!sim.resting) sim.tick();
    draw();
    if (!sim.resting) frame.current = requestAnimationFrame(loop);
  }, [draw, sim]);
  const kick = useCallback(() => {
    if (!frame.current) frame.current = requestAnimationFrame(loop);
  }, [loop]);

  const fit = useCallback(() => {
    const nodes = scene.current.nodes;
    const { w, h } = size.current;
    if (nodes.length === 0 || w === 0) return;
    let [x0, y0, x1, y1] = [Infinity, Infinity, -Infinity, -Infinity];
    for (const d of nodes) {
      x0 = Math.min(x0, d.x - d.r);
      y0 = Math.min(y0, d.y - d.r - 16);
      x1 = Math.max(x1, d.x + d.r);
      y1 = Math.max(y1, d.y + d.r + 16);
    }
    const k = Math.max(0.05, Math.min(3, Math.min(w / (x1 - x0 + 40), h / (y1 - y0 + 40))));
    view.current = { k, x: w / 2 - ((x0 + x1) / 2) * k, y: h / 2 - ((y0 + y1) / 2) * k };
  }, []);

  // A theme change: the map again in the new colors.
  const theme = useTheme();
  useEffect(() => {
    draw();
  }, [theme, draw]);

  // The canvas follows its box.
  useEffect(() => {
    const wrap = wrapRef.current;
    const canvas = canvasRef.current;
    if (!wrap || !canvas) return;
    const resize = () => {
      const r = wrap.getBoundingClientRect();
      const first = size.current.w === 0;
      size.current = { w: r.width, h: r.height };
      if (first && !memory.view) view.current = { x: r.width / 2, y: r.height / 2, k: 1 };
      draw();
    };
    resize();
    const observer = new ResizeObserver(resize);
    observer.observe(wrap);
    // A move to a screen of another scale keeps the box but not the pixels.
    let scaleQuery: MediaQueryList | null = null;
    const watchScale = () => {
      scaleQuery?.removeEventListener("change", onScale);
      scaleQuery = window.matchMedia(`(resolution: ${window.devicePixelRatio || 1}dppx)`);
      scaleQuery.addEventListener("change", onScale);
    };
    const onScale = () => {
      watchScale();
      draw();
    };
    watchScale();
    return () => {
      observer.disconnect();
      scaleQuery?.removeEventListener("change", onScale);
    };
  }, [draw, memory]);

  // Each layout, owner or link change rebuilds the drawn nodes, keeping each one's place.
  useEffect(() => {
    if (memory.scale === null) {
      const { w, h } = size.current.w > 0 ? size.current : { w: 1000, h: 600 };
      const total = data.nodes.reduce((s, n) => s + (n.file ? n.lines : 0), 0);
      memory.scale = Math.sqrt((COVER * w * h) / (Math.PI * Math.max(1, total)));
    }
    const scale = memory.scale;
    const radius = (lines: number) => Math.max(3, scale * Math.sqrt(lines));
    const old = pool.current;
    const next = new Map<string, Drawn>();
    const nodes: Drawn[] = [];
    let added = 0;
    const place = (key: string, near: Drawn | null, r: number): { x: number; y: number } => {
      const saved = memory.pos.get(key);
      if (saved) return saved;
      added++;
      if (near) {
        const a = Math.random() * Math.PI * 2;
        const d = near.r + r + 10;
        return { x: near.x + Math.cos(a) * d, y: near.y + Math.sin(a) * d };
      }
      // A spiral around the center, as d3 places new nodes.
      const i = nodes.length;
      const rr = 10 * Math.sqrt(0.5 + i);
      const a = i * Math.PI * (3 - Math.sqrt(5));
      return { x: rr * Math.cos(a), y: rr * Math.sin(a) };
    };
    const make = (key: string, near: Drawn | null, r: number): Drawn => {
      const existing = old.get(key);
      if (existing) return existing;
      const p = place(key, near, r);
      return { key, r, x: p.x, y: p.y, vx: 0, vy: 0, fx: null, fy: null, charge: 30, kind: "file", shown: -1, person: -1, color: -1, unread: false, label: "" };
    };
    lay.shown.forEach((s, i) => {
      const parent = s.parent >= 0 ? (next.get(lay.shown[s.parent].key) ?? null) : null;
      const leaf = isLeaf(s);
      const r = s.kind === "root" ? 7 : s.kind === "hub" ? 5 : radius(s.lines + s.unread);
      const d = make(s.key, parent, r);
      const o = owners[i];
      d.r = r;
      d.kind = s.kind;
      d.shown = i;
      d.person = -1;
      d.charge = leaf ? 30 + 8 * r : 40;
      d.unread = leaf && !o;
      d.color = o ? o.person : -1;
      d.label = labelOf(s, data);
      next.set(s.key, d);
      nodes.push(d);
    });
    // The biggest first, so small ones are drawn on top.
    nodes.sort((a, b) => (a.kind === "hub" || a.kind === "root" ? 1 : 0) - (b.kind === "hub" || b.kind === "root" ? 1 : 0) || b.r - a.r);
    const owned = new Map<number, Drawn[]>();
    lay.shown.forEach((s, i) => {
      const o = owners[i];
      if (!o || !isLeaf(s)) return;
      const list = owned.get(o.person) ?? [];
      list.push(next.get(s.key)!);
      owned.set(o.person, list);
    });
    for (const p of people) {
      const person = data.people[p];
      const key = `@${person.name.toLowerCase()}`;
      const d = make(key, owned.get(p)?.[0] ?? null, 10);
      d.r = 10;
      d.kind = "person";
      d.shown = -1;
      d.person = p;
      d.charge = 80;
      d.unread = false;
      d.color = p;
      d.label = person.name;
      next.set(key, d);
      nodes.push(d);
    }
    const drawnLinks: DrawnLink[] = [];
    lay.shown.forEach((s) => {
      if (s.parent < 0) return;
      const source = next.get(lay.shown[s.parent].key)!;
      const target = next.get(s.key)!;
      drawnLinks.push({ source, target, gap: 14, strength: 0.7, kind: "tree", weight: 1, pair: null });
    });
    const most = Math.max(1e-9, ...links.map((l) => l.weight));
    for (const pair of links) {
      const source = next.get(lay.shown[pair.a].key)!;
      const target = next.get(lay.shown[pair.b].key)!;
      drawnLinks.push({ source, target, gap: 40, strength: 0.02 + 0.12 * (pair.weight / most), kind: "couple", weight: pair.weight, pair });
    }
    // A person is joined to the biggest of what they hold the most of; the color tells the rest.
    for (const p of people) {
      const person = next.get(`@${data.people[p].name.toLowerCase()}`)!;
      for (const target of [...(owned.get(p) ?? [])].sort((a, b) => b.r - a.r).slice(0, PERSON_LINKS)) {
        drawnLinks.push({ source: person, target, gap: 24, strength: 0.06, kind: "person", weight: 1, pair: null });
      }
    }
    // What left the map keeps its place for when it comes back.
    for (const [key, d] of old) if (!next.has(key)) memory.pos.set(key, { x: d.x, y: d.y });
    pool.current = next;
    sim.nodes = nodes;
    sim.links = drawnLinks;
    scene.current = { ...scene.current, nodes, links: drawnLinks };
    const fresh = old.size === 0 && memory.pos.size === 0;
    if (fresh) {
      // A first look settles before it is drawn, then fits the canvas.
      sim.alpha = 1;
      for (let i = 0; i < 160 && !sim.resting; i++) sim.tick();
      if (!touched.current) fit();
    } else {
      sim.heat(added > 0 ? 0.5 : 0.12);
    }
    kick();
  }, [data, tree, lay, owners, links, people, memory, sim, kick, fit]);

  // Selection and hover only redraw.
  const selectedShares = useMemo(() => {
    if (!selected?.startsWith("@")) return null;
    const p = data.people.findIndex((x) => `@${x.name.toLowerCase()}` === selected);
    if (p < 0) return null;
    const shares = new Map<string, number>();
    lay.shown.forEach((s, i) => {
      const h = held[i];
      let total = 0;
      for (const n of h.values()) total += n;
      if (total > 0) shares.set(s.key, (h.get(p) ?? 0) / total);
    });
    return shares;
  }, [selected, data, lay, held]);
  useEffect(() => {
    scene.current = { ...scene.current, selected, hover: hover?.key ?? null, shares: selectedShares };
    draw();
  }, [selected, hover, selectedShares, draw]);

  // Keep the places and the view when the tab is left.
  useEffect(() => {
    const keep = pool;
    return () => {
      cancelAnimationFrame(frame.current);
      frame.current = 0;
      for (const [key, d] of keep.current) memory.pos.set(key, { x: d.x, y: d.y });
      memory.view = { ...view.current };
      memory.touched = touched.current;
    };
  }, [memory]);

  // The replay: a step at a time to now.
  useEffect(() => {
    if (!playing) return;
    if (!past) {
      setPlaying(false);
      return;
    }
    const timer = setTimeout(() => setStep(at + 1), PLAY_MS[grain]);
    return () => clearTimeout(timer);
    // setStep only writes the memory and the state.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [playing, at, past, grain]);

  // ---------------------------------------------------------------------------------------------
  // Pointer: drag a node, pan the rest, wheel to zoom, double-click a folder to open or close it.

  const hit = (sx: number, sy: number): Drawn | null => {
    const { x, y, k } = view.current;
    const wx = (sx - x) / k;
    const wy = (sy - y) / k;
    const nodes = scene.current.nodes;
    for (let i = nodes.length - 1; i >= 0; i--) {
      const d = nodes[i];
      const reach = d.r + 4 / k;
      if ((d.x - wx) ** 2 + (d.y - wy) ** 2 <= reach * reach) return d;
    }
    return null;
  };
  const gesture = useRef<{ kind: "drag" | "pan"; node: Drawn | null; sx: number; sy: number; vx: number; vy: number; moved: boolean } | null>(null);
  const local = (e: { clientX: number; clientY: number }) => {
    const r = canvasRef.current!.getBoundingClientRect();
    return { sx: e.clientX - r.left, sy: e.clientY - r.top };
  };
  const onPointerDown = (e: ReactPointerEvent<HTMLCanvasElement>) => {
    if (e.button !== 0) return;
    const { sx, sy } = local(e);
    const node = hit(sx, sy);
    e.currentTarget.setPointerCapture(e.pointerId);
    gesture.current = { kind: node ? "drag" : "pan", node, sx, sy, vx: view.current.x, vy: view.current.y, moved: false };
  };
  const onPointerMove = (e: ReactPointerEvent<HTMLCanvasElement>) => {
    const { sx, sy } = local(e);
    const g = gesture.current;
    if (g) {
      if (!g.moved && Math.hypot(sx - g.sx, sy - g.sy) < 4) return;
      g.moved = true;
      setHover(null);
      if (g.kind === "drag" && g.node) {
        const { x, y, k } = view.current;
        g.node.fx = (sx - x) / k;
        g.node.fy = (sy - y) / k;
        sim.alphaTarget = 0.25;
        sim.heat(0.25);
        kick();
      } else {
        view.current = { ...view.current, x: g.vx + sx - g.sx, y: g.vy + sy - g.sy };
        touched.current = true;
        draw();
      }
      return;
    }
    const node = hit(sx, sy);
    setHover(node ? { key: node.key, x: e.clientX, y: e.clientY } : null);
  };
  const onPointerUp = () => {
    const g = gesture.current;
    gesture.current = null;
    if (!g) return;
    if (g.node) {
      g.node.fx = null;
      g.node.fy = null;
      sim.alphaTarget = 0;
      kick();
    }
    // A click chooses a node (a second click, as in a double-click, keeps it); the background clears it.
    if (!g.moved) setSelected(g.node ? g.node.key : null);
  };
  const toggle = (shown: number) => {
    const s = lay.shown[shown];
    if (!s || (s.kind !== "folder" && s.kind !== "hub")) return;
    const k = tree.key[s.tree];
    const next = new Set(open);
    if (next.has(k)) {
      // Closing a folder closes what is open inside it.
      for (const o of open) if (o === k || o.startsWith(`${k}/`)) next.delete(o);
    } else next.add(k);
    setOpen(next);
  };
  const onDoubleClick = (e: ReactMouseEvent<HTMLCanvasElement>) => {
    const { sx, sy } = local(e);
    const node = hit(sx, sy);
    if (node && node.shown >= 0) toggle(node.shown);
  };
  useEffect(() => {
    const canvas = canvasRef.current;
    if (!canvas) return;
    const onWheel = (e: WheelEvent) => {
      e.preventDefault();
      const r = canvas.getBoundingClientRect();
      const sx = e.clientX - r.left;
      const sy = e.clientY - r.top;
      const { x, y, k } = view.current;
      const nk = Math.max(0.05, Math.min(8, k * Math.exp(-e.deltaY * 0.0015)));
      view.current = { k: nk, x: sx - ((sx - x) / k) * nk, y: sy - ((sy - y) / k) * nk };
      touched.current = true;
      draw();
    };
    canvas.addEventListener("wheel", onWheel, { passive: false });
    return () => canvas.removeEventListener("wheel", onWheel);
  }, [draw]);
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") setSelected(null);
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  // ---------------------------------------------------------------------------------------------
  // Words: the lead, the legend, the readout and the chosen node's card.

  const shownIndex = useMemo(() => new Map(lay.shown.map((s, i) => [s.key, i])), [lay]);
  const repoOf = (index: number): Repo | null => scope.repos.find((r) => r.id === data.repos[index]?.id) ?? null;
  const describe = (key: string): { title: string; lines: string[]; actions: { label: string; run: () => void }[] } | null => {
    const actions: { label: string; run: () => void }[] = [];
    if (key.startsWith("@")) {
      const person = data.people.findIndex((x) => `@${x.name.toLowerCase()}` === key);
      if (person < 0) return null;
      const d = { person };
      const p = data.people[person];
      const shown = lay.shown.reduce((n, s, i) => n + (isLeaf(s) && owners[i]?.person === d.person ? 1 : 0), 0);
      const total = lay.shown.filter((s) => s.kind === "root").reduce((n, s) => n + s.lines, 0);
      const mine = held.reduce((n, h) => n + (h.get(d.person) ?? 0), 0);
      if (onShowAuthor) actions.push({ label: "Show in Log", run: () => onShowAuthor(p.name) });
      return {
        title: p.name + (p.me ? " (you)" : ""),
        lines: [
          `${plural(mine, "line", "lines")} alive (${percent(mine, total)})${past ? ` written by the end of ${steps[at].name}` : ""}`,
          `holds the most of ${plural(shown, "node", "nodes")} shown`,
          `${plural(windowCommits.get(d.person) ?? 0, "commit", "commits")} ${periodWords(days, past)}`,
        ],
        actions,
      };
    }
    const index = shownIndex.get(key);
    if (index === undefined) return null;
    const d = { shown: index };
    const s = lay.shown[index];
    const repo = tree.repo[s.tree];
    const path = tree.path[s.tree];
    const where = scope.project ? `${data.repos[repo]?.name ?? ""}/` : "";
    const lines: string[] = [];
    const title =
      s.kind === "more"
        ? `${plural(s.members.length, "more entry", "more entries")} in ${where}${path || data.repos[repo]?.name}`
        : s.kind === "root"
          ? (data.repos[repo]?.name ?? "")
          : `${where}${path}${data.nodes[s.tree].file ? "" : "/"}`;
    let size = `${plural(s.lines + s.unread, "line", "lines")}`;
    if (s.kind !== "file") size += ` in ${plural(filesIn(s, data, tree, totals), "file", "files")}`;
    if (s.unread > 0) size += `, ${count(s.unread)} not read yet`;
    lines.push(size);
    if (isLeaf(s)) {
      const h = [...held[d.shown]].sort((a, b) => b[1] - a[1]);
      const total = h.reduce((n, [, v]) => n + v, 0);
      if (total > 0) {
        const top = h.slice(0, 3).map(([p, v]) => `${data.people[p].name} ${percent(v, total)}`);
        if (h.length > 3) top.push(`${h.length - 3} more ${percent(h.slice(3).reduce((n, [, v]) => n + v, 0), total)}`);
        lines.push(top.join(" · "));
      }
      const changes = coup.changes[d.shown];
      if (changes > 0) {
        const partners = coup.pairs
          .filter((p) => p.a === d.shown || p.b === d.shown)
          .slice(0, 3)
          .map((p) => `${lay.shown[p.a === d.shown ? p.b : p.a].key.split("/").pop()?.replace(/^\d+:/, "")} ${p.shared}×`);
        lines.push(`changed in ${plural(changes, "commit", "commits")} ${periodWords(days, past)}${partners.length ? `, most with ${partners.join(", ")}` : ""}`);
      }
    }
    if (s.kind === "folder") actions.push({ label: "Open", run: () => toggle(index) });
    if (s.kind === "hub") actions.push({ label: "Close", run: () => toggle(index) });
    const r = repoOf(repo);
    if (r && s.kind !== "more" && s.kind !== "root") actions.push({ label: "Show in Log", run: () => onShowPath(r, path) });
    const tip = data.repos[repo]?.tip;
    if (r && tip && onShowHistory && s.kind === "file") actions.push({ label: "Show history", run: () => onShowHistory(r, path, tip) });
    if (r && tip && onOpenFile && s.kind === "file") actions.push({ label: "Open file", run: () => onOpenFile(r, path, tip) });
    return { title, lines, actions };
  };

  const files = data.repos.reduce((n, r) => n + r.files, 0);
  const read = data.repos.reduce((n, r) => n + r.read, 0);
  const failed = data.repos.reduce((n, r) => n + r.failed, 0);
  const unreadAll = lay.shown.filter((s) => s.kind === "root").reduce((n, s) => n + s.unread, 0);
  const linesAll = lay.shown.filter((s) => s.kind === "root").reduce((n, s) => n + s.lines + s.unread, 0);
  const legend = data.people.slice(0, SLOTS).filter((p) => p.lines > 0);
  const tipInfo = hover && !gesture.current ? describe(hover.key) : null;
  const card = selected ? describe(selected) : null;
  const where = data.repos
    .filter((r) => r.trunk)
    .map((r) => `${data.repos.length > 1 ? `${r.name} ` : ""}${r.trunk} at ${r.tip?.slice(0, 8)}`)
    .join(", ");

  return (
    <div className="stats-section map-view">
      <p className="stats-lead">
        {past ? (
          <>
            By the end of {steps[at].name}, {count(linesAll)} of the lines alive at {where} had been written, in{" "}
            {plural(tree.files.filter((f) => totals.lines[f] > 0).length, "file", "files")} (a file since deleted is not shown).
          </>
        ) : (
          <>
            {count(linesAll)} lines in {plural(files, "file", "files")} at {where}.
          </>
        )}{" "}
        A circle is a folder or file,
        sized by its lines alive and colored by who wrote most of them; double-click a folder to open it. Light lines join what changed together in {SHARED_MIN}{" "}
        commits or more {periodWords(days, past)}, and people sit by what they hold the most of. An open folder shows its {SHOWN_MAX} biggest entries.
        {running(data) && (
          <span className="code-progress">
            {" "}
            Reading who wrote what in the background: {count(read)} of {count(files)} files; the rest are dashed and left out of the replay.
          </span>
        )}
        {failed > 0 && <span className="warn"> {count(failed)} could not be read.</span>}
      </p>
      <div className="map-bar">
        <div className="legend map-legend">
          {legend.map((p, i) => (
            <button
              key={p.name}
              className={selected === `@${p.name.toLowerCase()}` ? "link on" : "link"}
              title={`${p.name}: ${count(p.lines)} lines alive at the tip. Click to see where they are.`}
              onClick={() => setSelected(selected === `@${p.name.toLowerCase()}` ? null : `@${p.name.toLowerCase()}`)}
            >
              <span className="swatch" style={{ background: `var(--series-${i + 1})` }} />
              {p.name}
            </button>
          ))}
          {data.people.length > SLOTS && (
            <span>
              <span className="swatch" style={{ background: "var(--series-other)" }} />
              {plural(data.people.length - SLOTS, "other", "others")}
            </span>
          )}
          {unreadAll > 0 && (
            <span>
              <span className="swatch unread" />
              not read yet
            </span>
          )}
        </div>
        <div className="map-tools">
          <button
            className={showLinks ? "on" : ""}
            aria-pressed={showLinks}
            onClick={() => {
              localStorage.setItem(LINKS_KEY, showLinks ? "0" : "1");
              setShowLinks(!showLinks);
            }}
          >
            Links
          </button>
          <button
            className={showPeople ? "on" : ""}
            aria-pressed={showPeople}
            onClick={() => {
              localStorage.setItem(PEOPLE_KEY, showPeople ? "0" : "1");
              setShowPeople(!showPeople);
            }}
          >
            People
          </button>
          <button disabled={open.size === 0} onClick={() => setOpen(new Set())} title="Close every open folder">
            Close all
          </button>
          <button
            onClick={() => {
              touched.current = false;
              fit();
              draw();
            }}
            title="Fit the map to the window"
          >
            Fit
          </button>
        </div>
      </div>
      <div className="map-canvas" ref={wrapRef}>
        <canvas
          ref={canvasRef}
          aria-label="Code map"
          onPointerDown={onPointerDown}
          onPointerMove={onPointerMove}
          onPointerUp={onPointerUp}
          onPointerCancel={onPointerUp}
          onPointerLeave={() => setHover(null)}
          onDoubleClick={onDoubleClick}
          style={{ cursor: gesture.current?.kind === "pan" ? "grabbing" : hover ? "pointer" : "default" }}
        />
        {card && (
          <div className="map-card">
            <strong>{card.title}</strong>
            {card.lines.map((l) => (
              <span key={l}>{l}</span>
            ))}
            {card.actions.length > 0 && (
              <div className="map-card-actions">
                {card.actions.map((a) => (
                  <button key={a.label} onClick={a.run}>
                    {a.label}
                  </button>
                ))}
              </div>
            )}
          </div>
        )}
      </div>
      <div className="map-replay">
        <button
          className="map-play"
          aria-label={playing ? "Pause the replay" : `Replay ${grain} by ${grain}`}
          title={playing ? "Pause" : `Replay how today's code was written, ${grain} by ${grain}`}
          disabled={latest === 0}
          onClick={() => {
            if (!playing && !past) setStep(0);
            setPlaying(!playing);
          }}
        >
          {playing ? "❚❚" : "▶"}
        </button>
        <input
          type="range"
          min={0}
          max={latest}
          value={at}
          aria-label={grain[0].toUpperCase() + grain.slice(1)}
          onChange={(e) => {
            setPlaying(false);
            setStep(Number(e.target.value));
          }}
        />
        <span className="map-month">{past ? `End of ${steps[at].name}` : "Now"}</span>
        <div className="segmented small" role="group" aria-label="Replay by">
          {GRAINS.map((g) => (
            <button key={g} className={g === grain ? "on" : ""} title={`Replay by ${g}`} onClick={() => setGrain(g)}>
              {g[0].toUpperCase() + g.slice(1)}
            </button>
          ))}
        </div>
      </div>
      {tipInfo && hover && (
        <div
          className="stats-tip"
          style={hover.x > window.innerWidth - 380 ? { left: hover.x - 14, top: hover.y + 14, transform: "translateX(-100%)" } : { left: hover.x + 14, top: hover.y + 14 }}
        >
          <strong>{tipInfo.title}</strong>
          {tipInfo.lines.map((l) => (
            <span key={l}>{l}</span>
          ))}
        </div>
      )}
    </div>
  );
}

function running(m: CodeMap): boolean {
  return m.repos.some((r) => r.running);
}

/** "in the last 90 days", or in a replay "in the 90 days before". */
function periodWords(days: number, past: boolean): string {
  if (days === 0) return past ? "up to then" : "over all time";
  const span = days === 182 ? "6 months" : days === 365 ? "year" : `${days} days`;
  return past ? `in the ${span === "year" ? "year" : span} before` : `in the last ${span}`;
}

function labelOf(s: Shown, m: CodeMap): string {
  return s.kind === "more" ? `${s.members.length} more` : m.nodes[s.tree].name;
}

/** Files with lines in a shown node. */
function filesIn(s: Shown, m: CodeMap, t: ReturnType<typeof deriveTree>, totals: { lines: Float64Array; unread: Float64Array }): number {
  let n = 0;
  const walk = (i: number) => {
    if (totals.lines[i] + totals.unread[i] <= 0) return;
    if (m.nodes[i].file) n++;
    for (const c of t.children[i]) walk(c);
  };
  if (s.kind === "more") for (const c of s.members) walk(c);
  else walk(s.tree);
  return n;
}
