import { useEffect, useMemo, useState, type PointerEvent, type ReactNode } from "react";
import { invoke } from "@tauri-apps/api/core";
import { barWidth, displayPath, logDate } from "../format";
import type { Churn, CommitRef, CouplingPair, Patterns, PeriodInfo, Repo, StatsUnit, TestShare } from "../types";
import type { StatsScope } from "./StatsView";

const VIEWS = ["Churn", "Coupling", "Fixes", "Tests", "Types", "Rhythm"] as const;
type View = (typeof VIEWS)[number];
const VIEW_KEY = "stats.patterns";
/** Categorical slots 1–7 of the theme's chart palette (the reference palette, validated per mode); "no type" is neutral. */
const SERIES = [1, 2, 3, 4, 5, 6, 7].map((i) => `var(--series-${i})`);
const NEUTRAL = "var(--series-other)";
/** Commits per hour, from the background toward the strongest blue: the theme's heat ramp, as in Activity. */
const HEAT = [1, 2, 3, 4, 5].map((i) => `var(--heat-${i})`);
const MONTHS = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
const MONTH_NAMES = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
const DAYS = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];

const count = (n: number) => n.toLocaleString("en-US");
const plural = (n: number, one: string, many: string) => `${count(n)} ${n === 1 ? one : many}`;
/** A share, with a decimal under 10%. */
const pct = (part: number, whole: number) => {
  if (whole <= 0) return "—";
  const p = (part / whole) * 100;
  return p > 0 && p < 10 ? `${p.toFixed(1)}%` : `${Math.round(p)}%`;
};
const parseDay = (iso: string) => {
  const [y, m, d] = iso.split("-").map(Number);
  return new Date(y, m - 1, d);
};
const fullDate = (d: Date) => `${MONTHS[d.getMonth()]} ${d.getDate()}, ${d.getFullYear()}`;
const sum = (xs: number[]) => xs.reduce((s, x) => s + x, 0);

/** "in the last 30 days", or for all time "since Jul 13, 2005". */
function periodText(p: PeriodInfo): string {
  if (p.all) return `since ${fullDate(parseDay(p.firstDay))}`;
  if (p.days === 182) return "in the last 6 months";
  if (p.days === 365) return "in the last year";
  return `in the last ${p.days} days`;
}

/** A group of the charts in a tooltip: "the week of Dec 1, 2025", "December 2025". */
function bucketName(unit: StatsUnit, iso: string): string {
  const d = parseDay(iso);
  if (unit === "week") return `the week of ${fullDate(d)}`;
  if (unit === "month") return `${MONTH_NAMES[d.getMonth()]} ${d.getFullYear()}`;
  return iso;
}

/** UTC+2, UTC+5:30, UTC−5, UTC. */
function zoneName(minutes: number): string {
  if (minutes === 0) return "UTC";
  const a = Math.abs(minutes);
  return `UTC${minutes > 0 ? "+" : "−"}${Math.floor(a / 60)}${a % 60 ? `:${String(a % 60).padStart(2, "0")}` : ""}`;
}

/** "3 h", "2 days". */
function span(ms: number): string {
  const hours = ms / 3_600_000;
  if (hours < 48) return `${Math.max(1, Math.round(hours))} h`;
  return `${Math.round(hours / 24)} days`;
}

/**
 * When this computer's clock changes its offset between `from` and `to` (seconds): the first
 * offset, then each change as [seconds, minutes east of UTC]. Weeks are sampled and each change
 * found to the second, so the rhythm keeps daylight saving time as the clock knows it.
 */
function zoneChanges(from: number, to: number): [number, number][] {
  const offset = (s: number) => -new Date(s * 1000).getTimezoneOffset();
  const week = 7 * 86_400;
  let prev = offset(from);
  const out: [number, number][] = [[from, prev]];
  for (let s = from + week; s < to + week; s += week) {
    const o = offset(s);
    if (o === prev) continue;
    let lo = s - week;
    let hi = s;
    while (hi - lo > 1) {
      const mid = Math.floor((lo + hi) / 2);
      if (offset(mid) === prev) lo = mid;
      else hi = mid;
    }
    out.push([hi, o]);
    prev = o;
  }
  return out;
}

type ShowTip = (e: PointerEvent, value: string, label: string) => void;
type Loaded<T> = { key: string; data: T | null; error: string | null };

type Props = {
  scope: StatsScope;
  /** The period: days, 0 for all time. */
  days: number;
  /** Bumped when a repo's refs move. */
  version: number;
  showTip: ShowTip;
  /** Filters a repo's log to a path and shows it. */
  onShowPath: (repo: Repo, path: string) => void;
  /** Filters the log to an author; a project has no one log. */
  onShowAuthor: ((name: string) => void) | null;
  /** Shows a commit in a repo's log. */
  onJump: (repo: Repo, oid: string, name: string) => void;
};

/** The Patterns section of Stats: churn, coupling, fixes, tests, types and rhythm over the period. */
export default function PatternsView({ scope, days, version, showTip, onShowPath, onShowAuthor, onJump }: Props) {
  const [view, setView] = useState<View>(() => {
    const saved = localStorage.getItem(VIEW_KEY);
    return (VIEWS as readonly string[]).includes(saved ?? "") ? (saved as View) : "Churn";
  });
  const [patterns, setPatterns] = useState<Loaded<Patterns> | null>(null);
  const [churn, setChurn] = useState<Loaded<Churn> | null>(null);
  const reposJson = JSON.stringify(scope.repos.map((r) => ({ id: r.id, name: r.name, path: r.path })));
  const key = `${scope.id}|${scope.repos.map((r) => r.id).join(",")}|${days}|${version}`;
  const needChurn = view === "Churn";

  useEffect(() => {
    if (needChurn || patterns?.key === key) return;
    let cancelled = false;
    const now = Math.floor(Date.now() / 1000);
    const zone = zoneChanges(days === 0 ? 0 : now - (days + 2) * 86_400, now);
    const offset = -new Date().getTimezoneOffset();
    invoke<Patterns>("stats_patterns", { repos: JSON.parse(reposJson), days, offset, zone })
      .then((data) => !cancelled && setPatterns({ key, data, error: null }))
      .catch((e) => !cancelled && setPatterns({ key, data: null, error: String(e) }));
    return () => {
      cancelled = true;
    };
    // `patterns` is read only to skip a load already done, so it is not a dependency.
  }, [needChurn, key, reposJson, days]);

  useEffect(() => {
    if (!needChurn || churn?.key === key) return;
    let cancelled = false;
    const offset = -new Date().getTimezoneOffset();
    invoke<Churn>("stats_churn", { repos: JSON.parse(reposJson), days, offset })
      .then((data) => !cancelled && setChurn({ key, data, error: null }))
      .catch((e) => !cancelled && setChurn({ key, data: null, error: String(e) }));
    return () => {
      cancelled = true;
    };
  }, [needChurn, key, reposJson, days]);

  const pick = (v: View) => {
    setView(v);
    localStorage.setItem(VIEW_KEY, v);
  };

  // Another repo's or project's result is never shown; another period's stays, dimmed.
  const loaded: Loaded<Patterns> | Loaded<Churn> | null = needChurn ? churn : patterns;
  const shown = loaded && loaded.key.startsWith(`${scope.id}|`) ? loaded : null;
  const stale = loaded?.key !== key;
  const period = shown?.data?.period ?? null;
  const repoOf = (index: number) => scope.repos.find((r) => r.id === period?.repos[index]?.id) ?? null;
  const project = scope.project;

  let body: ReactNode;
  if (shown?.error) body = <div className="placeholder error">{shown.error}</div>;
  else if (!shown?.data)
    body = (
      <div className="placeholder">
        {needChurn
          ? "Reading the lines each commit changed (git log -p), once per commit: about 2 s for 2,000 commits, 6 s for 20,000; later reads come from the cache."
          : "Reading the history…"}
      </div>
    );
  else if (needChurn) body = <ChurnView c={shown.data as Churn} project={project} repoOf={repoOf} showTip={showTip} onShowPath={onShowPath} onShowAuthor={onShowAuthor} />;
  else {
    const p = shown.data as Patterns;
    if (view === "Coupling") body = <CouplingView p={p} project={project} repoOf={repoOf} onShowPath={onShowPath} />;
    else if (view === "Fixes") body = <FixesView p={p} project={project} repoOf={repoOf} onJump={onJump} onShowAuthor={onShowAuthor} />;
    else if (view === "Tests") body = <TestsView p={p} project={project} showTip={showTip} onShowAuthor={onShowAuthor} />;
    else if (view === "Types") body = <TypesView p={p} showTip={showTip} />;
    else body = <RhythmView p={p} showTip={showTip} />;
  }
  const notRead = period?.repos.filter((r) => r.error) ?? [];

  return (
    <div className="stats-section patterns-view">
      <div className="stats-subbar">
        <div className="segmented small" role="tablist" aria-label="Patterns">
          {VIEWS.map((v) => (
            <button key={v} role="tab" aria-selected={v === view} className={v === view ? "on" : ""} onClick={() => pick(v)}>
              {v}
            </button>
          ))}
        </div>
        {period && (
          <span className="muted patterns-meta">
            {plural(period.commits, "commit", "commits")} on {project ? `${period.source} of ${plural(period.repos.length, "repo", "repos")}` : period.source}{" "}
            {periodText(period)}, merges left out
            {period.copies > 0 && <>, {plural(period.copies, "copy", "copies")} counted once</>}
            {" · "}
            {stale ? "Updating…" : `read in ${count(period.elapsedMs)} ms`}
            {period.cacheError && <span className="warn" title={period.cacheError}> · not cached</span>}
          </span>
        )}
      </div>
      {notRead.length > 0 && (
        <p className="stats-lead warn">
          Not counted, as they could not be read (hover for why):{" "}
          {notRead.map((r, i) => (
            <span key={r.id} title={r.error ?? ""}>
              {i > 0 && ", "}
              {r.name}
            </span>
          ))}
          .
        </p>
      )}
      <div className={stale && shown?.data ? "patterns-body stale" : "patterns-body"} aria-busy={stale}>
        {body}
      </div>
    </div>
  );
}

// ---------------------------------------------------------------------------------------------
// A bar chart over the period's weeks or months

/** A round top for the y axis and its four steps. */
function niceMax(v: number): number {
  if (v <= 0) return 1;
  const p = 10 ** Math.floor(Math.log10(v));
  const n = v / p;
  return (n <= 1 ? 1 : n <= 2 ? 2 : n <= 2.5 ? 2.5 : n <= 5 ? 5 : 10) * p;
}

/** Labels under the columns: months for weeks, years (and quarters when few) for months, never crowded. */
function axisLabels(unit: StatsUnit, dates: string[]): string[] {
  const ds = dates.map(parseDay);
  const n = ds.length;
  const labels = ds.map((d, i) => {
    const month = d.getMonth();
    if (unit === "week") {
      if (i > 0 && ds[i - 1].getMonth() === month) return "";
      return month === 0 ? String(d.getFullYear()) : MONTHS[month];
    }
    if (month === 0) return String(d.getFullYear());
    return n <= 24 && month % 3 === 0 ? MONTHS[month] : "";
  });
  if (n > 0 && !/^\d+$/.test(labels[0])) labels[0] = `${MONTHS[ds[0].getMonth()]} ${ds[0].getFullYear()}`;
  const gap = Math.max(2, Math.ceil(n / 12));
  let last = -Infinity;
  return labels.map((l, i) => {
    if (!l || i - last < gap) return "";
    last = i;
    return l;
  });
}

type BarSeries = { name: string; color: string; values: number[] };
const BW = 1000;
const BH = 170;
const BPAD = { left: 44, right: 8, top: 8, bottom: 22 };

/** A rectangle with its top corners rounded: the data end of a bar. */
function roundTop(x: number, y: number, w: number, h: number): string {
  const r = Math.min(3, w / 2, h);
  return `M${x},${y + h}V${y + r}Q${x},${y} ${x + r},${y}H${x + w - r}Q${x + w},${y} ${x + w},${y + r}V${y + h}Z`;
}

/**
 * Columns per week or month, the series stacked (as shares of each column with `normalize`).
 * Columns in `faded` are drawn lighter. Hovering a column shows `tip(i)`.
 */
function Bars({
  dates,
  unit,
  series,
  top,
  axis,
  normalize,
  faded,
  tip,
  showTip,
  label,
}: {
  dates: string[];
  unit: StatsUnit;
  series: BarSeries[];
  top?: number;
  axis: (v: number) => string;
  normalize?: boolean;
  faded?: boolean[];
  tip: (i: number) => [string, string];
  showTip: ShowTip;
  label: string;
}) {
  const [hover, setHover] = useState<number | null>(null);
  const n = dates.length;
  const totals = dates.map((_, i) => series.reduce((s, x) => s + x.values[i], 0));
  const max = normalize ? 100 : (top ?? niceMax(Math.max(0, ...totals)));
  const plotW = BW - BPAD.left - BPAD.right;
  const plotH = BH - BPAD.top - BPAD.bottom;
  const colW = plotW / Math.max(1, n);
  const barW = Math.max(1, Math.min(28, colW * 0.75));
  const y = (v: number) => BPAD.top + plotH - (Math.min(v, max) / max) * plotH;
  const labels = axisLabels(unit, dates);
  return (
    <svg className="bars-chart" viewBox={`0 0 ${BW} ${BH}`} role="img" aria-label={label}>
      {[0, 0.25, 0.5, 0.75, 1].map((t) => (
        <g key={t}>
          <line x1={BPAD.left} x2={BW - BPAD.right} y1={y(max * t)} y2={y(max * t)} className="grid" />
          <text x={BPAD.left - 6} y={y(max * t) + 4} textAnchor="end" className="axis">
            {axis(max * t)}
          </text>
        </g>
      ))}
      {dates.map((d, i) => {
        const x = BPAD.left + colW * i + (colW - barW) / 2;
        const values = series.map((s) => (normalize ? (totals[i] > 0 ? (s.values[i] / totals[i]) * 100 : 0) : s.values[i]));
        const topIndex = values.reduce((t, v, k) => (v > 0 ? k : t), -1);
        let base = 0;
        return (
          <g key={d} className={faded?.[i] ? "col faded" : hover === i ? "col on" : "col"}>
            {values.map((v, k) => {
              if (v <= 0) return null;
              const y0 = y(base);
              base += v;
              const y1 = y(base);
              const h = Math.max(1, y0 - y1);
              return k === topIndex ? (
                <path key={k} d={roundTop(x, y0 - h, barW, h)} style={{ fill: series[k].color }} className="seg" />
              ) : (
                <rect key={k} x={x} y={y0 - h} width={barW} height={h} style={{ fill: series[k].color }} className="seg" />
              );
            })}
          </g>
        );
      })}
      {labels.map((l, i) =>
        l ? (
          <text key={i} x={BPAD.left + colW * i} y={BH - 6} className="axis">
            {l}
          </text>
        ) : null,
      )}
      {dates.map((d, i) => (
        <rect
          key={d}
          x={BPAD.left + colW * i}
          y={BPAD.top}
          width={colW}
          height={plotH}
          className="hit"
          data-tip
          onPointerMove={(e) => {
            setHover(i);
            const [value, text] = tip(i);
            showTip(e, value, text);
          }}
          onPointerLeave={() => setHover(null)}
        />
      ))}
    </svg>
  );
}

/** A share in a table cell, with a bar against the biggest share shown. */
function ShareCell({ part, whole, max }: { part: number; whole: number; max: number }) {
  const share = whole > 0 ? part / whole : 0;
  return (
    <td className="num bar-cell">
      <span className="inline-bar" style={{ width: barWidth(max > 0 ? share / max : 0) }} />
      <span>{pct(part, whole)}</span>
    </td>
  );
}

/** An author's name: a button filtering the log to them when there is one log. */
function Who({ name, email, me, onShowAuthor }: { name: string; email?: string; me: boolean; onShowAuthor: ((name: string) => void) | null }) {
  if (!onShowAuthor)
    return (
      <span className={me ? "me" : undefined} title={email}>
        {name}
      </span>
    );
  return (
    <button className={me ? "link me" : "link"} title={`${email ?? ""}\nShow ${name}'s commits in the log`} onClick={() => onShowAuthor(name)}>
      {name}
    </button>
  );
}

// ---------------------------------------------------------------------------------------------
// Churn

function ChurnView({
  c,
  project,
  repoOf,
  showTip,
  onShowPath,
  onShowAuthor,
}: {
  c: Churn;
  project: boolean;
  repoOf: (index: number) => Repo | null;
  showTip: ShowTip;
  onShowPath: (repo: Repo, path: string) => void;
  onShowAuthor: ((name: string) => void) | null;
}) {
  const dates = c.period.buckets;
  const shares = dates.map((_, i) => (c.perBucketAdded[i] > 0 ? (c.perBucketChurned[i] / c.perBucketAdded[i]) * 100 : 0));
  // A group still open: some of its lines have had less than the window to churn.
  const open = dates.map((_, i) => (dates[i + 1] ?? "9999-12-31") > c.openFrom);
  const maxAuthor = Math.max(0, ...c.authors.map((a) => (a.added > 0 ? a.churned / a.added : 0)));
  const maxFolder = Math.max(0, ...c.folders.map((f) => (f.added > 0 ? f.churned / f.added : 0)));
  const openFrom = fullDate(parseDay(c.openFrom));
  return (
    <>
      <p className="stats-lead">
        Of the {plural(c.added, "line", "lines")} added {periodText(c.period)}, {count(c.churned)} ({pct(c.churned, c.added)}) were removed or rewritten within{" "}
        {c.windowDays} days{c.churned > 0 && <>, {pct(c.byOthers, c.churned)} of them by someone else</>}. A line counts when the same text leaves the same file
        (whitespace aside, a rename followed); lines with no letter or digit and lines a commit only moved are left out, as are lock, minified and vendor
        files. Lines added since {openFrom} have had less than {c.windowDays} days.
      </p>
      {c.added === 0 ? (
        <div className="placeholder">No lines added {periodText(c.period)}.</div>
      ) : (
        <>
          <h3 className="stats-h">Share of each {c.period.unit}'s new lines that churned</h3>
          <Bars
            dates={dates}
            unit={c.period.unit}
            series={[{ name: "Churned", color: SERIES[0], values: shares }]}
            axis={(v) => `${Number(v.toFixed(1))}%`}
            faded={open}
            label={`Share of the lines added each ${c.period.unit} that were removed within ${c.windowDays} days`}
            showTip={showTip}
            tip={(i) => c.perBucketAdded[i] === 0 ? ["No lines added", bucketName(c.period.unit, dates[i])] : [
              `${pct(c.perBucketChurned[i], c.perBucketAdded[i])} churned`,
              `${bucketName(c.period.unit, dates[i])}: ${count(c.perBucketChurned[i])} of ${count(c.perBucketAdded[i])} lines added${open[i] ? " (still open: not three weeks yet)" : ""}`,
            ]}
          />
          <p className="legend muted">Lighter columns are still open: their lines have not had {c.windowDays} days yet.</p>

          <h3 className="stats-h">By author</h3>
          <table className="stats-table">
            <thead>
              <tr>
                <th>Author</th>
                <th className="num">Lines added</th>
                <th className="num">Churned</th>
                <th className="num">Share</th>
                <th className="num" title="Churned lines someone else removed">
                  By others
                </th>
              </tr>
            </thead>
            <tbody>
              {c.authors.map((a) => (
                <tr key={a.name + a.email}>
                  <td>
                    <Who name={a.name} email={a.email} me={a.me} onShowAuthor={onShowAuthor} />
                  </td>
                  <td className="num">{count(a.added)}</td>
                  <td className="num">{count(a.churned)}</td>
                  <ShareCell part={a.churned} whole={a.added} max={maxAuthor} />
                  <td className="num muted">{a.byOthers > 0 ? count(a.byOthers) : "—"}</td>
                </tr>
              ))}
            </tbody>
          </table>

          <h3 className="stats-h">By folder</h3>
          <p className="stats-lead">The folders (two levels deep) with the most churned lines; click one to filter {project ? "its repo's" : "the"} log to it.</p>
          <table className="stats-table">
            <thead>
              <tr>
                <th>Folder</th>
                {project && <th>Repo</th>}
                <th className="num">Lines added</th>
                <th className="num">Churned</th>
                <th className="num">Share</th>
              </tr>
            </thead>
            <tbody>
              {c.folders.map((f) => {
                const repo = repoOf(f.repo);
                const click = repo && f.path ? () => onShowPath(repo, f.path) : undefined;
                return (
                  <tr key={`${f.repo}|${f.path}`} className={click ? "clickable" : undefined} onClick={click} title={f.path ? `Show the commits that changed ${displayPath(f.path)}` : "Files at the top"}>
                    <td className="path">{f.path ? displayPath(f.path) : <span className="muted">(top)</span>}</td>
                    {project && <td className="repo-cell">{c.period.repos[f.repo]?.name}</td>}
                    <td className="num">{count(f.added)}</td>
                    <td className="num">{count(f.churned)}</td>
                    <ShareCell part={f.churned} whole={f.added} max={maxFolder} />
                  </tr>
                );
              })}
            </tbody>
          </table>
        </>
      )}
    </>
  );
}

// ---------------------------------------------------------------------------------------------
// Coupling

function CouplingView({
  p,
  project,
  repoOf,
  onShowPath,
}: {
  p: Patterns;
  project: boolean;
  repoOf: (index: number) => Repo | null;
  onShowPath: (repo: Repo, path: string) => void;
}) {
  const [kind, setKind] = useState<"files" | "folders">("files");
  const c = p.coupling;
  const pairs = kind === "files" ? c.files : c.folders;
  const side = (s: CouplingPair["a"]) => {
    const repo = repoOf(s.repo);
    const path = s.path.replace(/\/$/, "");
    return (
      <>
        {repo ? (
          <button className="link path" title={`Show the commits that changed ${displayPath(path)}`} onClick={() => onShowPath(repo, path)}>
            {displayPath(s.path)}
          </button>
        ) : (
          <span className="path">{displayPath(s.path)}</span>
        )}
        {project && <span className="muted"> · {p.period.repos[s.repo]?.name}</span>}
      </>
    );
  };
  return (
    <>
      <div className="stats-subbar">
        <div className="segmented small">
          <button className={kind === "files" ? "on" : ""} aria-pressed={kind === "files"} onClick={() => setKind("files")}>
            Files
          </button>
          <button className={kind === "folders" ? "on" : ""} aria-pressed={kind === "folders"} onClick={() => setKind("folders")}>
            Folders
          </button>
        </div>
      </div>
      <p className="stats-lead">
        {kind === "files" ? "Files" : "Folders (three levels deep)"} changed in the same commits at least {c.minShared} times {periodText(p.period)}, the strongest
        pairs first: the times together, weighted by how much of each one's changes that is. A share says how many of that one's commits changed the other
        too. Docs are left out, and so {c.broad > 0 ? <>are {plural(c.broad, "commit", "commits")}</> : "is any commit"} changing more than {c.maxFiles} files.
        {project && " Across repos a pair counts the days one person changed both, and each side the days it changed."}
      </p>
      {pairs.length === 0 ? (
        <div className="placeholder">No pair changed together {c.minShared} times {periodText(p.period)}.</div>
      ) : (
        <table className="stats-table coupling">
          <thead>
            <tr>
              <th>{kind === "files" ? "File" : "Folder"}</th>
              <th>Changes with</th>
              <th className="num" title="Commits that changed both (days, across repos)">
                Together
              </th>
              <th className="num" title="Share of the first one's changes that changed the other too">
                Of the first's
              </th>
              <th className="num" title="Share of the second one's changes that changed the first too">
                Of the second's
              </th>
            </tr>
          </thead>
          <tbody>
            {pairs.map((x) => (
              <tr key={`${x.a.repo}|${x.a.path}|${x.b.repo}|${x.b.path}|${x.byDay}`}>
                <td>{side(x.a)}</td>
                <td>{side(x.b)}</td>
                <td className="num">
                  {count(x.shared)}
                  {x.byDay && <span className="muted" title="Days the same person changed both"> days</span>}
                </td>
                <td className="num">{pct(x.shared, x.a.changes)}</td>
                <td className="num">{pct(x.shared, x.b.changes)}</td>
              </tr>
            ))}
          </tbody>
        </table>
      )}
    </>
  );
}

// ---------------------------------------------------------------------------------------------
// Reverts and quick fixes

function FixesView({
  p,
  project,
  repoOf,
  onJump,
  onShowAuthor,
}: {
  p: Patterns;
  project: boolean;
  repoOf: (index: number) => Repo | null;
  onJump: (repo: Repo, oid: string, name: string) => void;
  onShowAuthor: ((name: string) => void) | null;
}) {
  const f = p.fixes;
  const maxShare = Math.max(0, ...f.authors.map((a) => (a.feats > 0 ? a.fixed / a.feats : 0)));
  const jump = (c: CommitRef) => {
    const repo = repoOf(c.repo);
    return repo ? () => onJump(repo, c.oid, c.subject) : undefined;
  };
  const commit = (c: CommitRef) => (
    <>
      <span className="subject">{c.subject}</span> <span className={c.me ? "muted me" : "muted"}>{c.author}</span>
      {project && <span className="muted"> · {p.period.repos[c.repo]?.name}</span>}
    </>
  );
  return (
    <>
      <p className="stats-lead">
        {count(f.featsFixed)} of {plural(f.feats, "feature commit", "feature commits")} {periodText(p.period)} ({pct(f.featsFixed, f.feats)}) were followed
        within {f.windowDays} days by a fix commit changing one of the same source files (tests and docs aside); {plural(f.fixes, "fix commit", "fix commits")}{" "}
        in all. {f.revertCount > 0 ? plural(f.revertCount, "commit reverts", "commits revert") : "No commit reverts"} another. A commit's type is read from
        its subject: <code>feat(scope): …</code>, <code>fix(scope): …</code>.
      </p>
      {f.authors.length > 0 && (
        <>
          <h3 className="stats-h">By author</h3>
          <table className="stats-table">
            <thead>
              <tr>
                <th>Author</th>
                <th className="num">Feature commits</th>
                <th className="num" title={`Followed within ${f.windowDays} days by a fix to one of their files`}>
                  Quickly fixed
                </th>
                <th className="num">Share</th>
                <th className="num">Fixes written</th>
                <th className="num" title="Their commits that were reverted">
                  Reverted
                </th>
              </tr>
            </thead>
            <tbody>
              {f.authors.map((a) => (
                <tr key={a.name + a.email}>
                  <td>
                    <Who name={a.name} email={a.email} me={a.me} onShowAuthor={onShowAuthor} />
                  </td>
                  <td className="num">{count(a.feats)}</td>
                  <td className="num">{a.fixed > 0 ? count(a.fixed) : "—"}</td>
                  <ShareCell part={a.fixed} whole={a.feats} max={maxShare} />
                  <td className="num muted">{a.fixes > 0 ? count(a.fixes) : "—"}</td>
                  <td className="num">{a.reverted > 0 ? count(a.reverted) : "—"}</td>
                </tr>
              ))}
            </tbody>
          </table>
        </>
      )}

      <h3 className="stats-h">
        Quick fixes{f.quickCount > f.quick.length && <span className="muted"> (the newest {count(f.quick.length)} of {count(f.quickCount)})</span>}
      </h3>
      {f.quick.length === 0 ? (
        <div className="placeholder">None {periodText(p.period)}.</div>
      ) : (
        <table className="stats-table board fixes">
          <thead>
            <tr>
              <th>When</th>
              <th>Fix</th>
              <th>After</th>
              <th>Files both changed</th>
            </tr>
          </thead>
          <tbody>
            {f.quick.map((q) => {
              const click = jump(q.fix);
              return (
                <tr key={`${q.fix.repo}|${q.fix.oid}`} className={click ? "clickable" : undefined} onClick={click} title="Show the fix in the log">
                  <td className="muted nowrap">{logDate(q.fix.time / 1000)}</td>
                  <td>{commit(q.fix)}</td>
                  <td>
                    {commit(q.feat)} <span className="muted">· {span(q.fix.time - q.feat.time)} before</span>
                  </td>
                  <td className="path" title={q.files.join("\n")}>
                    {displayPath(q.files[0] ?? "")}
                    {q.overlap > 1 && <span className="muted"> and {count(q.overlap - 1)} more</span>}
                  </td>
                </tr>
              );
            })}
          </tbody>
        </table>
      )}

      <h3 className="stats-h">Reverts</h3>
      {f.reverts.length === 0 ? (
        <div className="placeholder">None {periodText(p.period)}.</div>
      ) : (
        <table className="stats-table board fixes">
          <thead>
            <tr>
              <th>When</th>
              <th>Revert</th>
              <th>Of</th>
            </tr>
          </thead>
          <tbody>
            {f.reverts.map((r) => {
              const click = jump(r.revert);
              return (
                <tr key={`${r.revert.repo}|${r.revert.oid}`} className={click ? "clickable" : undefined} onClick={click} title="Show the revert in the log">
                  <td className="muted nowrap">{logDate(r.revert.time / 1000)}</td>
                  <td>{commit(r.revert)}</td>
                  <td>
                    {r.reverted ? (
                      <>
                        {commit(r.reverted)} <span className="muted">· {span(r.revert.time - r.reverted.time)} before</span>
                      </>
                    ) : (
                      <span className="muted">{r.subject ? `${r.subject} (before the period)` : "not named"}</span>
                    )}
                  </td>
                </tr>
              );
            })}
          </tbody>
        </table>
      )}
    </>
  );
}

// ---------------------------------------------------------------------------------------------
// Tests alongside code

function TestTable({ title, rows, onShowAuthor }: { title: string; rows: TestShare[]; onShowAuthor?: ((name: string) => void) | null }) {
  const shown = rows.filter((r) => r.codeCommits > 0);
  if (shown.length === 0) return null;
  const max = Math.max(0, ...shown.map((r) => r.withTests / r.codeCommits));
  return (
    <>
      <h3 className="stats-h">By {title.toLowerCase()}</h3>
      <table className="stats-table">
        <thead>
          <tr>
            <th>{title}</th>
            <th className="num">Commits changing code</th>
            <th className="num">With tests</th>
            <th className="num">Share</th>
            <th className="num" title="Lines added to tests per 100 lines added to code">
              Test lines per 100
            </th>
          </tr>
        </thead>
        <tbody>
          {shown.map((r) => (
            <tr key={r.name + r.email}>
              <td>{onShowAuthor !== undefined ? <Who name={r.name} email={r.email} me={r.me} onShowAuthor={onShowAuthor} /> : r.name}</td>
              <td className="num">{count(r.codeCommits)}</td>
              <td className="num">{count(r.withTests)}</td>
              <ShareCell part={r.withTests} whole={r.codeCommits} max={max} />
              <td className="num muted">{r.codeLines > 0 ? count(Math.round((r.testLines / r.codeLines) * 100)) : "—"}</td>
            </tr>
          ))}
        </tbody>
      </table>
    </>
  );
}

function TestsView({ p, project, showTip, onShowAuthor }: { p: Patterns; project: boolean; showTip: ShowTip; onShowAuthor: ((name: string) => void) | null }) {
  const t = p.tests;
  const dates = p.period.buckets;
  const shares = dates.map((_, i) => (t.perBucketCode[i] > 0 ? (t.perBucketWith[i] / t.perBucketCode[i]) * 100 : 0));
  return (
    <>
      <p className="stats-lead">
        {count(t.withTests)} of the {plural(t.codeCommits, "commit", "commits")} changing code {periodText(p.period)} ({pct(t.withTests, t.codeCommits)}) change
        tests too{t.testsOnly > 0 && <>; {plural(t.testsOnly, "commit changes", "commits change")} only tests</>}. Lines added: {count(t.codeLines)} to code,{" "}
        {count(t.testLines)} to tests. Code is a source file by its extension (migrations aside); a test is under a <code>test</code>, <code>tests</code>,{" "}
        <code>__tests__</code> or <code>spec</code> folder, or named like <code>test_x.py</code>, <code>x_test.go</code>, <code>x.test.ts</code> or{" "}
        <code>x.spec.js</code>.
      </p>
      {t.codeCommits === 0 ? (
        <div className="placeholder">No commit changed code {periodText(p.period)}.</div>
      ) : (
        <>
          <h3 className="stats-h">Share of each {p.period.unit}'s commits changing code that change tests</h3>
          <Bars
            dates={dates}
            unit={p.period.unit}
            series={[{ name: "With tests", color: SERIES[0], values: shares }]}
            top={100}
            axis={(v) => `${Math.round(v)}%`}
            label={`Share of the commits changing code that change tests, per ${p.period.unit}`}
            showTip={showTip}
            tip={(i) => t.perBucketCode[i] === 0 ? ["No commit changing code", bucketName(p.period.unit, dates[i])] : [
              `${pct(t.perBucketWith[i], t.perBucketCode[i])} with tests`,
              `${bucketName(p.period.unit, dates[i])}: ${count(t.perBucketWith[i])} of ${plural(t.perBucketCode[i], "commit", "commits")} changing code`,
            ]}
          />
          <TestTable title="Person" rows={t.authors} onShowAuthor={onShowAuthor} />
          <TestTable title="Scope" rows={t.scopes} />
          {project && <TestTable title="Repo" rows={t.repos} />}
        </>
      )}
    </>
  );
}

// ---------------------------------------------------------------------------------------------
// Commit types and scopes

function TypesView({ p, showTip }: { p: Patterns; showTip: ShowTip }) {
  const ty = p.types;
  const dates = p.period.buckets;
  // Each type keeps its slot whether or not it shows up.
  const all = ty.kinds.map((k, i) => ({ name: k.name, color: i < SERIES.length ? SERIES[i] : NEUTRAL, values: k.perBucket, commits: k.commits }));
  const series = all.filter((s) => s.commits > 0);
  const total = p.period.commits;
  const typed = total - (ty.kinds.find((k) => k.name === "no type")?.commits ?? 0);
  const maxRatio = Math.max(0, ...ty.scopes.map((s) => (s.commits > 0 ? s.fixes / s.commits : 0)));
  const maxHours = Math.max(0, ...ty.scopes.map((s) => s.hours));
  return (
    <>
      <p className="stats-lead">
        {count(typed)} of {plural(total, "commit", "commits")} {periodText(p.period)} ({pct(typed, total)}) name a type in their subject, as in{" "}
        <code>feat(scope): …</code>.{" "}
        {ty.others.length > 0 && (
          <>
            <em>Other</em> is {ty.others.map((o) => `${o.name} ${count(o.count)}`).join(", ")}.
          </>
        )}{" "}
        Hover a column for its counts.
      </p>
      {total === 0 ? (
        <div className="placeholder">No commits {periodText(p.period)}.</div>
      ) : (
        <>
          <Bars
            dates={dates}
            unit={p.period.unit}
            series={series}
            normalize
            axis={(v) => `${Math.round(v)}%`}
            label={`Shares of the commit types per ${p.period.unit}`}
            showTip={showTip}
            tip={(i) => {
              const n = sum(series.map((s) => s.values[i]));
              const parts = series
                .filter((s) => s.values[i] > 0)
                .map((s) => `${s.name} ${count(s.values[i])} (${pct(s.values[i], n)})`)
                .join(", ");
              if (n === 0) return ["No commits", bucketName(p.period.unit, dates[i])];
              return [plural(n, "commit", "commits"), `${bucketName(p.period.unit, dates[i])}: ${parts}`];
            }}
          />
          <div className="legend growth-legend">
            {series.map((s) => (
              <span key={s.name} className="legend-item">
                <span className="swatch" style={{ background: s.color }} /> {s.name} <span className="muted">{pct(s.commits, total)}</span>
              </span>
            ))}
          </div>

          <h3 className="stats-h">Scopes</h3>
          <p className="stats-lead">
            {count(ty.scoped)} commits name a scope. A commit with two scopes counts in both, and its <code>time:</code> hours are split between them.
            {ty.otherScopes > 0 && <> {plural(ty.otherScopes, "smaller scope is", "smaller scopes are")} not listed.</>}
          </p>
          {ty.scopes.length > 0 && (
            <table className="stats-table">
              <thead>
                <tr>
                  <th>Scope</th>
                  <th className="num">Commits</th>
                  <th className="num">feat</th>
                  <th className="num">fix</th>
                  <th className="num" title="Fix commits of all its commits">
                    Fix ratio
                  </th>
                  <th className="num" title="Hours of its time: lines">
                    Hours
                  </th>
                </tr>
              </thead>
              <tbody>
                {ty.scopes.map((s) => (
                  <tr key={s.name}>
                    <td className="path">{s.name}</td>
                    <td className="num">{count(s.commits)}</td>
                    <td className="num muted">{s.feats > 0 ? count(s.feats) : "—"}</td>
                    <td className="num muted">{s.fixes > 0 ? count(s.fixes) : "—"}</td>
                    <ShareCell part={s.fixes} whole={s.commits} max={maxRatio} />
                    <td className="num bar-cell" title={s.timed > 0 ? plural(s.timed, "commit with time:", "commits with time:") : "No time: lines"}>
                      <span className="inline-bar" style={{ width: barWidth(maxHours > 0 ? s.hours / maxHours : 0) }} />
                      <span>{s.timed > 0 ? `${s.hours >= 100 ? count(Math.round(s.hours)) : s.hours.toFixed(1)} h` : "—"}</span>
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          )}
        </>
      )}
    </>
  );
}

// ---------------------------------------------------------------------------------------------
// Rhythm

function heat(value: number, max: number): string | undefined {
  if (value <= 0) return undefined;
  return HEAT[Math.min(HEAT.length - 1, Math.floor(Math.sqrt(value / max) * HEAT.length))];
}

/** Commits on Saturday and Sunday, from 20:00 to 07:00, and the busiest hour of a 7 × 24 grid. */
function shape(grid: number[]) {
  const total = sum(grid);
  const weekend = sum(grid.slice(5 * 24));
  let late = 0;
  const byHour = Array.from({ length: 24 }, () => 0);
  grid.forEach((v, cell) => {
    const hour = cell % 24;
    byHour[hour] += v;
    if (hour >= 20 || hour < 7) late += v;
  });
  const busiest = byHour.indexOf(Math.max(...byHour));
  return { total, weekend, late, byHour, busiest };
}

function RhythmView({ p, showTip }: { p: Patterns; showTip: ShowTip }) {
  const [own, setOwn] = useState(false);
  const [who, setWho] = useState<string | null>(null);
  const r = p.rhythm;
  const person = who ? (r.people.find((x) => x.name === who) ?? null) : null;
  const grid = person ? (own ? person.gridOwn : person.grid) : own ? r.teamOwn : r.team;
  const s = useMemo(() => shape(grid), [grid]);
  const max = Math.max(1, ...grid);
  const maxHour = Math.max(1, ...s.byHour);
  const here = zoneName(-new Date().getTimezoneOffset());
  const whose = person ? person.name : "Everyone";
  const hourName = (h: number) => `${String(h).padStart(2, "0")}:00–${String((h + 1) % 24).padStart(2, "0")}:00`;
  return (
    <>
      <div className="stats-subbar">
        <div className="segmented small">
          <button className={!own ? "on" : ""} aria-pressed={!own} onClick={() => setOwn(false)}>
            Your time zone ({here})
          </button>
          <button className={own ? "on" : ""} aria-pressed={own} onClick={() => setOwn(true)}>
            Each author's
          </button>
        </div>
        {person && (
          <button className="link" onClick={() => setWho(null)}>
            Back to everyone
          </button>
        )}
      </div>
      <p className="stats-lead">
        {whose}: {plural(s.total, "commit", "commits")} {periodText(p.period)}, by weekday and hour{" "}
        {own ? "in the time zone each commit records" : `in your time zone, daylight saving time included`}. {pct(s.weekend, s.total)} on Saturday or Sunday,{" "}
        {pct(s.late, s.total)} from 20:00 to 07:00; the busiest hour is {hourName(s.busiest)}.
        {r.zones.length > 1 && (
          <>
            {" "}
            Time zones the commits record: {r.zones
              .slice(0, 4)
              .map((z) => `${zoneName(z.minutes)} ${count(z.commits)}`)
              .join(", ")}
            {r.zones.length > 4 && ` and ${r.zones.length - 4} more`}. A commit made on GitHub's site records UTC, so your own time zone is the default.
          </>
        )}
      </p>
      {s.total === 0 ? (
        <div className="placeholder">No commits {periodText(p.period)}.</div>
      ) : (
        <>
          <div className="heatmap rhythm" style={{ gridTemplateColumns: "44px repeat(24, minmax(12px, 30px)) 56px" }} role="table" aria-label="Commits by weekday and hour">
            <div className="hm-name muted">Hour</div>
            {s.byHour.map((v, h) => (
              <div key={h} className="hm-col" data-tip onPointerMove={(e) => showTip(e, plural(v, "commit", "commits"), `${hourName(h)}, any day`)}>
                {v > 0 && <div className="bar" style={{ height: `${Math.max(2, (v / maxHour) * 100)}%` }} />}
              </div>
            ))}
            <div className="hm-total muted">Total</div>
            {DAYS.map((day, d) => (
              <RhythmRow key={day} day={day} cells={grid.slice(d * 24, d * 24 + 24)} max={max} showTip={showTip} hourName={hourName} />
            ))}
            <div className="hm-name" />
            {s.byHour.map((_, h) => (
              <div key={h} className="hm-day">
                <span>{h % 3 === 0 ? String(h).padStart(2, "0") : ""}</span>
              </div>
            ))}
            <div />
          </div>
          <div className="legend">
            <span className="muted">Commits per hour:</span>
            <span className="swatch empty" /> 0
            {HEAT.map((c, i) => (
              <span key={c} className="swatch" style={{ background: c }} title={`up to ${Math.ceil(max * ((i + 1) / HEAT.length) ** 2)}`} />
            ))}
            <span>{count(max)}</span>
          </div>
        </>
      )}

      <h3 className="stats-h">By person</h3>
      <p className="stats-lead">Click a row for that person's grid.</p>
      <table className="stats-table">
        <thead>
          <tr>
            <th>Person</th>
            <th className="num">Commits</th>
            <th className="num">Weekends</th>
            <th className="num">20:00–07:00</th>
            <th className="num">Busiest hour</th>
          </tr>
        </thead>
        <tbody>
          {r.people.map((x) => {
            const ps = shape(own ? x.gridOwn : x.grid);
            return (
              <tr key={x.name + x.email} className={x.name === who ? "clickable chosen" : "clickable"} onClick={() => setWho(x.name === who ? null : x.name)}>
                <td className={x.me ? "me" : undefined} title={x.email}>
                  {x.name}
                </td>
                <td className="num">{count(x.commits)}</td>
                <td className="num">{pct(ps.weekend, ps.total)}</td>
                <td className="num">{pct(ps.late, ps.total)}</td>
                <td className="num muted">{String(ps.busiest).padStart(2, "0")}:00</td>
              </tr>
            );
          })}
        </tbody>
      </table>
    </>
  );
}

function RhythmRow({ day, cells, max, showTip, hourName }: { day: string; cells: number[]; max: number; showTip: ShowTip; hourName: (h: number) => string }) {
  return (
    <>
      <div className="hm-name">{day}</div>
      {cells.map((v, h) => (
        <div key={h} className="hm-cell" data-tip style={{ background: heat(v, max) }} onPointerMove={(e) => showTip(e, plural(v, "commit", "commits"), `${day} ${hourName(h)}`)} />
      ))}
      <div className="hm-total">{count(sum(cells))}</div>
    </>
  );
}
