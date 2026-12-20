import { useEffect, useMemo, useState, type PointerEvent, type ReactNode } from "react";
import { invoke } from "@tauri-apps/api/core";
import { ago } from "../RepoRail";
import { barWidth, displayPath, isoDate, logDate } from "../format";
import { CiMark, open } from "../github";
import CodeView from "./CodeView";
import MapView from "./MapView";
import PatternsView from "./PatternsView";
import type {
  AuthorStats,
  Board,
  BoardBranch,
  Ci,
  GithubBoard,
  GithubRepo,
  Hotspot,
  MergeAnswer,
  OpRequest,
  PullRequest,
  Repo,
  RepoBoard,
  StatsSummary,
  StatsUnit,
} from "../types";

const SECTIONS = ["Branches", "Activity", "Time", "Hotspots", "Patterns", "Code", "Map"] as const;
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

/** Commits per author, from the background toward the strongest blue: the theme's heat ramp (the reference blue ramp's 600 → 200 steps on a dark background, 150 → 550 on a light one). */
const HEAT = [1, 2, 3, 4, 5].map((i) => `var(--heat-${i})`);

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

/** What a Stats tab counts: one repo, or a project's repos. */
export type StatsScope = {
  /** Keys what is loaded: the repo's id, or "project:" and the project's name. */
  id: string;
  name: string;
  repos: Repo[];
  project: boolean;
};

type Props = {
  scope: StatsScope;
  /** Bumped when a repo's refs move. */
  version: number;
  /** Shows a commit in a repo's log (another repo's, from a project). */
  onJump: (repo: Repo, oid: string, name: string) => void;
  /** Plans an operation in the repo (a repo's own Stats only). */
  onOperation: (request: OpRequest) => void;
  /** Filters a repo's log to a path and shows it. */
  onShowPath: (repo: Repo, path: string) => void;
  /** Filters the log to an author and shows it; a project has no one log. */
  onShowAuthor: ((name: string) => void) | null;
  /** A file's history in a History tab of its repo, from the map. */
  onShowHistory: (repo: Repo, path: string, rev: string) => void;
  /** A file in the Files tab of its repo, from the map. */
  onOpenFile: (repo: Repo, path: string, rev: string) => void;
  /** The repo on GitHub when connected: the board's PR and CI columns (a repo's own Stats). */
  github: GithubRepo | null;
};

/** Repos a project could not read, from the summary and the boards. */
function NotRead({ summary, boards }: { summary: StatsSummary | null; boards: RepoBoard[] | null }) {
  const failed = new Map<string, string>();
  for (const r of summary?.repos ?? []) if (r.error) failed.set(r.name, r.error);
  for (const b of boards ?? []) if (b.error) failed.set(b.name, b.error);
  if (failed.size === 0) return null;
  return (
    <div className="stats-section stats-notes">
      <p className="stats-lead warn">
        Not counted, as they could not be read (hover for why):{" "}
        {[...failed].map(([name, error], i) => (
          <span key={name} title={error}>
            {i > 0 && ", "}
            {name}
          </span>
        ))}
        .
      </p>
    </div>
  );
}

export default function StatsView({ scope, version, onJump, onOperation, onShowPath, onShowAuthor, onShowHistory, onOpenFile, github }: Props) {
  const [section, setSection] = useState<Section>(() => {
    const saved = localStorage.getItem(SECTION_KEY);
    return (SECTIONS as readonly string[]).includes(saved ?? "") ? (saved as Section) : "Branches";
  });
  const [days, setDays] = useState<number>(() => {
    const saved = localStorage.getItem(DAYS_KEY);
    return PERIODS.some((p) => String(p.days) === saved) ? Number(saved) : 30;
  });
  const [board, setBoard] = useState<Loaded<RepoBoard[]> | null>(null);
  const [summary, setSummary] = useState<Loaded<StatsSummary> | null>(null);
  const [tip, setTip] = useState<Tip | null>(null);

  // What the core reads: each repo's id (its cache), name and path.
  const reposJson = JSON.stringify(scope.repos.map((r) => ({ id: r.id, name: r.name, path: r.path })));
  const key = `${scope.id}|${scope.repos.map((r) => r.id).join(",")}|${days}|${version}`;
  const needBoard = section === "Branches" || section === "Time";
  const needSummary = section === "Activity" || section === "Time" || section === "Hotspots";

  useEffect(() => {
    if (!needBoard || board?.key === key) return;
    let cancelled = false;
    invoke<RepoBoard[]>("stats_board", { repos: JSON.parse(reposJson), days })
      .then((data) => !cancelled && setBoard({ key, data, error: null }))
      .catch((e) => !cancelled && setBoard({ key, data: null, error: String(e) }));
    return () => {
      cancelled = true;
    };
    // `board` is read only to skip a load already done, so it is not a dependency.
  }, [needBoard, key, reposJson, days]);

  useEffect(() => {
    if (!needSummary || summary?.key === key) return;
    let cancelled = false;
    const offset = -new Date().getTimezoneOffset();
    invoke<StatsSummary>("stats_summary", { repos: JSON.parse(reposJson), days, offset })
      .then((data) => !cancelled && setSummary({ key, data, error: null }))
      .catch((e) => !cancelled && setSummary({ key, data: null, error: String(e) }));
    return () => {
      cancelled = true;
    };
  }, [needSummary, key, reposJson, days]);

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

  // What another repo or project loaded is never shown; another period's stays, dimmed, until
  // this one arrives.
  const sameScope = (l: Loaded<unknown> | null) => l !== null && l.key.startsWith(`${scope.id}|`);
  const shownBoard = sameScope(board) ? board : null;
  const shownSummary = sameScope(summary) ? summary : null;
  const loading = (needBoard && board?.key !== key) || (needSummary && summary?.key !== key);
  const repoOf = (id: string) => scope.repos.find((r) => r.id === id) ?? null;

  let body: ReactNode;
  const failed = (needBoard && shownBoard?.error) || (needSummary && shownSummary?.error);
  if (section === "Map") {
    body = <MapView key={scope.id} scope={scope} days={days} version={version} onShowPath={onShowPath} onShowAuthor={onShowAuthor} onShowHistory={onShowHistory} onOpenFile={onOpenFile} />;
  } else if (section === "Code") {
    body = <CodeView scope={scope} version={version} showTip={showTip} onShowPath={onShowPath} />;
  } else if (section === "Patterns") {
    body = (
      <PatternsView scope={scope} days={days} version={version} showTip={showTip} onShowPath={onShowPath} onShowAuthor={onShowAuthor} onJump={onJump} />
    );
  } else if (failed) {
    body = <div className="placeholder error">{failed}</div>;
  } else if ((needBoard && !shownBoard?.data) || (needSummary && !shownSummary?.data)) {
    body = (
      <div className="placeholder">
        Reading the history…
        {(days === 0 || days > 90) && " The first read of a long period reads each commit once (about 10 s for 35,000 commits); later reads come from the cache."}
      </div>
    );
  } else if (section === "Branches") {
    const boards = shownBoard!.data!;
    body = scope.project ? (
      <ProjectBoard boards={boards} repoOf={repoOf} onJump={onJump} />
    ) : (
      <BranchBoard
        repo={scope.repos[0]}
        board={boards[0].board!}
        github={github}
        onJump={(oid, name) => onJump(scope.repos[0], oid, name)}
        onOperation={onOperation}
      />
    );
  } else if (section === "Activity") {
    body = <Activity s={shownSummary!.data!} project={scope.project} showTip={showTip} onShowAuthor={onShowAuthor} />;
  } else if (section === "Time") {
    body = <TimeTotals s={shownSummary!.data!} boards={shownBoard!.data!} project={scope.project} repoOf={repoOf} onJump={onJump} onShowAuthor={onShowAuthor} />;
  } else {
    body = <Hotspots s={shownSummary!.data!} project={scope.project} repoOf={repoOf} showTip={showTip} onShowPath={onShowPath} />;
  }

  const boardMeta = shownBoard?.data
    ? {
        elapsedMs: Math.max(0, ...shownBoard.data.map((b) => b.board?.elapsedMs ?? 0)),
        cacheError: shownBoard.data.map((b) => b.board?.cacheError).find(Boolean) ?? null,
      }
    : null;
  const meta = section === "Code" || section === "Patterns" || section === "Map" ? null : section === "Branches" ? boardMeta : shownSummary?.data;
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
        {section === "Code" ? (
          <span className="muted">the code at the trunk's tip now; growth over all time</span>
        ) : (
          <div className="segmented" aria-label="Period">
            {PERIODS.map((p) => (
              <button key={p.days} aria-pressed={p.days === days} className={p.days === days ? "on" : ""} onClick={() => pickDays(p.days)}>
                {p.label}
              </button>
            ))}
          </div>
        )}
        <span className="stats-meta">
          {loading && meta ? "Updating…" : meta ? `Read in ${count(meta.elapsedMs)} ms` : ""}
          {meta?.cacheError && <span className="warn" title={meta.cacheError}> · not cached</span>}
        </span>
      </div>
      <div className={loading ? "stats-body stale" : "stats-body"} aria-busy={loading}>
        {scope.project && <NotRead summary={needSummary ? (shownSummary?.data ?? null) : null} boards={needBoard ? (shownBoard?.data ?? null) : null} />}
        {body}
      </div>
      {tip && (
        <div
          className="stats-tip"
          // Near the right edge it opens to the left of the pointer, so it stays on screen.
          style={tip.x > window.innerWidth - 360 ? { left: tip.x - 14, top: tip.y + 14, transform: "translateX(-100%)" } : { left: tip.x + 14, top: tip.y + 14 }}
        >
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
    // A local row's tip is not on GitHub yet; asked now, "unknown" would be kept for minutes after
    // its push.
    const tips = board.branches.filter((b) => !b.local).map((b) => b.tip);
    if (board.trunkTip) tips.push(board.trunkTip);
    invoke<GithubBoard>("github_board", { path: repo.path, tips, fresh: false })
      .then((data) => !cancelled && setGh({ board, data, error: null }))
      .catch((e) => !cancelled && setGh({ board, data: null, error: String(e) }));
    return () => {
      cancelled = true;
    };
  }, [board, github, repo.path]);
  // Whether each branch merges into the trunk, after the board is drawn: only those both ahead
  // and behind need git (the rest are already in the trunk or a fast-forward).
  const [merges, setMerges] = useState<{ board: Board; found: Map<string, MergeAnswer> } | null>(null);
  useEffect(() => {
    const trunkTip = board.trunkTip;
    const asked = board.branches.filter((b) => b.ahead > 0 && b.behind > 0).map((b) => b.tip);
    if (!trunkTip || asked.length === 0) return;
    let cancelled = false;
    invoke<MergeAnswer[]>("merge_checks", { path: repo.path, trunk: trunkTip, branches: asked })
      .then((answers) => !cancelled && setMerges({ board, found: new Map(asked.map((tip, i) => [tip, answers[i]])) }))
      .catch((e) => !cancelled && setMerges({ board, found: new Map(asked.map((tip) => [tip, { Err: String(e) }])) }));
    return () => {
      cancelled = true;
    };
  }, [board, repo.path]);
  const mergeOf = (tip: string): MergeAnswer | null => (merges?.board === board ? (merges.found.get(tip) ?? null) : null);
  const ghData = github && gh?.board === board ? gh.data : null;
  const prs = new Map<string, PullRequest>();
  for (const pr of ghData?.prs ?? []) if (!prs.has(pr.head)) prs.set(pr.head, pr);
  const ciOf = (oid: string) => ghData?.ci[oid] ?? null;
  const columns = github ? 9 : 7;
  const rowProps = { trunk: board.trunk, github, onJump, onOperation, prs, ciOf, mergeOf };
  const open = board.branches.filter((b) => b.ahead > 0);
  const contained = board.branches.filter((b) => b.ahead === 0);
  const trunk = board.trunk;
  const ready = open.filter((b) => !b.local && b.behind === 0).length;
  const unpushed = open.filter((b) => b.local).length;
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
            {board.trunkDate !== null && <>, from {ago(board.trunkDate)}</>}.{" "}
          </>
        ) : (
          "origin has no dev, main or master to finalize into. "
        )}
        {plural(open.length, "branch has", "branches have")} commits {trunk ? `origin/${trunk} does not` : "of their own"}
        {trunk && open.length > 0 && <>, {ready === 0 ? "none is" : plural(ready, "is", "are")} ready to finalize</>}
        {unpushed > 0 && <>, {plural(unpushed, "is", "are")} only local, not pushed yet</>}.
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
              <th
                className="merge-col"
                title={trunk ? `Whether the branch merges into origin/${trunk} without conflicts (git merge-tree, with nothing written to the repo)` : undefined}
              >
                Merges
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
  mergeOf,
}: {
  b: BoardBranch;
  trunk: string | null;
  github: GithubRepo | null;
  prs: Map<string, PullRequest>;
  ciOf: (oid: string) => Ci | null;
  mergeOf: (tip: string) => MergeAnswer | null;
  onJump: (oid: string, name: string) => void;
  onOperation: (request: OpRequest) => void;
}) {
  const pr = prs.get(b.name);
  const ci = ciOf(b.tip);
  const finalize = (e: React.MouseEvent) => {
    e.stopPropagation();
    onOperation({ kind: "finalize", branch: b.name });
  };
  const push = (e: React.MouseEvent) => {
    e.stopPropagation();
    onOperation({ kind: "push", branch: b.name });
  };
  const shown = refName(b);
  let action: ReactNode = null;
  if (b.local) {
    action = (
      <button className="apply" onClick={push} title={`Plan pushing ${b.name} to origin; once its CI ran, Finalize takes it. Nothing runs before you confirm`}>
        Push
      </button>
    );
  } else if (trunk && b.ahead > 0) {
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
    <tr className="clickable" onClick={() => onJump(b.tip, shown)} title={`Show ${shown} in the log`}>
      <td className="branch-name">
        {b.name}
        <UnpushedTag b={b} />
      </td>
      <td className="last">
        <span className={b.me ? "me" : undefined} title={b.email}>
          {b.author}
        </span>
        <span className="muted" title={dateTitle(b)}>
          {" "}
          · {ago(b.date)}
        </span>
        <div className="subject">{b.subject}</div>
      </td>
      <td className="num">{count(b.ahead)}</td>
      <td className="num">{b.behind === 0 ? <span title={`Contains the tip of origin/${trunk}`}>✓</span> : count(b.behind)}</td>
      <td className="merge-col">
        <MergeMark b={b} trunk={trunk} answer={mergeOf(b.tip)} />
      </td>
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

/** The ref a board row stands for: the local branch for a local row, else origin's. */
function refName(b: BoardBranch): string {
  return b.local ? b.name : `origin/${b.name}`;
}

/** "local" on a branch only this clone has; "+2 local" on an origin branch whose local namesake has more. */
function UnpushedTag({ b }: { b: BoardBranch }) {
  if (b.unpushed === 0) return null;
  const commits = plural(b.unpushed, "commit", "commits");
  return b.local ? (
    <span className="branch-tag local" title={`Only in this clone: ${commits} on no origin branch. Push it to run its CI and finalize it.`}>
      local
    </span>
  ) : (
    <span className="branch-tag local" title={`Local ${b.name} has ${commits} origin/${b.name} does not: push them before finalizing.`}>
      +{count(b.unpushed)} local
    </span>
  );
}

/** When the tip was written, as the log shows it, and when it was committed, if a rebase moved that. */
function dateTitle(b: BoardBranch): string {
  const written = `Written ${logDate(b.date / 1000)}`;
  return Math.abs(b.committed - b.date) < 60_000 ? written : `${written}\nCommitted ${logDate(b.committed / 1000)} (rebased or picked since)`;
}

/** A board row's merge answer: ✓, "2 conflicts" with the files in its tooltip, or still checking. */
function MergeMark({ b, trunk, answer }: { b: BoardBranch; trunk: string | null; answer: MergeAnswer | null }) {
  if (!trunk) return null;
  if (b.ahead === 0) return <span className="muted" title={`Already in origin/${trunk}`}>✓</span>;
  if (b.behind === 0) return <span title={`Contains the tip of origin/${trunk}: finalizing is a fast-forward`}>✓</span>;
  if (!answer) return <span className="muted" title={`Checking whether it merges into origin/${trunk}…`}>…</span>;
  if ("Err" in answer) return <span className="muted" title={`Could not tell: ${answer.Err}`}>?</span>;
  if (answer.Ok.clean) return <span title={`Merges into origin/${trunk} without conflicts`}>✓</span>;
  const n = answer.Ok.conflicts.length;
  return (
    <span className="warn" title={`Conflicts with origin/${trunk} in:\n${answer.Ok.conflicts.join("\n")}`}>
      {plural(n, "conflict", "conflicts")}
    </span>
  );
}

/** A branch of a project's board: in which repo, with that repo's board row and trunk. */
type ProjectRow = { repo: Repo; repoName: string; trunk: string | null; b: BoardBranch };

/** The project's branches by name: one group per name, its repos newest first; groups newest first. */
function byBranchName(boards: RepoBoard[], repoOf: (id: string) => Repo | null): { name: string; rows: ProjectRow[] }[] {
  const byName = new Map<string, ProjectRow[]>();
  for (const rb of boards) {
    const repo = repoOf(rb.id);
    if (!rb.board || !repo) continue;
    for (const b of rb.board.branches) {
      byName.set(b.name, [...(byName.get(b.name) ?? []), { repo, repoName: rb.name, trunk: rb.board.trunk, b }]);
    }
  }
  return [...byName]
    .map(([name, rows]) => ({ name, rows: rows.sort((a, b) => b.b.date - a.b.date) }))
    .sort((a, b) => b.rows[0].b.date - a.rows[0].b.date);
}

/**
 * A project's branch board: one table with a Repo column. A branch name found in several of the
 * repos is named once, its repos under it. Operations stay in each repo's own Stats.
 */
function ProjectBoard({
  boards,
  repoOf,
  onJump,
}: {
  boards: RepoBoard[];
  repoOf: (id: string) => Repo | null;
  onJump: (repo: Repo, oid: string, name: string) => void;
}) {
  const [showIn, setShowIn] = useState(false);
  const groups = byBranchName(boards, repoOf);
  const open = groups.filter((g) => g.rows.some((r) => r.b.ahead > 0));
  const contained = groups.filter((g) => g.rows.every((r) => r.b.ahead === 0));
  const shared = groups.filter((g) => g.rows.length > 1).length;
  const read = boards.filter((b) => b.board);
  const days = read[0]?.board?.days ?? 0;
  const quiet = read.reduce((sum, b) => sum + (b.board?.quiet ?? 0), 0);
  return (
    <div className="stats-section">
      <p className="stats-lead">
        {plural(open.length, "branch has", "branches have")} commits their repo's trunk does not, across {plural(read.length, "repo", "repos")}
        {shared > 0 && <>; {plural(shared, "name is", "names are")} in more than one repo, each named once</>}.
        {days > 0 && <> Branches with no commit in {lastText(days)} ({count(quiet)}) are left out.</>} A row shows the branch in its repo's log; finalize
        and rebase are in each repo's own Stats.
      </p>
      {groups.length === 0 ? (
        <div className="placeholder">{days > 0 ? `No origin branch has a commit in ${lastText(days)}.` : "No branch besides the trunks."}</div>
      ) : (
        <table className="stats-table board project-board">
          <thead>
            <tr>
              <th>Branch</th>
              <th>Repo</th>
              <th>Last commit</th>
              <th className="num" title="Commits the repo's trunk does not have">
                Ahead
              </th>
              <th className="num" title="Commits of the repo's trunk the branch does not have; ✓ means it contains the trunk's tip">
                Behind trunk
              </th>
              <th className="num" title="The time: lines of the branch's own commits">
                Time
              </th>
            </tr>
          </thead>
          <tbody>
            {open.map((g) => (
              <ProjectGroup key={g.name} name={g.name} rows={g.rows} onJump={onJump} />
            ))}
          </tbody>
          {contained.length > 0 && (
            <tbody>
              <tr className="group-row">
                <td colSpan={6}>
                  <button className="link" aria-expanded={showIn} onClick={() => setShowIn((s) => !s)}>
                    {showIn ? "▾" : "▸"} Already in their trunk ({contained.length})
                  </button>
                </td>
              </tr>
              {showIn && contained.map((g) => <ProjectGroup key={g.name} name={g.name} rows={g.rows} onJump={onJump} />)}
            </tbody>
          )}
        </table>
      )}
    </div>
  );
}

function ProjectGroup({ name, rows, onJump }: { name: string; rows: ProjectRow[]; onJump: (repo: Repo, oid: string, name: string) => void }) {
  return (
    <>
      {rows.map((r, i) => (
        <tr
          key={r.repo.id}
          className={i === 0 ? "clickable" : "clickable same-branch"}
          onClick={() => onJump(r.repo, r.b.tip, refName(r.b))}
          title={`Show ${refName(r.b)} in ${r.repoName}'s log`}
        >
          {i === 0 && (
            <td className="branch-name" rowSpan={rows.length}>
              {name}
              {rows.length > 1 && <div className="muted">in {rows.length} repos</div>}
            </td>
          )}
          <td className="repo-cell">
            {r.repoName}
            <UnpushedTag b={r.b} />
          </td>
          <td className="last">
            <span className={r.b.me ? "me" : undefined} title={r.b.email}>
              {r.b.author}
            </span>
            <span className="muted" title={dateTitle(r.b)}>
              {" "}
              · {ago(r.b.date)}
            </span>
            <div className="subject">{r.b.subject}</div>
          </td>
          <td className="num">{count(r.b.ahead)}</td>
          <td className="num" title={r.trunk ? `Behind origin/${r.trunk}` : undefined}>
            {r.b.behind === 0 ? "✓" : count(r.b.behind)}
          </td>
          <td className="num">{r.b.timed > 0 ? hours(r.b.hours) : "—"}</td>
        </tr>
      ))}
    </>
  );
}

// ---------------------------------------------------------------------------------------------
// Activity

function Activity({
  s,
  project,
  showTip,
  onShowAuthor,
}: {
  s: StatsSummary;
  project: boolean;
  showTip: ShowTip;
  onShowAuthor: ((name: string) => void) | null;
}) {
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
  const repoNames = s.repos.map((r) => r.name);
  return (
    <div className="stats-section">
      <p className="stats-lead">
        {plural(s.commits, "commit", "commits")} by {plural(authors, "author", "authors")} on {where(s, project)} {periodText(s)}, merges left out
        {s.unit !== "day" && <>, by {s.unit}</>}.
        {s.copies > 0 && <> {plural(s.copies, "rebased or cherry-picked copy", "rebased or cherry-picked copies")} counted once.</>}
        {project && <> One row per person across the repos, by the name each repo's .mailmap gives.</>}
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
            <AuthorRow
              key={a.name + a.email}
              a={a}
              unit={s.unit}
              dates={dates}
              max={maxCell}
              showTip={showTip}
              onShowAuthor={onShowAuthor}
              repoNames={project ? repoNames : undefined}
            />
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
          <span className="muted"> · {onShowAuthor ? "click a name to filter the log to it" : "hover a name for its commits per repo"}</span>
        </div>
      )}
    </div>
  );
}

/** "origin's branches", or for a project "origin's branches of 4 repos". */
function where(s: StatsSummary, project: boolean): string {
  return project ? `${s.source} of ${plural(s.repos.length, "repo", "repos")}` : s.source;
}

/** "back 120, front-new 40": a person's share per repo, the repos with none left out. */
function perRepo(values: number[], names: string[], format: (n: number) => string): string {
  return values
    .map((v, i) => [names[i], v] as const)
    .filter(([, v]) => v > 0)
    .map(([n, v]) => `${n} ${format(v)}`)
    .join(", ");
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
  repoNames,
}: {
  a: AuthorStats;
  label?: string;
  unit: StatsUnit;
  dates: Date[];
  max: number;
  showTip: ShowTip;
  onShowAuthor?: ((name: string) => void) | null;
  /** A project's repos: the name's tooltip splits the commits by repo. */
  repoNames?: string[];
}) {
  const name = label ?? a.name;
  return (
    <>
      {label ? (
        <div className="hm-name muted" title="Authors past the first 100 by commits, summed">
          {name}
        </div>
      ) : onShowAuthor ? (
        <button className={a.me ? "hm-name link me" : "hm-name link"} title={`${a.email}\nShow ${a.name}'s commits in the log`} onClick={() => onShowAuthor(a.name)}>
          {a.name}
        </button>
      ) : (
        <div className={a.me ? "hm-name me" : "hm-name"} title={`${a.email}\n${perRepo(a.repoCommits, repoNames ?? [], count)}`}>
          {a.name}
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
  boards,
  project,
  repoOf,
  onJump,
  onShowAuthor,
}: {
  s: StatsSummary;
  boards: RepoBoard[];
  project: boolean;
  repoOf: (id: string) => Repo | null;
  onJump: (repo: Repo, oid: string, name: string) => void;
  onShowAuthor: ((name: string) => void) | null;
}) {
  const authors = [...s.authors].sort((a, b) => b.hours - a.hours || b.commits - a.commits);
  const spans = s.timeBuckets.map(parseDay);
  const first = parseDay(s.firstDay);
  const totals = spans.map((_, i) => [...s.authors, ...(s.others ? [s.others] : [])].reduce((sum, a) => sum + a.perTime[i], 0));
  const repoNames = s.repos.map((r) => r.name);
  // Each branch with own commits, in its repo; a project lists the repo beside it.
  const branches = boards
    .flatMap((rb) => {
      const repo = repoOf(rb.id);
      return rb.board && repo ? rb.board.branches.filter((b) => b.own > 0).map((b) => ({ repo, repoName: rb.name, b })) : [];
    })
    .sort((x, y) => y.b.hours - x.b.hours || y.b.date - x.b.date);
  const board = boards.find((b) => b.board)?.board ?? null;
  const days = board?.days ?? 0;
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
        {hours(s.hours)} in the <code>time:</code> lines of {count(s.timed)} of {plural(s.commits, "commit", "commits")} on {where(s, project)}{" "}
        {periodText(s)}, by {by}. A day counts as 8 h.
        {s.unreadTimes > 0 && (
          <span
            className="warn"
            title={s.timeExamples
              .map((e) => `${project ? `${repoNames[e.repo]} ` : ""}${e.oid.slice(0, 8)} ${e.author}: time: ${e.value}`)
              .join("\n")}
          >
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
                  {onShowAuthor ? (
                    <button className={a.me ? "link me" : "link"} title={`${a.email}\nShow ${a.name}'s commits in the log`} onClick={() => onShowAuthor(a.name)}>
                      {a.name}
                    </button>
                  ) : (
                    <span className={a.me ? "me" : undefined} title={a.email}>
                      {a.name}
                    </span>
                  )}
                </td>
                {a.perTime.map((h, i) => (
                  <td key={i} className="num">
                    {h > 0 ? hours(h) : ""}
                  </td>
                ))}
                <td className="num strong" title={project && a.hours > 0 ? perRepo(a.repoHours, repoNames, hours) : undefined}>
                  {a.hours > 0 ? hours(a.hours) : "—"}
                </td>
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

      {project && s.commits > 0 && (
        <>
          <h3 className="stats-h">By repo</h3>
          <table className="stats-table time">
            <thead>
              <tr>
                <th>Repo</th>
                {spans.map((d, i) => (
                  <th key={s.timeBuckets[i]} className="num">
                    {spanLabel(d, i)}
                  </th>
                ))}
                <th className="num">Total</th>
                <th className="num" title="Commits with a time: line, of all its commits">
                  With time:
                </th>
              </tr>
            </thead>
            <tbody>
              {[...s.repos]
                .filter((r) => !r.error)
                .sort((a, b) => b.hours - a.hours || b.commits - a.commits)
                .map((r) => (
                  <tr key={r.id}>
                    <td>{r.name}</td>
                    {r.perTime.map((h, i) => (
                      <td key={i} className="num">
                        {h > 0 ? hours(h) : ""}
                      </td>
                    ))}
                    <td className="num strong">{r.hours > 0 ? hours(r.hours) : "—"}</td>
                    <td className="num muted">
                      {count(r.timed)} of {count(r.commits)}
                    </td>
                  </tr>
                ))}
            </tbody>
          </table>
        </>
      )}

      <h3 className="stats-h">By branch</h3>
      <p className="stats-lead">
        The <code>time:</code> lines of each branch's own commits (the ones {project ? "its repo's trunk" : `origin/${board?.trunk ?? "dev"}`} does not have),{" "}
        {days > 0 ? `for branches with a commit in ${lastText(days)}.` : "for every branch."}
      </p>
      {branches.length === 0 ? (
        <div className="placeholder">No open branch.</div>
      ) : (
        <table className="stats-table">
          <thead>
            <tr>
              <th>Branch</th>
              {project && <th>Repo</th>}
              <th>Last commit by</th>
              <th className="num">Time</th>
              <th className="num">With time:</th>
            </tr>
          </thead>
          <tbody>
            {branches.map(({ repo, repoName, b }) => (
              <tr
                key={`${repo.id}|${b.name}`}
                className="clickable"
                onClick={() => onJump(repo, b.tip, refName(b))}
                title={`Show ${refName(b)} in ${project ? `${repoName}'s` : "the"} log`}
              >
                <td className="branch-name">{b.name}</td>
                {project && <td className="repo-cell">{repoName}</td>}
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

function Hotspots({
  s,
  project,
  repoOf,
  showTip,
  onShowPath,
}: {
  s: StatsSummary;
  project: boolean;
  repoOf: (id: string) => Repo | null;
  showTip: ShowTip;
  onShowPath: (repo: Repo, path: string) => void;
}) {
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
        {count(added)} lines added and {count(removed)} removed by {plural(s.commits, "commit", "commits")} on {where(s, project)} {periodText(s)}. Binary files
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
        <span className="muted">
          by the commits that changed them{kind === "folders" ? " (two levels deep)" : ""}; click one to filter {project ? "its repo's" : "the"} log to it
        </span>
      </div>
      {spots.length === 0 ? (
        <div className="placeholder">Nothing changed {periodText(s)}.</div>
      ) : (
        <table className="stats-table hot">
          <thead>
            <tr>
              <th>{kind === "files" ? "File" : "Folder"}</th>
              {project && <th>Repo</th>}
              <th className="num">Commits</th>
              <th className="num">Added</th>
              <th className="num">Removed</th>
              <th className="num">Authors</th>
            </tr>
          </thead>
          <tbody>
            {spots.map((h) => {
              const totals = s.repos[h.repo];
              const repo = totals ? repoOf(totals.id) : null;
              return (
                <tr
                  key={`${h.repo}|${h.path}`}
                  className={repo ? "clickable" : undefined}
                  onClick={() => repo && onShowPath(repo, h.path)}
                  title={`Show the commits that changed ${displayPath(h.path)}${project && totals ? ` in ${totals.name}` : ""}`}
                >
                  <td className="path">{displayPath(h.path)}</td>
                  {project && <td className="repo-cell">{totals?.name}</td>}
                  <td className="num bar-cell">
                    <span className="inline-bar" style={{ width: barWidth(h.commits / maxCommits) }} />
                    <span>{count(h.commits)}</span>
                  </td>
                  <td className="num">{h.added > 0 ? `+${count(h.added)}` : "0"}</td>
                  <td className="num">{h.removed > 0 ? `−${count(h.removed)}` : "0"}</td>
                  <td className="num">{count(h.authors)}</td>
                </tr>
              );
            })}
          </tbody>
        </table>
      )}
    </div>
  );
}
