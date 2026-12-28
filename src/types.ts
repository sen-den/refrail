// Shapes returned by the Rust commands in src-tauri/src/lib.rs.

export type GitInfo = {
  version: string;
  major: number;
  minor: number;
  replay_supported: boolean;
};

export type Worktree = {
  path: string;
  name: string;
  main: boolean;
  /** Checked-out branch, or null when HEAD is detached. */
  branch: string | null;
  head: string | null;
  /** null until `git status` has run (or when it could not). */
  dirty: boolean | null;
  /** The entries `git status` lists (an untracked folder counts once); null with `dirty`. */
  changes: number | null;
  locked: boolean;
  prunable: boolean;
  /** Outside every root folder (found through `git worktree list`). */
  external: boolean;
};

export type Repo = {
  /** The shared git directory; repo-changed events name repos by it. */
  id: string;
  name: string;
  path: string;
  bare: boolean;
  submoduleOf: string | null;
  worktrees: Worktree[];
  error: string | null;
};

/** A named group of repos picked by hand (projects::Project): folded together in the rail, counted together in Stats. */
export type Project = {
  name: string;
  /** Repo ids, in the order they were added. */
  repos: string[];
};

export type Discovery = {
  roots: string[];
  repos: Repo[];
  /** Ids of the repos hidden from the rail. */
  hidden: string[];
  /** Every saved project, also with repos this scan did not find. */
  projects: Project[];
  elapsedMs: number;
  watchErrors: [string, string][];
};

/** What the log toolbar narrows the history to (graph::LogFilter). */
export type LogFilter = {
  /** Full ref names or "HEAD"; empty means every ref. */
  branches: string[];
  paths: string[];
  /** Author names as the log shows them. */
  users: string[];
  since: string | null;
  until: string | null;
  text: string | null;
  regex: boolean;
  matchCase: boolean;
  /** Where the text is looked for: commit messages, or the code (git log -S, -G). */
  search: SearchIn;
  collapseLinear: boolean;
  /** Full ref names left out of the log ("Hide branch"). */
  hidden: string[];
  /** Commits whose linear runs are collapsed (a click on a branch's edge). */
  collapseRuns: string[];
  /** Gaps opened again in a collapsed view: the commits at the ends of a clicked dotted edge. */
  expanded: [string, string][];
  /** Date order (git log --date-order) instead of IntelliSort (--topo-order). */
  dateOrder: boolean;
  /** Each merge's first parent only (git log --first-parent). */
  firstParent: boolean;
  /** Merge commits left out, their neighbors joined by dotted edges. */
  noMerges: boolean;
};

/** Messages (--grep), text added or removed (-S), or changed lines matching (-G). */
export type SearchIn = "message" | "added" | "changed";

/** How far a search of the code has got (the graph-search event). */
export type SearchProgress = { path: string; text: string; search: SearchIn; found: number };

export const NO_FILTER: LogFilter = {
  branches: [],
  paths: [],
  users: [],
  since: null,
  until: null,
  text: null,
  regex: false,
  matchCase: false,
  search: "message",
  collapseLinear: false,
  hidden: [],
  collapseRuns: [],
  expanded: [],
  dateOrder: false,
  firstParent: false,
  noMerges: false,
};

export type GraphSummary = {
  /** Names this view in graph_rows, graph_find and graph_authors. */
  key: string;
  rows: number;
  heads: number;
  headRow: number | null;
  logMs: number;
  layoutMs: number;
  longEdgeMin: number;
  longEdgeVisible: number;
};

export type RefKind = "head" | "local" | "remote" | "tag" | "other";

export type RefLabel = {
  name: string;
  kind: RefKind;
  current: boolean;
};

export type Line = {
  from: number;
  to: number;
  up: boolean;
  color: number;
  dotted?: boolean;
  /** A dotted edge's two rows, to open just this gap. */
  gap?: [number, number];
};

/** A dotted edge's commits, and which collapsed runs lie on it (graph_gap). */
export type Gap = { up: string; down: string; runs: string[] };
export type Arrow = { lane: number; up: boolean; color: number; target: number | null };

export type GraphRow = {
  row: number;
  oid: string;
  subject: string;
  author: string;
  email: string;
  time: number;
  parents: number;
  refs: RefLabel[];
  inHead: boolean;
  isHead: boolean;
  /** Arrived on origin since the repo was last opened. */
  unseen?: boolean;
  lane: number;
  color: number;
  width: number;
  lines: Line[];
  arrows: Arrow[];
};

export type Author = { name: string; email: string; commits: number };

/** Commits as one patch (commit::PatchText), oldest first. */
export type PatchText = { text: string; commits: number; merges: number; cut: boolean };

/** A row's first parent and nearest child in a view (`graph_neighbors`). */
export type Neighbors = { parent: number | null; parentHidden: boolean; child: number | null };

export type BranchRef = {
  full: string;
  name: string;
  kind: RefKind;
  oid: string;
  current: boolean;
  upstream: string | null;
  worktree: string | null;
  /** When its commit (or tag) was made, seconds since the epoch. */
  date: number;
  /** Who wrote its commit, lower case. */
  authorEmail: string;
  /** Commits of a local master, main or dev that origin's lacks; 0 for any other ref. */
  unpushed: number;
};

export type Refs = {
  head: string | null;
  headBranch: string | null;
  refs: BranchRef[];
};

export type Identity = { names: string[]; emails: string[] };

export type CommitDetails = {
  oid: string;
  parents: string[];
  author: string;
  email: string;
  authorTime: number;
  committer: string;
  committerEmail: string;
  commitTime: number;
  message: string;
};

export type FileChange = {
  path: string;
  oldPath: string | null;
  /** "?": untracked, in a worktree's Changes. */
  status: "A" | "M" | "D" | "R" | "C" | "T" | "?";
  /** What the file is now, in a diff tab's list: its blob id, or a worktree file's size and time. */
  version?: string;
};

/** Lines added and removed per path, `[added, removed]`; null for a binary file. */
export type FileLines = Record<string, [number, number] | null>;

/** Lines the selected commits add and remove, counted as their Diff tab shows them. */
export type LineCounts = {
  files: FileLines;
  /** Not one chain of commits: each commit's own changes, added up. */
  summed: boolean;
};

/** A commit of a file's history (history::HistoryEntry), with the path the file had in it. */
export type HistoryEntry = {
  oid: string;
  author: string;
  email: string;
  /** Author time in seconds. */
  time: number;
  subject: string;
  path: string;
  /** The path before this commit renamed or copied the file. */
  oldPath: string | null;
  /** A, M, D, R, C or T; empty for a merge git shows without a diff. */
  status: string;
};

/** The commits that changed a file, newest first (history::FileHistory). */
export type FileHistory = { entries: HistoryEntry[]; more: boolean };

/** A commit that changed some lines, with only that part of its diff (history::LineEntry). */
export type LineEntry = HistoryEntry & { diff: FileDiff };

/** The commits that changed some lines, newest first (history::LineHistory). */
export type LineHistory = { entries: LineEntry[]; more: boolean };


/** What a Diff tab compares (diff::DiffSpec). Commits are newest first. */
export type DiffSpec =
  | { kind: "commits"; oids: string[] }
  /** `base...head`: the head's changes since it left the base. */
  | { kind: "compare"; base: string; head: string }
  /** `from to`: every difference between the two trees. */
  | { kind: "between"; from: string; to: string }
  /** A worktree's uncommitted changes against its HEAD, untracked files included. */
  | { kind: "worktree"; path: string };

/** Whether a branch merges into the trunk without conflicts (merge::MergeCheck). */
export type MergeCheck = { clean: boolean; conflicts: string[] };
/** One branch's answer from `merge_checks`: serde's form of a Rust Result. */
export type MergeAnswer = { Ok: MergeCheck } | { Err: string };

/** A pull request's review comment (github::ReviewComment); the body is shown as plain text. */
export type ReviewComment = { author: string | null; body: string; created: number; url: string };
/** A review thread (github::ReviewThread), on the base's lines ("left") or the head's ("right"); `line` is null once outdated. */
export type ReviewThread = {
  path: string;
  side: "left" | "right";
  line: number | null;
  startLine: number | null;
  originalLine: number | null;
  originalStartLine: number | null;
  resolved: boolean;
  outdated: boolean;
  comments: ReviewComment[];
  total: number;
};
/** A compare tab's pull request and its review threads (`github_review_threads`). */
export type ReviewAnswer = { number: number; title: string; url: string; headOid: string; atHead: boolean; threads: ReviewThread[] };

/** How a worktree stands (worktree::WorktreeStatus), asked every 2 s while its Changes tab shows. */
export type WorktreeStatus = {
  /** Changes with anything the tab shows. */
  fingerprint: string;
  files: number;
  branch: string | null;
  head: string | null;
  /** origin's trunk (dev, main or master), and HEAD's distance from it. */
  trunk: string | null;
  ahead: number | null;
  behind: number | null;
  /** The newest modified time of the listed files, ms since the epoch. */
  newest: number | null;
};

export type DiffLine = {
  /** " " context, "+" added, "-" removed, "\\" no newline at end of file. */
  kind: " " | "+" | "-" | "\\";
  old: number | null;
  new: number | null;
  text: string;
};

export type Hunk = { header: string; lines: DiffLine[] };

export type Patch = {
  oldPath: string | null;
  newPath: string | null;
  notes: string[];
  binary: boolean;
  hunks: Hunk[];
};

export type DiffSection = { oid: string | null; subject: string | null; patches: Patch[] };

/** How the viewer reads a file's diff (diff::Options). */
export type DiffOptions = { whole: boolean; whitespace: Whitespace };
export type Whitespace = "keep" | "ignore" | "ignoreLines";

export type FileDiff = { sections: DiffSection[]; combined: boolean; truncated: boolean };

/** A commit that wrote lines of a blamed file (blame::BlameCommit). */
export type BlameCommit = {
  oid: string;
  author: string;
  email: string;
  /** Author time in seconds. */
  time: number | null;
  summary: string;
  /** The file's path in that commit. */
  path: string;
};

/** A file's lines by commit (blame::FileBlame): runs of [first line, lines, commit index]. */
export type FileBlame = { commits: BlameCommit[]; runs: [number, number, number][] };

/**
 * An entry of a revision's tree (files::TreeEntry): a file, an executable, a symlink or a submodule;
 * or, beside the checked-out revision, one git ignores (`ignored`, set here): a file, or a folder
 * ignored whole ("dir") whose entries are read when it is opened.
 */
export type TreeEntry = { path: string; kind: "file" | "exec" | "link" | "module" | "dir"; size: number | null; ignored?: boolean };

/** What git ignores in a checkout, or in one ignored folder (ignored::Ignored). */
export type IgnoredFiles = { entries: TreeEntry[]; cut: boolean };

/** A revision's files, for the Files tab (files::RepoTree). */
export type RepoTree = { commit: string; tree: string; entries: TreeEntry[]; cut: boolean };

/** A file's text at a commit (files::FileText): `leftOut` bytes past the part shown, `longLines` cut to 10,000 characters. */
export type FileText = { size: number; binary: boolean; encoding: string; lines: string[]; leftOut: number; longLines: number; database: boolean };

/** A SQLite database the Files tab opened (dbview::DbInfo): `id` is null while the viewer is to ask first. */
export type DbTable = { name: string; kind: "table" | "view"; sql: string; columns: string[] };
export type DbInfo = { id: number | null; size: number; mode: "copy" | "file"; wal: boolean; tables: DbTable[]; ms: number };
/** A value as SQLite holds it (dbview::DbValue); a big integer comes as its digits. */
export type DbValue =
  | { t: "null" }
  | { t: "int"; v: number | string }
  | { t: "real"; v: number }
  | { t: "text"; v: string; cut: boolean }
  | { t: "blob"; size: number; head: string };
export type DbRows = { columns: string[]; rows: DbValue[][]; more: boolean; ms: number };

/** Where a line's last change started from (blame::Previous): the commit before it, the path there and the line. */
export type BlamePrevious = { commit: string; path: string; line: number };

/** Both sides of a diff section, blamed (blame::SideBlame). */
export type SideBlame = { left: FileBlame | null; right: FileBlame | null };

/** A diff section as blame asks for it (blame::SectionFile). */
export type SectionFile = { oid: string | null; oldPath: string | null; newPath: string | null };

/** What moved on origin since the repo was last opened (unread::Unread). */
export type Unread = {
  commits: number;
  created: string[];
  deleted: string[];
  forced: string[];
  /** When the repo was last opened, ms since the epoch. */
  since: number;
};

export type FetchState = {
  running: boolean;
  lastOk: number | null;
  lastTry: number | null;
  error: string | null;
  /** The last fetch failed to sign in: background fetch skips the repo until a fetch by hand. */
  authFailed: boolean;
  noOrigin: boolean;
};

/** Which moves on origin a repo notifies about. */
export type Notify = "rules" | "everything" | "off";

export type RepoStatus = {
  id: string;
  notify: Notify;
  /** Out of the rail, the background fetch, the notifications and the tray's count. */
  hidden: boolean;
  unread: Unread | null;
  unreadError: string | null;
  fetch: FetchState;
};

export type Round = { started: number; ms: number; fetched: number; failed: number; paused: number; manual: boolean };

export type ScheduleInfo = {
  everyMinutes: number | null;
  nextAt: number | null;
  running: boolean;
  lastRound: Round | null;
};

export type ConsoleEntry = {
  id: number;
  time: number;
  kind: "command" | "notice" | "info" | "request";
  repo: string | null;
  text: string;
  ok: boolean;
  ms: number | null;
  output: string;
};

/** An operation the user asked for (ops::Request). Branch names are short, refs full. */
export type OpRequest =
  | { kind: "finalize"; branch: string; ignoreCi?: boolean }
  | { kind: "rebase"; branch: string }
  | { kind: "rebaseOrigin"; branch: string; asAuthors: boolean }
  | { kind: "push"; branch: string }
  | { kind: "sync" }
  | { kind: "delete"; refs: string[] }
  | { kind: "cleanup"; selected: string[] | null }
  | { kind: "create"; tag: boolean; name: string; at: string; push: boolean }
  | { kind: "cherryPick"; commits: string[]; onto: string; push: boolean };

export type OpStep = { label: string; command: string; check: boolean };

export type OpChoice = { full: string; label: string; detail: string; checked: boolean; disabled: string | null };

export type OpFollowUp = { label: string; request: OpRequest };

/** What an operation will do, or why it cannot (ops::Plan). */
export type OpPlan = {
  id: number;
  title: string;
  verb: string;
  facts: string[];
  warnings: string[];
  blocked: { reason: string; message: string | null; handoff: boolean; workdir: string | null } | null;
  steps: OpStep[];
  destructive: boolean;
  choices: OpChoice[];
  followUp: OpFollowUp | null;
  /** Pages to look at first: finalize links the tip's unfinished checks and its commit. */
  links: OpLink[];
  /** A phrase to type before it runs (rebase as its authors). */
  confirm: string | null;
  /** Text to copy once it ran: the note for the authors of a branch rebased as them. */
  note: string | null;
  /** Finalize blocked behind the trunk: the rebases it offers; `others` is whose commits are not yours. */
  rebase: { branch: string; trunk: string; others: string | null } | null;
};

/** A page an operation points at; `ci` is a check's state, for its mark. */
export type OpLink = { label: string; url: string; ci: CiState | null; log: LogRef | null };

export type OpStepEvent = { plan: number; index: number; state: "running" | "ok" | "failed"; output: string; ms: number | null };

export type OpResult = { ok: boolean; message: string; followUp: OpFollowUp | null };

/** How the stats group a period's days (stats::Unit); weeks start on Monday. */
export type StatsUnit = "day" | "week" | "month" | "year";

/** Commits per author over time, `time:` totals and hotspots of a period (stats::Summary). */
export type StatsSummary = {
  /** The period's length in days; for all time, from the first commit's day to today. */
  days: number;
  /** The period is all time. */
  all: boolean;
  /** The period's first day, YYYY-MM-DD. */
  firstDay: string;
  /** How the charts group the days, and the first day of each group (YYYY-MM-DD). */
  unit: StatsUnit;
  buckets: string[];
  /** How the time: table groups them: by week, month or year. */
  timeUnit: StatsUnit;
  timeBuckets: string[];
  /** "origin's branches" or "local branches". */
  source: string;
  /** Per repo read, in the order asked: one for a repo's own stats. */
  repos: RepoTotals[];
  commits: number;
  /** Rebased or cherry-picked copies counted once. */
  copies: number;
  /** Commits read from git now; the rest came from the cache. */
  scanned: number;
  /** By commits: the first 100, plus you and anyone with time: lines. */
  authors: AuthorStats[];
  /** The authors not listed, summed as one row with no name, and how many they are. */
  others: AuthorStats | null;
  otherAuthors: number;
  /** Lines added and removed per group of `buckets`. */
  added: number[];
  removed: number[];
  files: Hotspot[];
  folders: Hotspot[];
  hours: number;
  timed: number;
  unreadTimes: number;
  /** `repo` indexes `repos`. */
  timeExamples: { repo: number; oid: string; author: string; value: string }[];
  cacheError: string | null;
  elapsedMs: number;
};

export type AuthorStats = {
  name: string;
  email: string;
  me: boolean;
  commits: number;
  /** One per entry of StatsSummary.buckets. */
  perBucket: number[];
  hours: number;
  /** One per entry of StatsSummary.timeBuckets. */
  perTime: number[];
  timed: number;
  added: number;
  removed: number;
  /** Commits and hours per entry of StatsSummary.repos. */
  repoCommits: number[];
  repoHours: number[];
};

/** One repo's share of a period (stats::RepoTotals). */
export type RepoTotals = {
  id: string;
  name: string;
  commits: number;
  hours: number;
  timed: number;
  added: number;
  removed: number;
  /** One per entry of StatsSummary.timeBuckets. */
  perTime: number[];
  /** Why it could not be read; the others are counted all the same. */
  error: string | null;
};

/** `repo` indexes StatsSummary.repos. */
export type Hotspot = { repo: number; path: string; commits: number; added: number; removed: number; authors: number };

/** Insights from the code at the trunk's tip (code::CodeInsights): survival, ownership, growth. */
export type CodeInsights = {
  repos: CodeRepo[];
  /** Lines in the files read so far. */
  lines: number;
  authors: CodeOwner[];
  otherAuthors: number;
  otherLines: number;
  /** The fewest people holding over half of the lines. */
  busFactor: number;
  cohorts: { quarter: string; alive: number; written: number }[];
  folders: FolderOwners[];
  growth: { months: string[]; languages: GrowthSeries[]; folders: GrowthSeries[]; complete: boolean };
  staleDays: number;
  elapsedMs: number;
};

/** The code map (code::map::CodeMap): the trunk's tree, its lines alive by person and month, and the commits on it. */
export type CodeMap = {
  repos: CodeRepo[];
  /** Each repo's root among the nodes; null for a repo that could not be read. */
  roots: (number | null)[];
  /** By lines alive at the tip, then commits. */
  people: MapPerson[];
  /** The first day a line alive was written or a commit made, in days since 1970-01-01 (UTC); runs count from it. */
  firstDay: number;
  /** The day the map was made, in days since 1970-01-01 (UTC). */
  today: number;
  nodes: MapNode[];
  /** Oldest first. */
  commits: MapCommit[];
  elapsedMs: number;
};

export type MapPerson = { name: string; email: string; me: boolean; lines: number; commits: number };

export type MapNode = {
  /** The folder it is in; -1 for a repo's root. */
  parent: number;
  name: string;
  file: boolean;
  /** A file's lines at the tip. */
  lines: number;
  /** A file read so far: [person, day after firstDay, lines] triples of its lines alive; null for a folder or a file not read yet. */
  runs: number[] | null;
};

/** What a commit changed: files still at the tip, or the folder of one since deleted (docs left out). */
export type MapCommit = { time: number; person: number; nodes: number[] };

export type CodeRepo = {
  id: string;
  name: string;
  /** "origin/dev", or "HEAD" in a repo without origin. */
  trunk: string | null;
  tip: string | null;
  files: number;
  read: number;
  failed: number;
  months: number;
  monthsRead: number;
  /** The background reading is under way. */
  running: boolean;
  error: string | null;
};

export type CodeOwner = { name: string; email: string; me: boolean; lines: number; written: number; last: number | null };

export type FolderOwners = {
  /** Indexes CodeInsights.repos. */
  repo: number;
  path: string;
  lines: number;
  owners: { name: string; lines: number }[];
  busFactor: number;
  ownerLast: number | null;
  atRisk: boolean;
};

/** `folded`: the series past the biggest seven, summed ("4 more"). */
export type GrowthSeries = { name: string; values: number[]; folded: boolean };

/** What a phase 15 view's period covered (stats::PeriodInfo); buckets by week or month. */
export type PeriodInfo = {
  days: number;
  all: boolean;
  firstDay: string;
  unit: StatsUnit;
  buckets: string[];
  source: string;
  repos: { id: string; name: string; commits: number; error: string | null }[];
  commits: number;
  copies: number;
  scanned: number;
  cacheError: string | null;
  elapsedMs: number;
};

/** Patterns in the history (stats::patterns::Patterns). */
export type Patterns = {
  period: PeriodInfo;
  types: {
    kinds: { name: string; commits: number; perBucket: number[] }[];
    others: { name: string; count: number }[];
    scopes: { name: string; commits: number; feats: number; fixes: number; hours: number; timed: number }[];
    scoped: number;
    otherScopes: number;
  };
  coupling: { files: CouplingPair[]; folders: CouplingPair[]; maxFiles: number; broad: number; minShared: number };
  fixes: {
    windowDays: number;
    feats: number;
    fixes: number;
    featsFixed: number;
    quick: { fix: CommitRef; feat: CommitRef; overlap: number; files: string[] }[];
    quickCount: number;
    reverts: { revert: CommitRef; reverted: CommitRef | null; subject: string | null }[];
    revertCount: number;
    authors: { name: string; email: string; me: boolean; feats: number; fixed: number; fixes: number; reverted: number }[];
  };
  tests: {
    codeCommits: number;
    withTests: number;
    testsOnly: number;
    codeLines: number;
    testLines: number;
    perBucketCode: number[];
    perBucketWith: number[];
    authors: TestShare[];
    scopes: TestShare[];
    repos: TestShare[];
  };
  rhythm: {
    team: number[];
    teamOwn: number[];
    people: { name: string; email: string; me: boolean; commits: number; grid: number[]; gridOwn: number[] }[];
    zones: { minutes: number; commits: number }[];
  };
};

/** `byDay`: across repos, `shared` counts the days one person changed both. */
export type CouplingPair = {
  a: { repo: number; path: string; changes: number };
  b: { repo: number; path: string; changes: number };
  shared: number;
  byDay: boolean;
};

export type CommitRef = { repo: number; oid: string; subject: string; author: string; me: boolean; time: number };

export type TestShare = { name: string; email: string; me: boolean; codeCommits: number; withTests: number; codeLines: number; testLines: number };

/** Lines added and rewritten within three weeks (stats::churn::Churn). */
export type Churn = {
  period: PeriodInfo;
  windowDays: number;
  added: number;
  churned: number;
  byOthers: number;
  perBucketAdded: number[];
  perBucketChurned: number[];
  openFrom: string;
  authors: { name: string; email: string; me: boolean; added: number; churned: number; byOthers: number }[];
  folders: { repo: number; path: string; added: number; churned: number }[];
  linesScanned: number;
};

/** One repo's branch board in a repo's or a project's Stats (stats::board::RepoBoard). */
export type RepoBoard = { id: string; name: string; board: Board | null; error: string | null };

/** origin's branches with a commit in the period (stats::board::Board). */
export type Board = {
  days: number;
  trunk: string | null;
  trunkTip: string | null;
  trunkDate: number | null;
  branches: BoardBranch[];
  /** Branches with no commit in the period, not listed. */
  quiet: number;
  cacheError: string | null;
  elapsedMs: number;
};

export type BoardBranch = {
  /** Without `origin/`. */
  name: string;
  tip: string;
  /** A local branch with commits no origin branch has (no origin row of its name). */
  local: boolean;
  /** Commits of the local branch of this name that no origin branch has. */
  unpushed: number;
  author: string;
  email: string;
  me: boolean;
  /** When the tip was written (author date), milliseconds. */
  date: number;
  /** When it was committed, milliseconds: a rebase moves this, not `date`. */
  committed: number;
  subject: string;
  ahead: number;
  behind: number;
  /** `time:` hours of its own commits, how many of them have one, and how many were read. */
  hours: number;
  timed: number;
  own: number;
};

/** A commit's CI, rolled up as GitHub rolls it up (github::Ci). "waiting": nothing runs until
 * someone approves it (a Woodpecker pipeline pending approval). */
export type CiState = "success" | "failure" | "pending" | "waiting";
/** A check run or commit status; `id` is a check run's (a GitHub Actions job's), `since` a
 * commit status's time in seconds (how long one has waited). */
export type CiCheck = { name: string; state: CiState; url: string | null; id?: number; since?: number };

/** A check whose log to read: the commit, and the check as its CI lists it (cilog::LogRef). */
export type LogRef = { oid: string; check: CiCheck };

/** A step of a CI log: plain text, the failing ones first. */
export type LogSection = { title: string; state: string | null; failing: boolean; exitCode: number | null; lines: string[]; leftOut: number };

/** `waitsForApproval`: held until someone approves it in the CI (Woodpecker's "blocked"); `running` stays true. */
export type CiLog = { source: string; check: string; url: string | null; running: boolean; waitsForApproval: boolean; sections: LogSection[]; leftOut: number; server: TokenHost | null };

/** A Woodpecker server, by host (`ci.example.org`) and address. */
export type TokenHost = { host: string; base: string };

/** Why a log could not be read; `tokenFor` names a Woodpecker server that needs a token. */
export type LogError = { message: string; tokenFor: TokenHost | null };

/** What the CI popover knows about a check's log before reading it. */
export type LogSource = { kind: "actions" | "woodpecker" | null; host: string | null; base: string | null; token: boolean; refused: string | null };
export type Ci = { state: CiState; checks: CiCheck[]; total: number };

export type PullRequest = {
  number: number;
  title: string;
  url: string;
  draft: boolean;
  /** APPROVED, CHANGES_REQUESTED or REVIEW_REQUIRED. */
  review: string | null;
  head: string;
  headOid: string;
  base: string;
  author: string | null;
};

export type GithubStatus = {
  connected: boolean;
  /** "gh", "refrail", "GH_TOKEN" or "GITHUB_TOKEN". */
  source: string | null;
  login: string | null;
  error: string | null;
  /** A token is saved in refrail's keychain entry. */
  saved: boolean;
};

export type GithubRepo = { owner: string; name: string };

export type GithubBoard = { prs: PullRequest[]; ci: Record<string, Ci | null> };

/** Whether Claude Code can run here (claude::ClaudeStatus). */
export type ClaudeStatus = {
  installed: boolean;
  version: string | null;
  loggedIn: boolean;
  auth: string | null;
  error: string | null;
};

/** A headless Claude answer with what it cost (claude::Answered). */
export type Answered<T> = { value: T; costUsd: number | null; ms: number; model: string | null; at: number };

export type Digest = {
  headline: string;
  sections: { title: string; points: string[]; commits?: string[] }[];
  attention?: string[];
};

export type DigestState = { unseen: number; oids: string[]; digest: Answered<Digest> | null };

/** A Claude summary kept on its commits (claude::summary::Summary): of the new commits or of a pick. */
export type Summary = { id: number; kind: "new" | "picked"; anchor: string; oids: string[]; answer: Answered<Digest> };

/** Where a kept summary shows in a view of the Log (claude::summary::Mark). */
export type SummaryMark = {
  id: number;
  /** The row its AI mark sits on. */
  row: number;
  /** The rows of its commits the view shows, top first. */
  rows: number[];
  /** Its commits, shown or not. */
  count: number;
  kind: "new" | "picked";
  headline: string;
  at: number;
};

export type Risk = { severity: "high" | "medium" | "low"; title: string; detail: string; file?: string; line?: number };

export type ReviewState = {
  branch: string;
  trunk: string;
  trunkTip: string;
  tip: string;
  workdir: string;
  review: Answered<{ summary: string; risks: Risk[] }> | null;
  handoff: string | null;
};

/** A line `git grep` found at a revision (the Files tab's find in files). */
export type GrepLine = { path: string; line: number; text: string; skipped: number };
export type GrepAnswer = { lines: GrepLine[]; files: number; more: boolean; flavour: "perl" | "extended" };

// ---------------------------------------------------------------------------------------------
// The CI tab (phase 55): src-tauri/src/ci.rs and woodpecker.rs

/** Where a repo's pipelines are (ci::RepoCi). */
export type RepoCi = { provider: "woodpecker"; base: string; host: string; repo: number; name: string | null };

/** What the CI tab knows of a repo before asking its server (ci::CiInfo). */
export type CiInfo = {
  ci: RepoCi | null;
  label: string | null;
  /** detected: found in the commits' checks; set: by hand; off: turned off; none: nothing found. */
  how: "detected" | "set" | "off" | "none";
  token: boolean;
  github: string | null;
};

/** A pipeline as the list shows it (woodpecker::Run). Times are seconds since the epoch, 0 for not yet. */
export type CiRun = {
  number: number;
  event: string;
  status: string;
  branch: string;
  reference: string;
  deployTo: string;
  commit: string;
  subject: string;
  author: string;
  cron: string;
  reviewedBy: string;
  created: number;
  started: number;
  finished: number;
  errors: string[];
  variables: [string, string][];
};

export type CiStep = { id: number; pid: number; name: string; state: string; exitCode: number; error: string | null; started: boolean; began: number; ended: number };
export type CiWorkflow = { pid: number; name: string; state: string; error: string | null; began: number; ended: number; steps: CiStep[] };
export type CiRunDetail = { run: CiRun; workflows: CiWorkflow[]; url: string; live: boolean };
export type CiRunPage = { runs: CiRun[]; more: boolean };
export type CiCron = { id: number; name: string; branch: string; schedule: string; next: number; enabled: boolean };
export type CiFilter = { branch: string | null; event: string | null; status: string | null; page: number };

/** What the author can do to a repo's CI (ci::Action). */
export type CiAction =
  | { kind: "run"; branch: string; variables: { name: string; value: string }[] }
  | { kind: "restart"; number: number }
  | { kind: "cancel"; number: number }
  | { kind: "approve"; number: number }
  | { kind: "decline"; number: number }
  | { kind: "runCron"; id: number; name: string };

/** An action's confirmation, before anything is sent (ci::Preview). */
export type CiPreview = { title: string; verb: string; request: string; body: string | null; commit: string | null; commitSubject: string | null; notes: string[] };
export type CiOutcome = { message: string; number: number | null };

/** A deployment: where it went, which commit, by whom, when (deploy::Deployed). */
export type Deployed = { target: string; commit: string; number: number; author: string; when: number; status: string };
/** Where each deploy target is: its newest successful deployment, and those running (deploy::Environments). */
export type Environments = { deployed: Deployed[]; running: Deployed[]; history: string[] };
/** What the Log labels: the usual target, the known ones, and where each is (deploy::Labels). */
export type DeployLabels = { default: string | null; known: string[]; environments: Environments };
/** A target as the deploy dialog offers it (deploy::Target). */
export type DeployTarget = { name: string; inPipelines: boolean; inHistory: boolean; added: boolean; hidden: boolean; default: boolean };
/** A variable the deploy pipelines choose by, and its values (deploy::Choice). */
export type DeployChoice = { name: string; values: string[]; files: string[] };
export type DeployVariable = { name: string; value: string };
/** Everything the deploy dialog shows for a commit (deploy::Plan). */
export type DeployPlan = {
  commit: string;
  subject: string;
  targets: DeployTarget[];
  variables: DeployChoice[];
  remembered: Record<string, DeployVariable[]>;
  build: CiRun | null;
  environments: Environments;
  allowDeploy: boolean;
  files: string[];
};
export type DeployLine = { oid: string; subject: string; author: string };
/** How a target would move (deploy::Move). */
export type DeployMove = { kind: "same" | "forward" | "back" | "diverged" | "unknown"; ahead: number; behind: number; adds: DeployLine[]; drops: DeployLine[]; fetched: boolean };
/** A deploy as sent (deploy::Deploy). */
export type Deploy = { build: number; commit: string; target: string; variables: DeployVariable[]; task: string };
/** The author's deploy settings for a repo (deploy::Settings). */
export type DeploySettings = { default: string | null; hidden: string[]; added: string[]; values: Record<string, DeployVariable[]> };
