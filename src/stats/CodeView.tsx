import { useEffect, useState, type PointerEvent } from "react";
import { invoke } from "@tauri-apps/api/core";
import { ago } from "../RepoRail";
import { barWidth, displayPath } from "../format";
import type { CodeInsights, GrowthSeries, Repo } from "../types";
import type { StatsScope } from "./StatsView";

const VIEWS = ["Survival", "Ownership", "Growth"] as const;
type View = (typeof VIEWS)[number];
const VIEW_KEY = "stats.code";
/** Categorical slots 1–7 of the theme's chart palette (the reference palette, validated per mode); the folded "N more" is neutral. */
const SERIES = [1, 2, 3, 4, 5, 6, 7].map((i) => `var(--series-${i})`);
const OTHER = "var(--series-other)";
const MONTH_NAMES = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];

const count = (n: number) => n.toLocaleString("en-US");
const plural = (n: number, one: string, many: string) => `${count(n)} ${n === 1 ? one : many}`;
const percent = (part: number, whole: number) => (whole > 0 ? `${Math.round((part / whole) * 100)}%` : "—");
/** 1.2M, 340k, 900. */
const short = (n: number) => (n >= 1e6 ? `${(n / 1e6).toFixed(1)}M` : n >= 1e4 ? `${Math.round(n / 1e3)}k` : n >= 1e3 ? `${(n / 1e3).toFixed(1)}k` : String(n));
const monthName = (ym: string) => {
  const [y, m] = ym.split("-").map(Number);
  return `${MONTH_NAMES[m - 1]} ${y}`;
};

type ShowTip = (e: PointerEvent, value: string, label: string) => void;

type Props = {
  scope: StatsScope;
  /** Bumped when a repo's refs move. */
  version: number;
  showTip: ShowTip;
  /** Filters a repo's log to a path and shows it. */
  onShowPath: (repo: Repo, path: string) => void;
};

/** The Code section of Stats: what the trunk's tip holds, read by git blame in the background. */
export default function CodeView({ scope, version, showTip, onShowPath }: Props) {
  const [view, setView] = useState<View>(() => {
    const saved = localStorage.getItem(VIEW_KEY);
    return (VIEWS as readonly string[]).includes(saved ?? "") ? (saved as View) : "Survival";
  });
  const [loaded, setLoaded] = useState<{ key: string; data: CodeInsights | null; error: string | null } | null>(null);
  const [tick, setTick] = useState(0);
  const reposJson = JSON.stringify(scope.repos.map((r) => ({ id: r.id, name: r.name, path: r.path })));
  const key = `${scope.id}|${scope.repos.map((r) => r.id).join(",")}|${version}`;

  useEffect(() => {
    let cancelled = false;
    invoke<CodeInsights>("code_insights", { repos: JSON.parse(reposJson) })
      .then((data) => !cancelled && setLoaded({ key, data, error: null }))
      .catch((e) => !cancelled && setLoaded({ key, data: null, error: String(e) }));
    return () => {
      cancelled = true;
    };
  }, [key, reposJson, tick]);

  // While the background reading goes on, look again every 3 s.
  const data = loaded && loaded.key.startsWith(`${scope.id}|`) ? loaded.data : null;
  const running = data?.repos.some((r) => r.running) ?? false;
  useEffect(() => {
    if (!running) return;
    const timer = setTimeout(() => setTick((t) => t + 1), 3000);
    return () => clearTimeout(timer);
  }, [running, data]);

  const pick = (v: View) => {
    setView(v);
    localStorage.setItem(VIEW_KEY, v);
  };
  const repoOf = (index: number) => (data ? (scope.repos.find((r) => r.id === data.repos[index]?.id) ?? null) : null);

  let body;
  if (loaded?.error && loaded.key.startsWith(`${scope.id}|`)) body = <div className="placeholder error">{loaded.error}</div>;
  else if (!data) body = <div className="placeholder">Reading the trunk's files and history…</div>;
  else if (view === "Survival") body = <Survival c={data} project={scope.project} showTip={showTip} />;
  else if (view === "Ownership") body = <Ownership c={data} project={scope.project} repoOf={repoOf} onShowPath={onShowPath} />;
  else body = <Growth c={data} project={scope.project} showTip={showTip} />;

  return (
    <div className="stats-section code-view">
      <div className="stats-subbar">
        <div className="segmented small" role="tablist" aria-label="Code">
          {VIEWS.map((v) => (
            <button key={v} role="tab" aria-selected={v === view} className={v === view ? "on" : ""} onClick={() => pick(v)}>
              {v}
            </button>
          ))}
        </div>
        {data && <Reading c={data} />}
      </div>
      {body}
    </div>
  );
}

/** Which tip is read, and how far the background reading has come. */
function Reading({ c }: { c: CodeInsights }) {
  const files = c.repos.reduce((s, r) => s + r.files, 0);
  const read = c.repos.reduce((s, r) => s + r.read, 0);
  const failed = c.repos.reduce((s, r) => s + r.failed, 0);
  const months = c.repos.reduce((s, r) => s + r.months, 0);
  const monthsRead = c.repos.reduce((s, r) => s + r.monthsRead, 0);
  const running = c.repos.some((r) => r.running);
  const where = c.repos
    .filter((r) => r.trunk)
    .map((r) => `${c.repos.length > 1 ? `${r.name} ` : ""}${r.trunk} at ${r.tip?.slice(0, 8)}`)
    .join(", ");
  const errors = c.repos.filter((r) => r.error);
  return (
    <span className="muted code-reading">
      {where}
      {running ? (
        <span className="code-progress">
          {" "}
          · reading in the background: {count(read)} of {plural(files, "file", "files")}
          {monthsRead < months && <>, {count(monthsRead)} of {plural(months, "month", "months")}</>}. The numbers count what is read so far.
        </span>
      ) : (
        <> · {plural(read, "file", "files")} read</>
      )}
      {failed > 0 && <span className="warn"> · {count(failed)} could not be read</span>}
      {errors.length > 0 && <span className="warn" title={errors.map((r) => `${r.name}: ${r.error}`).join("\n")}> · not read: {errors.map((r) => r.name).join(", ")}</span>}
    </span>
  );
}

// ---------------------------------------------------------------------------------------------
// Survival

function Survival({ c, project, showTip }: { c: CodeInsights; project: boolean; showTip: ShowTip }) {
  const maxLines = Math.max(1, ...c.authors.map((a) => a.lines));
  const maxAlive = Math.max(1, ...c.cohorts.map((q) => q.alive));
  const many = c.cohorts.length > 12;
  return (
    <>
      <p className="stats-lead">
        {count(c.lines)} lines are alive at the tip{project ? "s" : ""}, by who wrote them (git blame, whitespace changes ignored). Lock files, minified
        files and vendor folders are left out. <em>Written</em> counts the lines the trunk's own commits added, so <em>still alive</em> is how much of it
        survives.
      </p>
      <table className="stats-table code-authors">
        <thead>
          <tr>
            <th>Author</th>
            <th className="num">Lines alive</th>
            <th className="num">Share</th>
            <th className="num" title="Lines the trunk's commits by them added">
              Written
            </th>
            <th className="num" title="Lines alive of the lines written">
              Still alive
            </th>
            <th>Last commit on the trunk</th>
          </tr>
        </thead>
        <tbody>
          {c.authors.map((a) => (
            <tr key={a.name + a.email}>
              <td className={a.me ? "me" : undefined} title={a.email}>
                {a.name}
              </td>
              <td className="num bar-cell">
                <span className="inline-bar" style={{ width: barWidth(a.lines / maxLines) }} />
                <span>{count(a.lines)}</span>
              </td>
              <td className="num">{percent(a.lines, c.lines)}</td>
              <td className="num muted">{a.written > 0 ? count(a.written) : "—"}</td>
              <td className="num">{a.written > 0 ? percent(Math.min(a.lines, a.written), a.written) : "—"}</td>
              <td className="muted">{a.last ? ago(a.last) : "—"}</td>
            </tr>
          ))}
          {c.otherAuthors > 0 && (
            <tr>
              <td className="muted">{plural(c.otherAuthors, "more author", "more authors")}</td>
              <td className="num">{count(c.otherLines)}</td>
              <td className="num">{percent(c.otherLines, c.lines)}</td>
              <td colSpan={3} />
            </tr>
          )}
        </tbody>
      </table>

      <h3 className="stats-h">Lines alive by the quarter they were written</h3>
      <p className="stats-lead">Hover a bar for how many lines that quarter wrote on the trunk and the share still alive.</p>
      {c.cohorts.length === 0 ? (
        <div className="placeholder">Nothing read yet.</div>
      ) : (
        <>
          <div className="cohort-chart" role="img" aria-label="Lines alive by the quarter they were written">
            {c.cohorts.map((q) => (
              <div
                key={q.quarter}
                className="cohort-col"
                data-tip
                onPointerMove={(e) =>
                  showTip(e, `${count(q.alive)} lines alive`, `${q.quarter}: ${count(q.written)} written on the trunk, ${percent(Math.min(q.alive, q.written), q.written)} still alive`)
                }
              >
                {q.alive > 0 && <div className="bar" style={{ height: `${Math.max(2, (q.alive / maxAlive) * 100)}%` }} />}
              </div>
            ))}
          </div>
          <div className="cohort-axis muted">
            {c.cohorts.map((q, i) => (
              <span key={q.quarter}>{!many || q.quarter.endsWith("Q1") || i === 0 ? (many ? q.quarter.slice(0, 4) : q.quarter) : ""}</span>
            ))}
          </div>
        </>
      )}
    </>
  );
}

// ---------------------------------------------------------------------------------------------
// Ownership

function Ownership({
  c,
  project,
  repoOf,
  onShowPath,
}: {
  c: CodeInsights;
  project: boolean;
  repoOf: (index: number) => Repo | null;
  onShowPath: (repo: Repo, path: string) => void;
}) {
  const atRisk = c.folders.filter((f) => f.atRisk).length;
  return (
    <>
      <p className="stats-lead">
        Bus factor {count(c.busFactor)}: the fewest people who together hold over half of the lines alive. A folder is <span className="warn">at risk</span>{" "}
        when its main owner holds half of it or more and has not committed on the trunk for {c.staleDays} days
        {atRisk > 0 ? <> ({plural(atRisk, "folder is", "folders are")}).</> : <> (none is).</>} Folders two levels deep, the biggest first; click one to filter{" "}
        {project ? "its repo's" : "the"} log to it.
      </p>
      {c.folders.length === 0 ? (
        <div className="placeholder">Nothing read yet.</div>
      ) : (
        <table className="stats-table code-folders">
          <thead>
            <tr>
              <th>Folder</th>
              {project && <th>Repo</th>}
              <th className="num">Lines</th>
              <th>Held by</th>
              <th className="num" title="The fewest people holding over half of the folder's lines">
                Bus factor
              </th>
              <th>Main owner's last commit</th>
            </tr>
          </thead>
          <tbody>
            {c.folders.map((f) => {
              const repo = repoOf(f.repo);
              return (
                <tr
                  key={`${f.repo}|${f.path}`}
                  className={[repo && "clickable", f.atRisk && "at-risk"].filter(Boolean).join(" ") || undefined}
                  onClick={() => repo && onShowPath(repo, f.path)}
                  title={`Show the commits that changed ${displayPath(f.path)}`}
                >
                  <td className="path">
                    {f.atRisk && (
                      <span className="warn" title="Its main owner holds half or more and has not committed for a while">
                        ⚠{" "}
                      </span>
                    )}
                    {displayPath(f.path)}
                  </td>
                  {project && <td className="repo-cell">{c.repos[f.repo]?.name}</td>}
                  <td className="num">{count(f.lines)}</td>
                  <td className="owners">
                    {f.owners.map((o, i) => (
                      <span key={o.name}>
                        {i > 0 && ", "}
                        {o.name} <span className="muted">{percent(o.lines, f.lines)}</span>
                      </span>
                    ))}
                  </td>
                  <td className="num">{f.busFactor}</td>
                  <td className={f.atRisk ? "warn" : "muted"}>{f.ownerLast ? ago(f.ownerLast) : "never on the trunk"}</td>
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
// Growth

function Growth({ c, project, showTip }: { c: CodeInsights; project: boolean; showTip: ShowTip }) {
  const [by, setBy] = useState<"languages" | "folders">("languages");
  const g = c.growth;
  const series = by === "languages" ? g.languages : g.folders;
  return (
    <>
      <div className="stats-subbar">
        <h3 className="stats-h">Lines at the end of each month</h3>
        <div className="segmented small">
          <button className={by === "languages" ? "on" : ""} aria-pressed={by === "languages"} onClick={() => setBy("languages")}>
            By language
          </button>
          <button className={by === "folders" ? "on" : ""} aria-pressed={by === "folders"} onClick={() => setBy("folders")}>
            By folder
          </button>
        </div>
        <span className="muted">
          the trunk's first-parent history, a snapshot per month{project ? ", the repos added up" : ""}; files moved leave their old folder
          {!g.complete && "; still reading the months"}
        </span>
      </div>
      {g.months.length === 0 || series.length === 0 ? (
        <div className="placeholder">Nothing read yet.</div>
      ) : (
        <StackedArea months={g.months} series={series} showTip={showTip} />
      )}
    </>
  );
}

const W = 1000;
const H = 260;
const PAD = { left: 48, right: 8, top: 8, bottom: 22 };

/** A round top for the y axis and its four steps. */
function niceMax(v: number): number {
  if (v <= 0) return 1;
  const p = 10 ** Math.floor(Math.log10(v));
  const n = v / p;
  return (n <= 1 ? 1 : n <= 2 ? 2 : n <= 2.5 ? 2.5 : n <= 5 ? 5 : 10) * p;
}

/** Series stacked, the biggest at the bottom; a column per month to hover. */
function StackedArea({ months, series, showTip }: { months: string[]; series: GrowthSeries[]; showTip: ShowTip }) {
  const [hover, setHover] = useState<number | null>(null);
  const n = months.length;
  const totals = months.map((_, i) => series.reduce((s, x) => s + x.values[i], 0));
  const top = niceMax(Math.max(...totals));
  const plotW = W - PAD.left - PAD.right;
  const plotH = H - PAD.top - PAD.bottom;
  const colW = plotW / n;
  const x = (i: number) => PAD.left + colW * (i + 0.5);
  const y = (v: number) => PAD.top + plotH - (v / top) * plotH;
  const color = (s: GrowthSeries, i: number) => (s.folded ? OTHER : SERIES[i % SERIES.length]);
  // Each series' band: its top edge left to right, then its bottom edge back.
  const base = months.map(() => 0);
  const bands = series.map((s, si) => {
    const lower = [...base];
    const upper = lower.map((b, i) => b + s.values[i]);
    upper.forEach((u, i) => (base[i] = u));
    const points =
      n === 1
        ? `${PAD.left},${y(upper[0])} ${PAD.left + plotW},${y(upper[0])} ${PAD.left + plotW},${y(lower[0])} ${PAD.left},${y(lower[0])}`
        : [...upper.map((u, i) => `${x(i)},${y(u)}`), ...lower.map((l, i) => `${x(i)},${y(l)}`).reverse()].join(" ");
    return { s, points, fill: color(s, si) };
  });
  const years = months.map((m, i) => (m.endsWith("-01") || i === 0 ? m.slice(0, 4) : ""));
  const yearEvery = Math.max(1, Math.ceil(years.filter(Boolean).length / 12));
  let shown = 0;
  return (
    <div className="growth">
      <svg className="growth-chart" viewBox={`0 0 ${W} ${H}`} role="img" aria-label="Lines at the end of each month, stacked">
        {[0, 0.25, 0.5, 0.75, 1].map((t) => (
          <g key={t}>
            <line x1={PAD.left} x2={W - PAD.right} y1={y(top * t)} y2={y(top * t)} className="grid" />
            <text x={PAD.left - 6} y={y(top * t) + 4} textAnchor="end" className="axis">
              {short(top * t)}
            </text>
          </g>
        ))}
        {bands.map((b) => (
          <polygon key={b.s.name} points={b.points} style={{ fill: b.fill }} className="band" />
        ))}
        {years.map((label, i) => {
          if (!label) return null;
          if (shown++ % yearEvery !== 0) return null;
          return (
            <text key={i} x={x(i)} y={H - 6} textAnchor="middle" className="axis">
              {label}
            </text>
          );
        })}
        {hover !== null && <line x1={x(hover)} x2={x(hover)} y1={PAD.top} y2={PAD.top + plotH} className="crosshair" />}
        {months.map((m, i) => (
          <rect
            key={m}
            x={PAD.left + colW * i}
            y={PAD.top}
            width={colW}
            height={plotH}
            className="hit"
            data-tip
            onPointerMove={(e) => {
              setHover(i);
              const parts = series
                .map((s) => [s.name, s.values[i]] as const)
                .filter(([, v]) => v > 0)
                .slice(0, 5)
                .map(([name, v]) => `${name} ${count(v)}`);
              showTip(e, `${count(totals[i])} lines`, `${monthName(m)}: ${parts.join(", ")}`);
            }}
            onPointerLeave={() => setHover(null)}
          />
        ))}
      </svg>
      <div className="legend growth-legend">
        {bands.map((b) => (
          <span key={b.s.name} className="legend-item">
            <span className="swatch" style={{ background: b.fill }} /> {b.s.name} <span className="muted">{count(b.s.values[n - 1])}</span>
          </span>
        ))}
      </div>
    </div>
  );
}
