import { useEffect, useMemo, useState, type PointerEvent, type ReactNode } from "react";
import { invoke } from "@tauri-apps/api/core";
import { ago } from "../RepoRail";
import { displayPath, isoDate } from "../format";
import { CiMark, open } from "../github";
import type {
  AuthorStats,
  Board,
  BoardBranch,
  Ci,
  GithubBoard,
  GithubRepo,
  Hotspot,
  OpRequest,
  PullRequest,
  Repo,
  StatsSummary,
  StatsUnit,
} from "../types";

const SECTIONS = ["Branches", "Activity", "Time", "Hotspots"] as const;
type Section = (typeof SECTIONS)[number];
/** Days, 0 for all time. */
const PERIODS: { days: number; label: string }[] = [
  { days: 7, label: "7 days" },
  { days: 30, label: "30 days" },
  { days: 90, label: "90 days" },
  { days: 182, label: "6 months" },
  { days: 365, label: "1 year" },
  { days: 0, label: "All time" },
];
const SECTION_KEY = "stats.section";
const DAYS_KEY = "stats.days";
/** Author rows the Activity grid shows before "Show N more". */
const ROWS = 30;

/** Commits per author, light to dark on the dark surface: the blue ramp's 600 → 200 steps. */
const HEAT = ["#184f95", "#256abf", "#3987e5", "#6da7ec", "#9ec5f4"];

const MONTHS = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
const MONTH_NAMES = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
const WEEKDAYS = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];

const count = (n: number) => n.toLocaleString("en-US");
const hours = (h: number) => (h >= 100 ? `${count(Math.round(h))} h` : `${h.toFixed(1)} h`);
const plural = (n: number, one: string, many: string) => `${count(n)} ${n === 1 ? one : many}`;
const shortDate = (d: Date) => `${MONTHS[d.getMonth()]} ${d.getDate()}`;
const fullDate = (d: Date) => `${shortDate(d)}, ${d.getFullYear()}`;
const longDate = (d: Date) => `${WEEKDAYS[d.getDay()]} ${shortDate(d)}`;

/** A local date from the core's YYYY-MM-DD. */
function parseDay(iso: string): Date {
  const [y, m, d] = iso.split("-").map(Number);
  return new Date(y, m - 1, d);
}

/** "the last 30 days", "the last 6 months", "the last year", "all time". */
function lastText(days: number): string {
  if (days === 0) return "all time";
  if (days === 182) return "the last 6 months";
  if (days === 365) return "the last year";
  return `the last ${days} days`;
}

/** "in the last 30 days", or for all time "since Jul 13, 2005". */
function periodText(s: StatsSummary): string {
  return s.all ? `since ${fullDate(parseDay(s.firstDay))}` : `in ${lastText(s.days)}`;
}

/** A group of the charts in a tooltip: "Mon Dec 1", "the week of Dec 1, 2025", "December 2025", "2025". */
function bucketName(unit: StatsUnit, d: Date): string {
  if (unit === "day") return longDate(d);
  if (unit === "week") return `the week of ${fullDate(d)}`;
  if (unit === "month") return `${MONTH_NAMES[d.getMonth()]} ${d.getFullYear()}`;
  return String(d.getFullYear());
}

/**
 * The labels under the Activity grid's columns. By day: every day of a week, Mondays of a
 * month, Mondays beyond. By week: each month's first week (January as the year). By month:
 * quarters, or only years once there are many. A label needs a few columns of room.
 */
function columnLabels(unit: StatsUnit, dates: Date[]): string[] {
  const n = dates.length;
  if (unit === "day") {
    return dates.map((d, i) => {
      if (n <= 7) return `${WEEKDAYS[d.getDay()]} ${d.getDate()}`;
      if (n <= 31) return d.getDay() === 1 || i === 0 ? shortDate(d) : "";
      return d.getDay() === 1 ? shortDate(d) : "";
    });
  }
  const gap = unit === "week" ? 3 : n <= 36 ? 2 : 6;
  const labels = dates.map((d, i) => {
    const month = d.getMonth();
    const starts = i > 0 && dates[i - 1].getMonth() !== month;
    if (unit === "week") return starts ? (month === 0 ? String(d.getFullYear()) : MONTHS[month]) : "";
    if (month === 0) return String(d.getFullYear());
    return n <= 36 && month % 3 === 0 ? MONTHS[month] : "";
  });
  // The first column names its month and year when the next label leaves room; otherwise the
  // first label does, unless it is a year already.
  const next = labels.findIndex((l, i) => i > 0 && l !== "");
  if (!labels[0] && (next === -1 || next >= gap + 1)) labels[0] = `${MONTHS[dates[0].getMonth()]} ${dates[0].getFullYear()}`;
  else if (!labels[0] && !/^\d+$/.test(labels[next])) labels[next] = `${labels[next]} ${dates[next].getFullYear()}`;
  let last = -Infinity;
  return labels.map((l, i) => {
    if (!l) return "";
    if (i - last < gap) return "";
    last = i;
    return l;
  });
}

function heat(value: number, max: number): string | undefined {
  if (value <= 0) return undefined;
  return HEAT[Math.min(HEAT.length - 1, Math.floor(Math.sqrt(value / max) * HEAT.length))];
}

type Tip = { x: number; y: number; value: string; label: string };
/** Shows the hover readout for a mark: the value strong, what it is under it. */
type ShowTip = (e: PointerEvent, value: string, label: string) => void;

type Loaded<T> = { key: string; data: T | null; error: string | null };

type Props = {
  repo: Repo;
  /** Bumped when the repo's refs move. */
  version: number;
  onJump: (oid: string, name: string) => void;
  onOperation: (request: OpRequest) => void;
  /** Filters the log to a path and shows it. */
  onShowPath: (path: string) => void;
  /** Filters the log to an author and shows it. */
  onShowAuthor: (name: string) => void;
  /** The repo on GitHub when connected: the board's PR and CI columns. */
  github: GithubRepo | null;
};

export default function StatsView({ repo, version, onJump, onOperation, onShowPath, onShowAuthor, github }: Props) {
  const [section, setSection] = useState<Section>(() => {
    const saved = localStorage.getItem(SECTION_KEY);
    return (SECTIONS as readonly string[]).includes(saved ?? "") ? (saved as Section) : "Branches";
  });
  const [days, setDays] = useState<number>(() => {
    const saved = localStorage.getItem(DAYS_KEY);
    return PERIODS.some((p) => String(p.days) === saved) ? Number(saved) : 30;
  });
  const [board, setBoard] = useState<Loaded<Board> | null>(null);
  const [summary, setSummary] = useState<Loaded<StatsSummary> | null>(null);
  const [tip, setTip] = useState<Tip | null>(null);

  const key = `${repo.id}|${days}|${version}`;
  const needBoard = section === "Branches" || section === "Time";
  const needSummary = section !== "Branches";

  useEffect(() => {
    if (!needBoard || board?.key === key) return;
    let cancelled = false;
    invoke<Board>("stats_board", { id: repo.id, path: repo.path, days })
      .then((data) => !cancelled && setBoard({ key, data, error: null }))
      .catch((e) => !cancelled && setBoard({ key, data: null, error: String(e) }));
    return () => {
      cancelled = true;
    };
    // `board` is read only to skip a load already done, so it is not a dependency.
  }, [needBoard, key, repo.id, repo.path, days]);

  useEffect(() => {
    if (!needSummary || summary?.key === key) return;
    let cancelled = false;
    const offset = -new Date().getTimezoneOffset();
    invoke<StatsSummary>("stats_summary", { id: repo.id, path: repo.path, days, offset })
      .then((data) => !cancelled && setSummary({ key, data, error: null }))
      .catch((e) => !cancelled && setSummary({ key, data: null, error: String(e) }));
    return () => {
      cancelled = true;
    };
  }, [needSummary, key, repo.id, repo.path, days]);

  const pick = (s: Section) => {
    setTip(null);
    setSection(s);
    localStorage.setItem(SECTION_KEY, s);
  };
  const pickDays = (d: number) => {
    setTip(null);
    setDays(d);
    localStorage.setItem(DAYS_KEY, String(d));
  };
  const showTip: ShowTip = (e, value, label) => setTip({ x: e.clientX, y: e.clientY, value, label });

  // What another repo loaded is never shown; another period's stays, dimmed, until this one arrives.
  const sameRepo = (l: Loaded<unknown> | null) => l !== null && l.key.startsWith(`${repo.id}|`);
  const shownBoard = sameRepo(board) ? board : null;
  const shownSummary = sameRepo(summary) ? summary : null;
  const loading = (needBoard && board?.key !== key) || (needSummary && summary?.key !== key);

  let body: ReactNode;
  const failed = (needBoard && shownBoard?.error) || (needSummary && shownSummary?.error);
  if (failed) {
    body = <div className="placeholder error">{failed}</div>;
  } else if ((needBoard && !shownBoard?.data) || (needSummary && !shownSummary?.data)) {
    body = (
      <div className="placeholder">
        Reading the history…
        {(days === 0 || days > 90) && " The first read of a long period reads each commit once (about 10 s for 35,000 commits); later reads come from the cache."}
      </div>
    );
  } else if (section === "Branches") {
    body = <BranchBoard repo={repo} board={shownBoard!.data!} github={github} onJump={onJump} onOperation={onOperation} />;
  } else if (section === "Activity") {
    body = <Activity s={shownSummary!.data!} showTip={showTip} onShowAuthor={onShowAuthor} />;
  } else if (section === "Time") {
    body = <TimeTotals s={shownSummary!.data!} board={shownBoard!.data!} onJump={onJump} onShowAuthor={onShowAuthor} />;
  } else {
    body = <Hotspots s={shownSummary!.data!} showTip={showTip} onShowPath={onShowPath} />;
  }

  const meta = section === "Branches" ? shownBoard?.data : shownSummary?.data;
  return (
    <div
      className="stats"
      onPointerLeave={() => setTip(null)}
      onPointerMove={(e) => {
        // Off a mark (or onto the bar above), the readout goes.
        if (!(e.target as HTMLElement).closest("[data-tip]")) setTip(null);
      }}
    >
      <div className="stats-bar">
        <div className="segmented" role="tablist" aria-label="Stats">
          {SECTIONS.map((s) => (
            <button key={s} role="tab" aria-selected={s === section} className={s === section ? "on" : ""} onClick={() => pick(s)}>
              {s}
            </button>
          ))}
        </div>
        <div className="segmented" aria-label="Period">
          {PERIODS.map((p) => (
            <button key={p.days} aria-pressed={p.days === days} className={p.days === days ? "on" : ""} onClick={() => pickDays(p.days)}>
              {p.label}
            </button>
          ))}
        </div>
        <span className="stats-meta">
          {loading && meta ? "Updating…" : meta ? `Read in ${count(meta.elapsedMs)} ms` : ""}
          {meta?.cacheError && <span className="warn" title={meta.cacheError}> · not cached</span>}
        </span>
      </div>
      <div className={loading ? "stats-body stale" : "stats-body"} aria-busy={loading}>
        {body}
      </div>
      {tip && (
        <div className="stats-tip" style={{ left: tip.x + 14, top: tip.y + 14 }}>
          <strong>{tip.value}</strong>
          <span>{tip.label}</span>
        </div>
      )}
    </div>
  );
}

// ---------------------------------------------------------------------------------------------
// Branches

function BranchBoard({
  repo,
  board,
  github,
  onJump,
  onOperation,
}: {
  repo: Repo;
  board: Board;
  github: GithubRepo | null;
  onJump: (oid: string, name: string) => void;
  onOperation: (request: OpRequest) => void;
}) {
  const [showIn, setShowIn] = useState(false);
  // GitHub's side, after the board itself: open pull requests and the CI of each tip.
  const [gh, setGh] = useState<{ board: Board; data: GithubBoard | null; error: string | null } | null>(null);
  useEffect(() => {
    if (!github) return;
    let cancelled = false;
    const tips = board.branches.map((b) => b.tip);
    if (board.trunkTip) tips.push(board.trunkTip);
    invoke<GithubBoard>("github_board", { path: repo.path, tips, fresh: false })
      .then((data) => !cancelled && setGh({ board, data, error: null }))
      .catch((e) => !cancelled && setGh({ board, data: null, error: String(e) }));
    return () => {
      cancelled = true;
    };
  }, [board, github, repo.path]);
  const ghData = github && gh?.board === board ? gh.data : null;
  const prs = new Map<string, PullRequest>();
  for (const pr of ghData?.prs ?? []) if (!prs.has(pr.head)) prs.set(pr.head, pr);
  const ciOf = (oid: string) => ghData?.ci[oid] ?? null;
  const columns = github ? 8 : 6;
  const rowProps = { trunk: board.trunk, github, onJump, onOperation, prs, ciOf };
  const open = board.branches.filter((b) => b.ahead > 0);
  const contained = board.branches.filter((b) => b.ahead === 0);
  const trunk = board.trunk;
  const ready = open.filter((b) => b.behind === 0).length;
  return (
    <div className="stats-section">
      <p className="stats-lead">
        {trunk && board.trunkTip ? (
          <>
            origin/{trunk} is at <code>{board.trunkTip.slice(0, 8)}</code>
            {github && ciOf(board.trunkTip) && (
              <>
                {" "}
                <CiMark ci={ciOf(board.trunkTip)!} repo={github} oid={board.trunkTip} />
              </>
            )}
            {board.trunkDate !== null && <>, committed {ago(board.trunkDate)}</>}.{" "}
          </>
        ) : (
          "origin has no dev, main or master to finalize into. "
        )}
        {plural(open.length, "branch has", "branches have")} commits {trunk ? `origin/${trunk} does not` : "of their own"}
        {trunk && open.length > 0 && <>, {ready === 0 ? "none is" : plural(ready, "is", "are")} ready to finalize</>}.
        {board.days > 0 && (
          <>
            {" "}
            Branches with no commit in {lastText(board.days)} ({count(board.quiet)}) are left out.
          </>
        )}
        {github && gh?.board === board && gh.error && <span className="warn"> GitHub: {gh.error}.</span>}
      </p>
      {board.branches.length === 0 ? (
        <div className="placeholder">
          {board.days > 0 ? `No origin branch has a commit in ${lastText(board.days)}.` : "origin has no branch besides the trunk."}
        </div>
      ) : (
        <table className="stats-table board">
          <thead>
            <tr>
              <th>Branch</th>
              <th>Last commit</th>
              <th className="num" title={trunk ? `Commits origin/${trunk} does not have` : undefined}>
                Ahead
              </th>
              <th className="num" title={trunk ? `Commits of origin/${trunk} the branch does not have; ✓ means it contains the tip of origin/${trunk}` : undefined}>
                Behind {trunk ?? ""}
              </th>
              <th className="num" title="The time: lines of the branch's own commits">
                Time
              </th>
              {github && <th title="The branch's open pull request on GitHub">PR</th>}
              {github && (
                <th className="ci-col" title="CI of the branch's tip">
                  CI
                </th>
              )}
              <th />
            </tr>
          </thead>
          <tbody>
            {open.map((b) => (
              <BoardRow key={b.name} b={b} {...rowProps} />
            ))}
          </tbody>
          {contained.length > 0 && (
            <tbody>
              <tr className="group-row">
                <td colSpan={columns}>
                  <button className="link" aria-expanded={showIn} onClick={() => setShowIn((s) => !s)}>
                    {showIn ? "▾" : "▸"} Already in {trunk ? `origin/${trunk}` : "the trunk"} ({contained.length})
                  </button>
                  <span className="muted"> — Clean up over the branch tree deletes the ones you no longer need.</span>
                </td>
              </tr>
              {showIn &&
                contained.map((b) => <BoardRow key={b.name} b={b} {...rowProps} />)}
            </tbody>
          )}
        </table>
      )}
    </div>
  );
}

const REVIEW: Record<string, string> = {
  APPROVED: "approved",
  CHANGES_REQUESTED: "changes requested",
  REVIEW_REQUIRED: "review required",
};

function BoardRow({
  b,
  trunk,
  github,
  prs,
  ciOf,
  onJump,
  onOperation,
}: {
  b: BoardBranch;
  trunk: string | null;
  github: GithubRepo | null;
  prs: Map<string, PullRequest>;
  ciOf: (oid: string) => Ci | null;
  onJump: (oid: string, name: string) => void;
  onOperation: (request: OpRequest) => void;
}) {
  const pr = prs.get(b.name);
  const ci = ciOf(b.tip);
  const finalize = (e: React.MouseEvent) => {
    e.stopPropagation();
    onOperation({ kind: "finalize", branch: b.name });
  };
  let action: ReactNode = null;
  if (trunk && b.ahead > 0) {
    action =
      b.behind === 0 ? (
        <button className="apply" onClick={finalize} title={`Plan pushing origin/${b.name} to ${trunk} (a fast-forward); nothing runs before you confirm`}>
          Finalize
        </button>
      ) : (
        <button
          className="apply secondary"
          onClick={finalize}
          title={`It must be rebased onto origin/${trunk} first; opens the plan with a message for its author`}
        >
          Behind {count(b.behind)}
        </button>
      );
  }
  return (
    <tr className="clickable" onClick={() => onJump(b.tip, `origin/${b.name}`)} title={`Show origin/${b.name} in the log`}>
      <td className="branch-name">{b.name}</td>
      <td className="last">
        <span className={b.me ? "me" : undefined} title={b.email}>
          {b.author}
        </span>
        <span className="muted"> · {ago(b.date)}</span>
        <div className="subject">{b.subject}</div>
      </td>
      <td className="num">{count(b.ahead)}</td>
      <td className="num">{b.behind === 0 ? <span title={`Contains the tip of origin/${trunk}`}>✓</span> : count(b.behind)}</td>
      <td className="num" title={b.own > 0 ? `${b.timed} of ${plural(b.own, "own commit has", "own commits have")} a time: line` : undefined}>
        {b.timed > 0 ? hours(b.hours) : "—"}
      </td>
      {github && (
        <td className="pr">
          {pr && (
            <button
              className="link"
              title={`${pr.title}\n${pr.draft ? "Draft, " : ""}into ${pr.base}${pr.review ? `, ${REVIEW[pr.review] ?? pr.review}` : ""}\nOpen it on GitHub`}
              onClick={(e) => {
                e.stopPropagation();
                open(pr.url);
              }}
            >
              #{pr.number}
              {pr.draft && <span className="muted"> draft</span>}
              {pr.review === "APPROVED" && <span className="muted"> ✓ approved</span>}
              {pr.review === "CHANGES_REQUESTED" && <span className="muted"> changes</span>}
            </button>
          )}
        </td>
      )}
      {github && <td className="ci-col">{ci && <CiMark ci={ci} repo={github} oid={b.tip} />}</td>}
      <td className="act">{action}</td>
    </tr>
  );
}

// ---------------------------------------------------------------------------------------------
// Activity

function Activity({ s, showTip, onShowAuthor }: { s: StatsSummary; showTip: ShowTip; onShowAuthor: (name: string) => void }) {
  const [allRows, setAllRows] = useState(false);
  const dates = useMemo(() => s.buckets.map(parseDay), [s.buckets]);
  const labels = useMemo(() => columnLabels(s.unit, dates), [s.unit, dates]);
  const perBucket = useMemo(() => {
    const everyone = s.others ? [...s.authors, s.others] : s.authors;
    return dates.map((_, i) => everyone.reduce((sum, a) => sum + a.perBucket[i], 0));
  }, [dates, s.authors, s.others]);
  // The folded row sums many people: it is drawn on the listed authors' scale, not its own.
  const maxCell = Math.max(1, ...s.authors.flatMap((a) => a.perBucket));
  const maxBucket = Math.max(1, ...perBucket);
  // Hundreds of months (all time on an old repo) get thinner columns and gaps to fit.
  const dense = dates.length > 100;
  const columns = `minmax(110px, 180px) repeat(${dates.length}, minmax(${dense ? 2 : 3}px, 22px)) 56px`;
  const rows = allRows ? s.authors : s.authors.slice(0, ROWS);
  const authors = s.authors.length + s.otherAuthors;
  return (
    <div className="stats-section">
      <p className="stats-lead">
        {plural(s.commits, "commit", "commits")} by {plural(authors, "author", "authors")} on {s.source} {periodText(s)}, merges left out
        {s.unit !== "day" && <>, by {s.unit}</>}.
        {s.copies > 0 && <> {plural(s.copies, "rebased or cherry-picked copy", "rebased or cherry-picked copies")} counted once.</>}
      </p>
      {s.commits === 0 ? (
        <div className="placeholder">No commits {periodText(s)}.</div>
      ) : (
        <div className={dense ? "heatmap dense" : "heatmap"} style={{ gridTemplateColumns: columns }} role="table" aria-label={`Commits per author per ${s.unit}`}>
          <div className="hm-name muted" title={`Commits per ${s.unit}, all authors`}>
            Commits per {s.unit}
          </div>
          {perBucket.map((v, i) => (
            <div
              key={i}
              className="hm-col"
              data-tip
              onPointerMove={(e) => showTip(e, plural(v, "commit", "commits"), bucketName(s.unit, dates[i]))}
            >
              {v > 0 && <div className="bar" style={{ height: `${Math.max(2, (v / maxBucket) * 100)}%` }} />}
            </div>
          ))}
          <div className="hm-total muted" title={`The busiest ${s.unit}`}>
            max {count(maxBucket)}
          </div>

          <div className="hm-name" />
          {labels.map((label, i) => (
            <div key={i} className="hm-day">
              <span>{label}</span>
            </div>
          ))}
          <div className="hm-total muted">Total</div>

          {rows.map((a) => (
            <AuthorRow key={a.name + a.email} a={a} unit={s.unit} dates={dates} max={maxCell} showTip={showTip} onShowAuthor={onShowAuthor} />
          ))}
          {s.authors.length > ROWS && (
            <button className="hm-name link hm-more" onClick={() => setAllRows((v) => !v)}>
              {allRows ? "Show fewer" : `Show ${count(s.authors.length - ROWS)} more`}
            </button>
          )}
          {s.authors.length > ROWS && <div className="hm-fill" style={{ gridColumn: `span ${dates.length + 1}` }} />}
          {s.others && (
            <AuthorRow
              a={s.others}
              label={plural(s.otherAuthors, "more author", "more authors")}
              unit={s.unit}
              dates={dates}
              max={maxCell}
              showTip={showTip}
            />
          )}
        </div>
      )}
      {s.commits > 0 && (
        <div className="legend">
          <span className="muted">Commits per author per {s.unit}:</span>
          <span className="swatch empty" /> 0
          {HEAT.map((c, i) => (
            <span key={c} className="swatch" style={{ background: c }} title={`up to ${Math.ceil(maxCell * ((i + 1) / HEAT.length) ** 2)}`} />
          ))}
          <span>{count(maxCell)}</span>
          <span className="muted"> · click a name to filter the log to it</span>
        </div>
      )}
    </div>
  );
}

/** One author's row of the grid; with `label`, the folded row of the authors not listed. */
function AuthorRow({
  a,
  label,
  unit,
  dates,
  max,
  showTip,
  onShowAuthor,
}: {
  a: AuthorStats;
  label?: string;
  unit: StatsUnit;
  dates: Date[];
  max: number;
  showTip: ShowTip;
  onShowAuthor?: (name: string) => void;
}) {
  const name = label ?? a.name;
  return (
    <>
      {onShowAuthor ? (
        <button className={a.me ? "hm-name link me" : "hm-name link"} title={`${a.email}\nShow ${a.name}'s commits in the log`} onClick={() => onShowAuthor(a.name)}>
          {a.name}
        </button>
      ) : (
        <div className="hm-name muted" title="Authors past the first 100 by commits, summed">
          {name}
        </div>
      )}
      {a.perBucket.map((v, i) => (
        <div
          key={i}
          className="hm-cell"
          data-tip
          style={{ background: heat(v, max) }}
          onPointerMove={(e) => showTip(e, plural(v, "commit", "commits"), `${name} · ${bucketName(unit, dates[i])}`)}
        />
      ))}
      <div className="hm-total">{count(a.commits)}</div>
    </>
  );
}

// ---------------------------------------------------------------------------------------------
// Time

function TimeTotals({
  s,
  board,
  onJump,
  onShowAuthor,
}: {
  s: StatsSummary;
  board: Board;
  onJump: (oid: string, name: string) => void;
  onShowAuthor: (name: string) => void;
}) {
  const authors = [...s.authors].sort((a, b) => b.hours - a.hours || b.commits - a.commits);
  const spans = s.timeBuckets.map(parseDay);
  const first = parseDay(s.firstDay);
  const totals = spans.map((_, i) => [...s.authors, ...(s.others ? [s.others] : [])].reduce((sum, a) => sum + a.perTime[i], 0));
  const branches = board.branches.filter((b) => b.own > 0).sort((a, b) => b.hours - a.hours || b.date - a.date);
  // A first week or month the period starts inside of says from when it counts.
  const spanLabel = (d: Date, i: number) => {
    if (s.timeUnit === "year") return String(d.getFullYear());
    if (i === 0 && d < first) return s.timeUnit === "month" ? `from ${fullDate(first)}` : `from ${shortDate(first)}`;
    if (s.timeUnit === "month") return i === 0 || d.getMonth() === 0 ? `${MONTHS[d.getMonth()]} ${d.getFullYear()}` : MONTHS[d.getMonth()];
    return shortDate(d);
  };
  const by = s.timeUnit === "week" ? "week (weeks start on Monday)" : s.timeUnit;
  return (
    <div className="stats-section">
      <p className="stats-lead">
        {hours(s.hours)} in the <code>time:</code> lines of {count(s.timed)} of {plural(s.commits, "commit", "commits")} on {s.source} {periodText(s)}, by {by}. A
        day counts as 8 h.
        {s.unreadTimes > 0 && (
          <span className="warn" title={s.timeExamples.map((e) => `${e.oid.slice(0, 8)} ${e.author}: time: ${e.value}`).join("\n")}>
            {" "}
            {count(s.unreadTimes)} <code>time:</code> {s.unreadTimes === 1 ? "value is" : "values are"} not a duration and not counted (hover for
            them).
          </span>
        )}
      </p>
      {s.commits === 0 ? (
        <div className="placeholder">No commits {periodText(s)}.</div>
      ) : (
        <table className="stats-table time">
          <thead>
            <tr>
              <th>Author</th>
              {spans.map((d, i) => (
                <th key={s.timeBuckets[i]} className="num">
                  {spanLabel(d, i)}
                </th>
              ))}
              <th className="num">Total</th>
              <th className="num" title="Commits with a time: line, of all their commits">
                With time:
              </th>
            </tr>
          </thead>
          <tbody>
            {authors.map((a) => (
              <tr key={a.name + a.email}>
                <td>
                  <button className={a.me ? "link me" : "link"} title={`${a.email}\nShow ${a.name}'s commits in the log`} onClick={() => onShowAuthor(a.name)}>
                    {a.name}
                  </button>
                </td>
                {a.perTime.map((h, i) => (
                  <td key={i} className="num">
                    {h > 0 ? hours(h) : ""}
                  </td>
                ))}
                <td className="num strong">{a.hours > 0 ? hours(a.hours) : "—"}</td>
                <td className="num muted">
                  {count(a.timed)} of {count(a.commits)}
                </td>
              </tr>
            ))}
            {s.others && (
              <tr title="Authors past the first 100 by commits, summed; none of them has a time: line">
                <td className="muted">{plural(s.otherAuthors, "more author", "more authors")}</td>
                {s.others.perTime.map((_, i) => (
                  <td key={i} className="num" />
                ))}
                <td className="num strong">—</td>
                <td className="num muted">0 of {count(s.others.commits)}</td>
              </tr>
            )}
          </tbody>
          <tfoot>
            <tr>
              <td>All</td>
              {totals.map((h, i) => (
                <td key={i} className="num">
                  {h > 0 ? hours(h) : ""}
                </td>
              ))}
              <td className="num strong">{hours(s.hours)}</td>
              <td className="num muted">
                {count(s.timed)} of {count(s.commits)}
              </td>
            </tr>
          </tfoot>
        </table>
      )}

      <h3 className="stats-h">By branch</h3>
      <p className="stats-lead">
        The <code>time:</code> lines of each branch's own commits (the ones origin/{board.trunk ?? "dev"} does not have),{" "}
        {board.days > 0 ? `for branches with a commit in ${lastText(board.days)}.` : "for every branch."}
      </p>
      {branches.length === 0 ? (
        <div className="placeholder">No open branch.</div>
      ) : (
        <table className="stats-table">
          <thead>
            <tr>
              <th>Branch</th>
              <th>Last commit by</th>
              <th className="num">Time</th>
              <th className="num">With time:</th>
            </tr>
          </thead>
          <tbody>
            {branches.map((b) => (
              <tr key={b.name} className="clickable" onClick={() => onJump(b.tip, `origin/${b.name}`)} title={`Show origin/${b.name} in the log`}>
                <td className="branch-name">{b.name}</td>
                <td className={b.me ? "me" : undefined}>{b.author}</td>
                <td className="num strong">{b.timed > 0 ? hours(b.hours) : "—"}</td>
                <td className="num muted">
                  {count(b.timed)} of {count(b.own)}
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      )}
    </div>
  );
}

// ---------------------------------------------------------------------------------------------
// Hotspots

function Hotspots({ s, showTip, onShowPath }: { s: StatsSummary; showTip: ShowTip; onShowPath: (path: string) => void }) {
  const [kind, setKind] = useState<"files" | "folders">("files");
  const dates = useMemo(() => s.buckets.map(parseDay), [s.buckets]);
  const added = s.added.reduce((a, b) => a + b, 0);
  const removed = s.removed.reduce((a, b) => a + b, 0);
  // One scale for both directions: a removed line is as long as an added one. A generated dump
  // of 100,000 lines would flatten every other bar, so bars far above the rest (over 3 times
  // the 90th percentile) are cut off with a break mark; their tooltip keeps the real number.
  const days = [...s.added, ...s.removed].filter((v) => v > 0).sort((a, b) => a - b);
  const top = days.length ? days[days.length - 1] : 1;
  const max = days.length ? Math.min(top, days[Math.floor(days.length * 0.9)] * 3) : 1;
  const bar = (v: number) => `${Math.max(1, Math.min(1, v / max) * 100)}%`;
  const spots: Hotspot[] = kind === "files" ? s.files : s.folders;
  const maxCommits = Math.max(1, ...spots.map((h) => h.commits));
  return (
    <div className="stats-section">
      <p className="stats-lead">
        {count(added)} lines added and {count(removed)} removed by {plural(s.commits, "commit", "commits")} on {s.source} {periodText(s)}. Binary files
        count as changed with no lines.
      </p>
      {s.commits > 0 && (
        <>
          <div className="legend">
            <span className="swatch" style={{ background: "var(--viz-added)" }} /> Added
            <span className="swatch" style={{ background: "var(--viz-removed)" }} /> Removed
            <span className="muted">
              {" "}
              · lines per {s.unit}
              {top > max ? `, cut off at ${count(max)}: a broken bar is taller (up to ${count(top)})` : `, up to ${count(max)}`}
            </span>
          </div>
          <div className="lines-chart" role="img" aria-label={`Lines added and removed per ${s.unit}: ${count(added)} added, ${count(removed)} removed`}>
            {dates.map((d, i) => (
              <div
                key={i}
                className="lc-col"
                data-tip
                onPointerMove={(e) =>
                  showTip(e, `+${count(s.added[i])} −${count(s.removed[i])}`, `lines ${s.unit === "day" ? "on" : "in"} ${bucketName(s.unit, d)}`)
                }
              >
                <div className="lc-up">
                  {s.added[i] > 0 && <div className={s.added[i] > max ? "bar added clipped" : "bar added"} style={{ height: bar(s.added[i]) }} />}
                </div>
                <div className="lc-down">
                  {s.removed[i] > 0 && (
                    <div className={s.removed[i] > max ? "bar removed clipped" : "bar removed"} style={{ height: bar(s.removed[i]) }} />
                  )}
                </div>
              </div>
            ))}
          </div>
          <div className="lines-axis muted">
            <span>{isoDate(parseDay(s.firstDay))}</span>
            <span>{isoDate(new Date())}</span>
          </div>
        </>
      )}

      <div className="stats-subbar">
        <h3 className="stats-h">Most changed</h3>
        <div className="segmented small">
          <button className={kind === "files" ? "on" : ""} aria-pressed={kind === "files"} onClick={() => setKind("files")}>
            Files
          </button>
          <button className={kind === "folders" ? "on" : ""} aria-pressed={kind === "folders"} onClick={() => setKind("folders")}>
            Folders
          </button>
        </div>
        <span className="muted">by the commits that changed them{kind === "folders" ? " (two levels deep)" : ""}; click one to filter the log to it</span>
      </div>
      {spots.length === 0 ? (
        <div className="placeholder">Nothing changed {periodText(s)}.</div>
      ) : (
        <table className="stats-table hot">
          <thead>
            <tr>
              <th>{kind === "files" ? "File" : "Folder"}</th>
              <th className="num">Commits</th>
              <th className="num">Added</th>
              <th className="num">Removed</th>
              <th className="num">Authors</th>
            </tr>
          </thead>
          <tbody>
            {spots.map((h) => (
              <tr key={h.path} className="clickable" onClick={() => onShowPath(h.path)} title={`Show the commits that changed ${displayPath(h.path)}`}>
                <td className="path">{displayPath(h.path)}</td>
                <td className="num bar-cell">
                  <span className="inline-bar" style={{ width: `${(h.commits / maxCommits) * 100}%` }} />
                  <span>{count(h.commits)}</span>
                </td>
                <td className="num">{h.added > 0 ? `+${count(h.added)}` : "0"}</td>
                <td className="num">{h.removed > 0 ? `−${count(h.removed)}` : "0"}</td>
                <td className="num">{count(h.authors)}</td>
              </tr>
            ))}
          </tbody>
        </table>
      )}
    </div>
  );
}
