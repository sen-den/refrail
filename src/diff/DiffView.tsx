import { memo, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, type RefObject } from "react";
import { invoke } from "@tauri-apps/api/core";
import FileTree, { LineDelta, STATUS_TEXT, treeOrder } from "../FileTree";
import { detailDate, displayPath } from "../format";
import { isCopyPathKey, useCopied } from "../copyPath";
import type { BlameCommit, DiffLine, DiffOptions, DiffSpec, FileChange, FileDiff, FileLines, GithubRepo, Hunk, LineCounts, Repo, ReviewAnswer, ReviewThread, SideBlame, Whitespace, WorktreeStatus } from "../types";
import { ReviewList, ReviewMark, ThreadCard, placeThreads, type ReviewMarks } from "./review";
import { ago } from "../RepoRail";
import { setViewed, tabKey, viewedPaths } from "./viewed";
import { MAX_SECTIONS, blameLabel, blameModel, blameShade, sectionFiles, type BlameHover, type BlameModel } from "./blame";
import { BlameGrip } from "./blameWidth";
import { changeCount, changeRuns, hunkWords, sideBlocks } from "./blocks";
import SideBySide, { Marked, type NumberHandler, type SplitFind, type SplitHandle } from "./SideBySide";
import { countText, matcher, MAX_HITS, type FindQuery } from "../find";
import FindBar from "../FindBar";
import { hitPaint, type Paint } from "../paint";
import { hunkSyntax, langOf, wsPaint, type Lang } from "../syntax";
import { useCodePrefs } from "../codePrefs";
import Stripe, { MAX_MARKS, type StripeMark } from "../Stripe";
import LineMenu from "./LineMenu";
import PictureDiff, { isPicturePatch } from "./PictureDiff";
import { extendPick, picks, type LinePick } from "./links";
import { moveLabel, movedLines, type MoveEnd } from "./moved";
import { patchText } from "./patchText";
import { useCommands } from "../commands";
import type { Range } from "./words";

// A Diff tab: the files of the comparison as a tree on the left, the chosen file's diff on the
// right, unified or side by side as in PyCharm, with the changed words of each changed block
// marked, and on request who wrote each line. The viewer, its choice of the whole file or the
// changes, whitespace and blame are remembered.

export type DiffTab = {
  id: number;
  spec: DiffSpec;
  /** The file shown; null until the list arrives and picks one. */
  file: FileChange | null;
  /** The file to pick when the list arrives, rather than the first. */
  want?: string | null;
  /** What is compared, for the header: a commit, "3 commits", "origin/dev...feature". */
  label: string;
};

type Props = {
  repo: Repo;
  tab: DiffTab;
  onFile: (file: FileChange) => void;
  /** A blamed line's commit, selected in the Log. */
  onJump: (oid: string, name: string) => void;
  /** A blamed line's commit, opened as its own diff of the file. */
  onOpenCommit: (commit: BlameCommit) => void;
  /** A comparison turned into the other kind, or its sides swapped. */
  onSpec: (spec: DiffSpec) => void;
  /** The repo on GitHub, for links to lines. */
  github: GithubRepo | null;
  /** Opens the shown file's history up to the newest revision of the diff; none inside a History tab. */
  onHistory?: ((path: string, rev: string) => void) | null;
  /** Without the column of the diff's files: a History tab lists commits there instead. */
  hideFiles?: boolean;
  /** The diff to show, read already (a lines' history entry), instead of reading the file's. */
  given?: FileDiff | null;
  /** Lines picked on their numbers, opened as their own history at their side's commit. */
  onLineHistory?: ((path: string, rev: string, from: number, to: number) => void) | null;
  /** Bumped when the repo's refs move: a tab comparing branches by name reads its files again. */
  version?: number;
  /** Opens the shown file in the Files tab at the right side's revision and line. */
  onOpenFile?: ((path: string, rev: string, line: number) => void) | null;
};

/** The right side's line of a diff's first change: its first added line, else where its first hunk starts. */
function firstChange(diff: FileDiff | null): number {
  const hunks = diff?.sections[0]?.patches.flatMap((p) => p.hunks) ?? [];
  for (const h of hunks) for (const l of h.lines) if (l.kind === "+" && l.new !== null) return l.new;
  return hunks[0]?.lines.find((l) => l.new !== null)?.new ?? 1;
}

/** The revision a file's history is read up to from a diff: its newest commit, the right side, or a worktree's HEAD. */
function newestRev(spec: DiffSpec, status: WorktreeStatus | null): string | null {
  if (spec.kind === "commits") return spec.oids[0];
  if (spec.kind === "worktree") return status?.head ?? null;
  return spec.kind === "compare" ? spec.head : spec.to;
}

/** How often a worktree's Changes ask git how it stands, while they show. */
const POLL_MS = 2000;

/** Where a worktree stands: its branch, its distance from origin's trunk, its files and newest change. */
function LiveLabel({ status, error }: { status: WorktreeStatus | null; error: string | null }) {
  if (!status) return <div className="diff-label live-label">{error ?? "Reading the worktree…"}</div>;
  const where = status.branch ?? (status.head ? `detached at ${status.head.slice(0, 8)}` : "no commits yet");
  const distance =
    status.trunk && status.ahead !== null && status.behind !== null
      ? `${status.ahead} ahead, ${status.behind} behind origin/${status.trunk}`
      : null;
  const parts = [distance, status.newest ? `newest change ${ago(status.newest)}` : null].filter(Boolean);
  const said = [where, ...parts].join(" · ");
  return (
    <div className="diff-label live-label" title={error ?? `${said}\nKept up to date: git is asked every 2 seconds while this tab shows`}>
      <span className={error ? "live-dot stale" : "live-dot"} />
      <span className="live-branch">{where}</span>
      <span className="live-rest">{parts.join(" · ")}</span>
    </div>
  );
}

/** The card a blamed line shows on hover. */
function BlameTip({ model, hover }: { model: BlameModel; hover: BlameHover }) {
  const c = model.commits[hover.commit];
  if (!c) return null;
  const left = Math.max(8, Math.min(hover.x + 14, window.innerWidth - 540));
  const top = hover.y + 18 + 110 > window.innerHeight ? hover.y - 118 : hover.y + 18;
  return (
    <div className="stats-tip blame-tip" style={{ left, top }}>
      <b>{c.summary || "(no subject)"}</b>
      <span>
        <span className="hash">{c.oid.slice(0, 8)}</span> {c.author} &lt;{c.email}&gt;
      </span>
      <span>{c.time === null ? "No date" : detailDate(c.time)}</span>
      {model.own[hover.commit] === 1 && <span className="blame-own">One of the commits of this diff</span>}
      <span>Click: show it in the Log · Alt+click: its diff of {displayPath(c.path)}</span>
    </div>
  );
}

/** How blame reaches a hunk of the unified viewer. */
type HunkBlame = {
  model: BlameModel;
  section: number;
  onHover: (h: BlameHover | null) => void;
  onPick: (commit: number, alt: boolean) => void;
};

/** Lines drawn before "Show all"; a lockfile diff can have tens of thousands. */
const FIRST_LINES = 4000;

type Viewer = "unified" | "split";
const VIEWER_KEY = "diff.viewer";
const WHITESPACE_KEY = "diff.whitespace";
const BLAME_KEY = "diff.blame";
/** Per viewer: "1" to fold unchanged lines. The unified viewer folds them at first, the side-by-side one shows the whole file. */
const COLLAPSE_KEY = (v: Viewer) => `diff.collapse.${v}`;
const WHITESPACE: { value: Whitespace; label: string }[] = [
  { value: "keep", label: "Do not ignore" },
  { value: "ignore", label: "Ignore whitespace" },
  { value: "ignoreLines", label: "Ignore blank lines too" },
];

function readViewer(): Viewer {
  return localStorage.getItem(VIEWER_KEY) === "split" ? "split" : "unified";
}
function readCollapse(v: Viewer): boolean {
  const kept = localStorage.getItem(COLLAPSE_KEY(v));
  return kept === null ? v === "unified" : kept === "1";
}
function readWhitespace(): Whitespace {
  const kept = localStorage.getItem(WHITESPACE_KEY);
  return WHITESPACE.some((w) => w.value === kept) ? (kept as Whitespace) : "keep";
}

function Code({ line, words, hits, current, syntax, ws }: {
  line: DiffLine;
  words: Range[] | null;
  hits: Range[] | undefined;
  current: number;
  syntax: Paint[] | null | undefined;
  ws: boolean;
}) {
  return (
    <span className="code">
      <Marked text={line.text} words={words} extra={[syntax, ws ? wsPaint(line.text) : null, hitPaint(hits, current)]} />
    </span>
  );
}

const NO_QUERY: FindQuery = { query: "", matchCase: false, regex: false };

/**
 * A match of the find bar. In the unified viewer it is a line of a hunk (`key` is
 * `section:patch:hunk`); side by side, a line of a side (`key` is `side:section:line`).
 */
type DiffHit = { key: string; line: number; from: number; side?: "left" | "right"; s?: number; n?: number };

const KIND_CLASS: Record<DiffLine["kind"], string> = { " ": "ctx", "+": "add", "-": "del", "\\": "eof" };

/** The commit of each line of a hunk: removed lines from the left side, the rest from the right. */
function hunkOwners(hunk: Hunk, blame: HunkBlame): number[] {
  return hunk.lines.map((l) =>
    l.kind === "-" ? blame.model.at(blame.section, "left", l.old) : l.kind === "\\" ? -1 : blame.model.at(blame.section, "right", l.new),
  );
}

function BlameCell({ owners, i, blame }: { owners: number[]; i: number; blame: HunkBlame }) {
  const c = owners[i];
  if (c < 0)
    return (
      <span className="bl">
        <BlameGrip />
      </span>
    );
  const first = i === 0 || owners[i - 1] !== c;
  return (
    <span
      className={blame.model.own[c] ? "bl own" : "bl"}
      style={{ background: blameShade(blame.model.age[c]) }}
      onMouseMove={(e) => blame.onHover({ commit: c, x: e.clientX, y: e.clientY })}
      onMouseLeave={() => blame.onHover(null)}
      onClick={(e) => blame.onPick(c, e.altKey)}
    >
      {first ? blameLabel(blame.model.commits[c]) : ""}
      <BlameGrip />
    </span>
  );
}

/**
 * The hover card, with its own state: a pointer moving over the lines re-renders the card, never
 * the diff. The viewers reach it through `bind`.
 */
export function BlameTipHost({ model, bind }: { model: BlameModel; bind: RefObject<((h: BlameHover | null) => void) | null> }) {
  const [hover, setHover] = useState<BlameHover | null>(null);
  useEffect(() => {
    bind.current = setHover;
    return () => {
      bind.current = null;
    };
  }, [bind]);
  return hover ? <BlameTip model={model} hover={hover} /> : null;
}

type HunkProps = {
  hunk: Hunk;
  blame: HunkBlame | null;
  section: number;
  pick: LinePick | null;
  onNumber: NumberHandler;
  /** The section's moved lines, and a click on a moved run's tag. */
  moves: Map<string, MoveEnd> | null;
  onMove: (section: number, end: MoveEnd) => void;
  /** The pull request's review threads at their lines; with them each row has a gutter cell. */
  review: ReviewMarks | null;
  /** The matches of the find bar in this hunk, by line, and the current one. */
  hits: Map<number, Range[]> | null;
  current: { line: number; from: number } | null;
  /** The file's language when syntax colors are on, and whether spaces and tabs show. */
  lang: Lang | null;
  ws: boolean;
};

/** The places a unified row stands for: its old line, its new one, or both for context. */
function rowKeys(line: DiffLine): string[] {
  if (line.kind === "-") return [`left:${line.old}`];
  if (line.kind === "+") return [`right:${line.new}`];
  if (line.kind === " ") return [`left:${line.old}`, `right:${line.new}`];
  return [];
}

const HunkView = memo(function HunkView({ hunk, blame, section, pick, onNumber, moves, onMove, review, hits, current, lang, ws, id }: HunkProps & { id: string }) {
  const words = useMemo(() => hunkWords(hunk), [hunk]);
  const colors = useMemo(() => (lang ? hunkSyntax(hunk.lines, lang) : null), [hunk, lang]);
  // The first line of each change, for F7.
  const firsts = useMemo(() => new Set(changeRuns(hunk).map(([start]) => start)), [hunk]);
  const owners = useMemo(() => (blame ? hunkOwners(hunk, blame) : null), [hunk, blame]);
  return (
    <div className="dhunk" data-hunk={id}>
      <div className="dhunk-head">{hunk.header}</div>
      {hunk.lines.map((line, i) => {
        const at = line.kind === "-" ? `left:${line.old}` : line.kind === "+" ? `right:${line.new}` : null;
        const end = at && moves ? moves.get(at) : undefined;
        const picked = picks(pick, section, "left", line.kind === "+" ? null : line.old) || picks(pick, section, "right", line.kind === "-" ? null : line.new);
        const keys = review && section === 0 ? rowKeys(line) : [];
        const threads = review ? keys.flatMap((k) => review.at.get(k) ?? []) : [];
        const ranged = review ? keys.some((k) => review.range.has(k)) : false;
        return (
        <div
          key={i}
          className={`dl ${KIND_CLASS[line.kind]}${end ? " moved" : ""}${picked ? " picked" : ""}${ranged ? " rv-range" : ""}`}
          data-change={firsts.has(i) ? "" : undefined}
          data-mv={end ? `${section}:${at}` : undefined}
          title={end ? moveLabel(end) : undefined}
        >
          {review && <span className="rv-cell">{threads.length > 0 && <ReviewMark threads={threads} onOpen={review.onOpen} />}</span>}
          {owners && blame && <BlameCell owners={owners} i={i} blame={blame} />}
          <LineNo n={line.kind === "+" ? null : line.old} section={section} side="left" onNumber={onNumber} />
          <LineNo n={line.kind === "-" ? null : line.new} section={section} side="right" onNumber={onNumber} />
          <span className="sign">{line.kind === "\\" ? "" : line.kind}</span>
          {line.kind === "\\" ? (
            <span className="code">{line.text.trim()}</span>
          ) : (
            <Code
              line={line}
              words={end ? null : words[i]}
              hits={hits?.get(i)}
              current={current && current.line === i ? current.from : -1}
              syntax={colors?.[i]}
              ws={ws}
            />
          )}
          {end?.first && (
            <button className="mv-tag" title="Go to the other end" onClick={() => onMove(section, end)}>
              {moveLabel(end)} ↗
            </button>
          )}
        </div>
        );
      })}
    </div>
  );
});

/** A line number of the unified viewer: a click picks the line, a right-click opens its menu. */
function LineNo({ n, section, side, onNumber }: { n: number | null | undefined; section: number; side: "left" | "right"; onNumber: NumberHandler }) {
  if (n === null || n === undefined) return <span className="ln" />;
  return (
    <span
      className="ln"
      onClick={(e) => onNumber(section, side, n, e, false)}
      onContextMenu={(e) => {
        e.preventDefault();
        onNumber(section, side, n, e, true);
      }}
    >
      {n}
    </span>
  );
}

/** Hunks cut to the first `limit` lines of the whole diff. */
function limitHunks(diff: FileDiff, limit: number): FileDiff {
  let left = limit;
  return {
    ...diff,
    sections: diff.sections.map((s) => ({
      ...s,
      patches: s.patches.map((p) => ({
        ...p,
        hunks: p.hunks
          .map((h) => {
            const lines = h.lines.slice(0, Math.max(0, left));
            left -= lines.length;
            return { ...h, lines };
          })
          .filter((h) => h.lines.length > 0),
      })),
    })),
  };
}

function lineCount(diff: FileDiff) {
  return diff.sections.reduce((n, s) => n + s.patches.reduce((m, p) => m + p.hunks.reduce((k, h) => k + h.lines.length, 0), 0), 0);
}

export default function DiffView({ repo, tab, onFile, onJump, onOpenCommit, onSpec, github, onHistory = null, hideFiles = false, given = null, onLineHistory = null, version = 0, onOpenFile = null }: Props) {
  /** The files of the spec they were listed for, so a switched comparison never picks from the last list. */
  const [listed, setListed] = useState<{ spec: string; files: FileChange[] } | null>(null);
  const [counted, setCounted] = useState<{ spec: string; files: FileLines | null } | null>(null);
  const [diff, setDiff] = useState<FileDiff | null>(null);
  const { copied: copiedPath, copy: copyPath } = useCopied();
  /** "Copy diff" was just clicked: it says Copied for a moment. */
  const [copiedDiff, setCopiedDiff] = useState(false);
  useEffect(() => {
    if (!copiedDiff) return;
    const timer = setTimeout(() => setCopiedDiff(false), 1200);
    return () => clearTimeout(timer);
  }, [copiedDiff]);
  const [error, setError] = useState<string | null>(null);
  const [showAll, setShowAll] = useState(false);
  const [viewer, setViewerState] = useState<Viewer>(readViewer);
  const [collapse, setCollapseState] = useState(() => ({ unified: readCollapse("unified"), split: readCollapse("split") }));
  const [whitespace, setWhitespaceState] = useState<Whitespace>(readWhitespace);
  const [blameOn, setBlameOnState] = useState(() => localStorage.getItem(BLAME_KEY) === "1");
  /** The blame read for a file, under the key of what was asked. */
  const [blame, setBlame] = useState<{ key: string; base: string; sides: SideBlame[] } | null>(null);
  const [blameError, setBlameError] = useState<string | null>(null);
  const body = useRef<HTMLDivElement>(null);
  const split = useRef<SplitHandle>(null);
  const tip = useRef<((h: BlameHover | null) => void) | null>(null);
  const specJson = JSON.stringify(tab.spec);
  const live = tab.spec.kind === "worktree";
  /** A worktree's status, and how many times what it shows has changed since the tab opened. */
  const [status, setStatus] = useState<WorktreeStatus | null>(null);
  const [statusError, setStatusError] = useState<string | null>(null);
  const [rev, setRev] = useState(0);
  /** Lines picked on their numbers, and the menu of a right-click on one. */
  const [pick, setPick] = useState<LinePick | null>(null);
  const [lineMenu, setLineMenu] = useState<{ x: number; y: number; pick: LinePick } | null>(null);
  const pickRef = useRef(pick);
  pickRef.current = pick;
  const onNumber: NumberHandler = useCallback((section, side, n, e, menu) => {
    const kept = pickRef.current;
    // Kept here too, so a second click before the next render extends the first.
    if (menu) {
      const target = picks(kept, section, side, n) && kept ? kept : extendPick(null, section, side, n, false);
      pickRef.current = target;
      setPick(target);
      setLineMenu({ x: e.clientX, y: e.clientY, pick: target });
    } else {
      pickRef.current = extendPick(kept, section, side, n, e.shiftKey);
      setPick(pickRef.current);
    }
  }, []);
  const closeLineMenu = useCallback(() => setLineMenu(null), []);
  /** Goes to the other end of a moved run: the side-by-side viewer scrolls that side, the unified one its row. */
  const onMove = useCallback((section: number, end: MoveEnd) => {
    if (split.current) return split.current.reveal(end.side, section, end.start);
    const row = body.current?.querySelector<HTMLElement>(`[data-mv="${section}:${end.side}:${end.start}"]`);
    if (!row) return;
    row.scrollIntoView({ block: "center" });
    row.classList.remove("flash");
    void row.offsetWidth;
    row.classList.add("flash");
  }, []);
  const files = listed && listed.spec === specJson ? listed.files : null;
  /** Lines added and removed by path, for the listed spec only. */
  const lines = counted && counted.spec === specJson ? counted.files : null;
  const lineTotal = useMemo(() => {
    if (!files || !lines) return null;
    const n: [number, number] = [0, 0];
    for (const f of files) {
      const c = lines[f.path];
      if (c) {
        n[0] += c[0];
        n[1] += c[1];
      }
    }
    return n;
  }, [files, lines]);
  const options: DiffOptions = { whole: !collapse[viewer], whitespace };

  const setBlameOn = (on: boolean) => {
    localStorage.setItem(BLAME_KEY, on ? "1" : "0");
    setBlameOnState(on);
  };

  // What blame asks about this file; the same for the whole file and the changes only.
  const sections = useMemo(() => (diff ? sectionFiles(diff) : null), [diff]);
  const tooMany = (sections?.length ?? 0) > MAX_SECTIONS;
  /** A diff of pictures only: both viewers draw the pictures, and there is nothing to blame. */
  const pictures = !!diff && diff.sections.some((s) => s.patches.length > 0) && diff.sections.every((s) => s.patches.every(isPicturePatch));
  const textual = !!diff && diff.sections.some((s) => s.patches.some((p) => !p.binary));
  const blameBase =
    sections && textual && sections.some((s) => s.oldPath || s.newPath) && !tooMany ? JSON.stringify([specJson, sections, whitespace]) : null;
  // A worktree's file is blamed again when it changes; the last blame shows meanwhile.
  const blameKey = blameBase && tab.spec.kind !== "commits" ? `${blameBase}#${rev}:${version}` : blameBase;
  useEffect(() => {
    if (!blameOn || !blameKey || !sections || blame?.key === blameKey) return;
    let cancelled = false;
    setBlameError(null);
    invoke<SideBlame[]>("diff_blame", { path: repo.path, spec: tab.spec, sections, whitespace })
      .then((sides) => !cancelled && setBlame({ key: blameKey, base: blameBase!, sides }))
      .catch((e) => !cancelled && setBlameError(String(e)));
    return () => {
      cancelled = true;
    };
    // The key holds the spec, the sections and whitespace.
  }, [blameOn, blameKey, repo.path]); // eslint-disable-line react-hooks/exhaustive-deps

  const own = useMemo(() => new Set(tab.spec.kind === "commits" ? tab.spec.oids : []), [specJson]); // eslint-disable-line react-hooks/exhaustive-deps
  // Only the blame of the file shown, never the last file's while the next one is read.
  const model = useMemo(
    () => (blameOn && blame && blame.base === blameBase ? blameModel(blame.sides, own) : null),
    [blameOn, blame, blameBase, own],
  );
  const onHover = useCallback((h: BlameHover | null) => tip.current?.(h), []);
  const onPick = useCallback(
    (commit: number, alt: boolean) => {
      const c = model?.commits[commit];
      if (!c) return;
      tip.current?.(null);
      if (alt) onOpenCommit(c);
      else onJump(c.oid, c.oid.slice(0, 8));
    },
    [model, onJump, onOpenCommit],
  );
  const hunkBlame = useMemo(
    () => (model && diff ? diff.sections.map((_, section) => ({ model, section, onHover, onPick })) : null),
    [model, diff, onHover, onPick],
  );

  const setViewer = (v: Viewer) => {
    localStorage.setItem(VIEWER_KEY, v);
    setViewerState(v);
  };
  const setCollapse = (on: boolean) => {
    localStorage.setItem(COLLAPSE_KEY(viewer), on ? "1" : "0");
    setCollapseState((c) => ({ ...c, [viewer]: on }));
  };
  const setWhitespace = (w: Whitespace) => {
    localStorage.setItem(WHITESPACE_KEY, w);
    setWhitespaceState(w);
  };

  useEffect(() => {
    let cancelled = false;
    const spec = specJson;
    invoke<FileChange[]>("diff_files", { path: repo.path, spec: tab.spec })
      .then((f) => !cancelled && setListed({ spec, files: f }))
      .catch((e) => !cancelled && setError(String(e)));
    // Counted apart, so the tree never waits for the line counts of a big change; a count
    // that fails leaves the tree without numbers.
    invoke<LineCounts>("diff_lines", { path: repo.path, spec: tab.spec })
      .then((c) => !cancelled && setCounted({ spec, files: c.files }))
      .catch(() => !cancelled && setCounted({ spec, files: null }));
    return () => {
      cancelled = true;
    };
    // The spec is compared by value; a worktree's list is read again when it changes, and any
    // list when the refs move.
  }, [repo.path, specJson, rev, version]); // eslint-disable-line react-hooks/exhaustive-deps

  // A worktree's Changes ask git how it stands every 2 s while they show (this tab is mounted
  // only while it is the open one, and a minimized window is not visible), and read the list and
  // the file again only when something changed.
  useEffect(() => {
    if (tab.spec.kind !== "worktree") return;
    const worktree = tab.spec.path;
    let stopped = false;
    let timer = 0;
    let last: string | null = null;
    const poll = () => {
      if (stopped) return;
      if (document.visibilityState !== "visible") {
        timer = window.setTimeout(poll, POLL_MS);
        return;
      }
      invoke<WorktreeStatus>("worktree_status", { path: repo.path, worktree })
        .then((s) => {
          if (stopped) return;
          setStatus(s);
          setStatusError(null);
          if (last !== null && last !== s.fingerprint) setRev((r) => r + 1);
          last = s.fingerprint;
        })
        .catch((e) => !stopped && setStatusError(String(e)))
        .finally(() => {
          if (!stopped) timer = window.setTimeout(poll, POLL_MS);
        });
    };
    poll();
    return () => {
      stopped = true;
      window.clearTimeout(timer);
    };
  }, [repo.path, specJson]); // eslint-disable-line react-hooks/exhaustive-deps

  const ordered = useMemo(() => (files ? treeOrder(files) : []), [files]);

  // A comparison opened without a file shows the one it was opened for, or its first.
  useEffect(() => {
    if (!tab.file && ordered.length > 0) onFile(ordered.find((f) => f.path === tab.want) ?? ordered[0]);
  }, [tab.file, tab.want, ordered, onFile]);

  const file = tab.file;
  // A file whose status changed (an untracked file added, a branch that moved) is shown as listed now.
  useEffect(() => {
    if (!file || !files) return;
    const now = files.find((f) => f.path === file.path);
    if (now && (now.status !== file.status || now.oldPath !== file.oldPath)) onFile(now);
  }, [files]); // eslint-disable-line react-hooks/exhaustive-deps
  /** What the shown diff was read for; the same again (a worktree that changed) reads it quietly. */
  const shownFor = useRef<string | null>(null);
  useEffect(() => {
    const what = JSON.stringify([repo.path, specJson, file?.path, file?.oldPath, options.whole, options.whitespace]);
    const again = shownFor.current === what && !!diff;
    shownFor.current = what;
    if (again && file && !given) {
      let cancelled = false;
      invoke<FileDiff>("diff_file", { path: repo.path, spec: tab.spec, file: file.path, oldPath: file.oldPath, options })
        .then((d) => !cancelled && setDiff(d))
        .catch((e) => !cancelled && setError(String(e)));
      return () => {
        cancelled = true;
      };
    }
    setPick(null);
    setLineMenu(null);
    if (!file) {
      setDiff(null);
      return;
    }
    if (given) {
      setDiff(given);
      setError(null);
      setShowAll(false);
      body.current?.scrollTo(0, 0);
      return;
    }
    let cancelled = false;
    setDiff(null);
    setError(null);
    setShowAll(false);
    invoke<FileDiff>("diff_file", { path: repo.path, spec: tab.spec, file: file.path, oldPath: file.oldPath, options })
      .then((d) => {
        if (cancelled) return;
        setDiff(d);
        body.current?.scrollTo(0, 0);
      })
      .catch((e) => !cancelled && setError(String(e)));
    return () => {
      cancelled = true;
    };
  }, [repo.path, specJson, file?.path, file?.oldPath, options.whole, options.whitespace, given, rev, version]); // eslint-disable-line react-hooks/exhaustive-deps

  // "Viewed" ticks, kept by repo, what the tab compares and path, each with the file's version.
  const viewKey = tabKey(tab.spec);
  const [viewedTick, setViewedTick] = useState(0);
  const viewed = useMemo(
    () => (files ? viewedPaths(repo.id, viewKey, files) : new Set<string>()),
    [files, repo.id, viewKey, viewedTick], // eslint-disable-line react-hooks/exhaustive-deps
  );
  const canView = !hideFiles && !given && files !== null;
  /** The viewed file shown anyway. */
  const [unfolded, setUnfolded] = useState<string | null>(null);
  const folded = canView && !!file && viewed.has(file.path) && unfolded !== file.path;
  /** Ticks a file; from the header, the shown file then gives way to the next one not viewed. */
  const markViewed = (f: FileChange, on: boolean, next: boolean) => {
    setViewed(repo.id, viewKey, f, on);
    setViewedTick((t) => t + 1);
    setUnfolded(null);
    if (!on || !next || file?.path !== f.path) return;
    const at = ordered.findIndex((x) => x.path === f.path);
    const after = [...ordered.slice(at + 1), ...ordered.slice(0, Math.max(at, 0))].find((x) => !viewed.has(x.path));
    if (after) onFile(after);
  };

  const index = file ? ordered.findIndex((f) => f.path === file.path) : -1;
  const step = (by: number) => {
    const next = ordered[index + by];
    if (next) onFile(next);
  };

  const changes = useMemo(() => (diff ? changeCount(diff) : 0), [diff]);
  /** Scrolls to the next or previous change, as F7 and Shift+F7 do in the IDE. */
  const stepChange = (by: 1 | -1) => {
    if (viewer === "split") return split.current?.step(by);
    const box = body.current;
    if (!box) return;
    const third = box.clientHeight / 3;
    const top = box.getBoundingClientRect().top;
    const here = box.scrollTop + third;
    const tops = [...box.querySelectorAll<HTMLElement>("[data-change]")].map((el) => el.getBoundingClientRect().top - top + box.scrollTop);
    const target = by > 0 ? tops.find((t) => t > here + 1) : [...tops].reverse().find((t) => t < here - 1);
    if (target !== undefined) box.scrollTop = target - third;
  };

  const total = useMemo(() => (diff ? lineCount(diff) : 0), [diff]);
  // Kept between renders, so the hunks drawn are not drawn again when nothing changed.
  const shown = useMemo(() => (diff && !showAll && total > FIRST_LINES ? limitHunks(diff, FIRST_LINES) : diff), [diff, showAll, total]);
  const titles = sideTitles(tab, file, diff);
  // A worktree file that HEAD does not have yet has no history; a staged rename has it under its old path.
  const historyRev = file && live && (file.status === "?" || file.status === "A") ? null : newestRev(tab.spec, status);
  const historyPath = file ? (live ? (file.oldPath ?? file.path) : file.path) : null;
  const sides = compareSides(tab.spec);
  const moves = useMemo(() => (diff ? movedLines(diff, whitespace !== "keep") : []), [diff, whitespace]);
  const code = useCodePrefs();
  const lang = useMemo(() => (code.syntax ? langOf(file?.path) : null), [code.syntax, file?.path]);
  const blamePending = blameOn && blameKey !== null && model === null && blameError === null;
  const blameWarn = blameOn && blameError && <p className="placeholder warn">Blame failed: {blameError}</p>;

  // The review threads of the open pull request of a compared branch, read again when refs move.
  const reviewHead = tab.spec.kind === "compare" && github ? tab.spec.head : null;
  const reviewKey = reviewHead ? `${repo.path}|${reviewHead}` : null;
  const [review, setReview] = useState<ReviewAnswer | null>(null);
  useEffect(() => setReview(null), [reviewKey]);
  useEffect(() => {
    if (!reviewHead) return;
    let cancelled = false;
    invoke<ReviewAnswer | null>("github_review_threads", { path: repo.path, head: reviewHead })
      .then((r) => !cancelled && setReview(r))
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, [reviewKey, version]); // eslint-disable-line react-hooks/exhaustive-deps
  const placed = useMemo(() => (review && file ? placeThreads(review, file.path, diff) : null), [review, file?.path, diff]); // eslint-disable-line react-hooks/exhaustive-deps
  const [card, setCard] = useState<{ threads: ReviewThread[]; x: number; y: number } | null>(null);
  const openCard = useCallback((threads: ReviewThread[], x: number, y: number) => setCard({ threads, x, y }), []);
  const closeCard = useCallback(() => setCard(null), []);
  useEffect(() => setCard(null), [file?.path, review]);
  const marks: ReviewMarks | null = useMemo(
    () => (placed && placed.at.size > 0 ? { at: placed.at, range: placed.range, onOpen: openCard } : null),
    [placed, openCard],
  );
  /** Review comments per file, for the list of files. */
  const notes = useMemo(() => {
    if (!review) return null;
    const by = new Map<string, number>();
    for (const t of review.threads) by.set(t.path, (by.get(t.path) ?? 0) + t.total);
    return by;
  }, [review]);
  const reviewList = review && placed && <ReviewList answer={review} unplaced={placed.unplaced} onOpen={openCard} />;

  // Find (Ctrl+F): in what the viewer draws, the unified hunks as shown or both sides of the file.
  const [find, setFind] = useState<{ open: boolean; q: FindQuery; at: number; go: number }>({ open: false, q: NO_QUERY, at: 0, go: 0 });
  const findBox = useRef<HTMLInputElement>(null);
  const fq = find.open ? find.q : NO_QUERY;
  const match = useMemo(() => matcher(fq), [fq.query, fq.matchCase, fq.regex, fq.wholeWord]); // eslint-disable-line react-hooks/exhaustive-deps
  const found = useMemo(() => {
    const list: DiffHit[] = [];
    const unified = new Map<string, Map<number, Range[]>>();
    const split = new Map<string, Range[]>();
    if (!fq.query || match.error || !diff || folded) return { list, unified, split };
    if (viewer === "unified" && shown)
      shown.sections.forEach((sec, s) =>
        sec.patches.forEach((pa, p) =>
          pa.hunks.forEach((h, k) => {
            const key = `${s}:${p}:${k}`;
            h.lines.forEach((l, i) => {
              if (l.kind === "\\" || list.length >= MAX_HITS) return;
              const r = match.find(l.text);
              if (r.length === 0) return;
              let by = unified.get(key);
              if (!by) unified.set(key, (by = new Map()));
              by.set(i, r);
              for (const [a] of r) list.push({ key, line: i, from: a });
            });
          }),
        ),
      );
    else if (viewer === "split" && !pictures)
      for (const b of sideBlocks(diff)) {
        if (b.kind === "fold" || b.kind === "head" || b.kind === "pad") continue;
        for (const side of ["left", "right"] as const)
          for (const l of b[side]) {
            if (l.n === null || list.length >= MAX_HITS) continue;
            const r = match.find(l.text);
            if (r.length === 0) continue;
            const key = `${side}:${l.s}:${l.n}`;
            split.set(key, r);
            // An unchanged line shows on both sides and counts once, on the right.
            if (b.kind === "same" && side === "left") continue;
            for (const [a] of r) list.push({ key, line: -1, from: a, side, s: l.s, n: l.n });
          }
      }
    return { list, unified, split };
  }, [diff, shown, viewer, folded, pictures, match, fq.query]);
  const cur = found.list.length > 0 ? found.list[Math.min(find.at, found.list.length - 1)] : null;
  const splitFind: SplitFind | null = useMemo(
    () => (find.open && found.split.size > 0 ? { hits: found.split, current: cur && cur.side ? { key: cur.key, from: cur.from } : null } : null),
    [find.open, found, cur],
  );
  const stepFind = (by: 1 | -1) => {
    const n = found.list.length;
    if (n === 0) return;
    setFind((f) => ({ ...f, at: (Math.min(f.at, n - 1) + by + n) % n, go: f.go + 1 }));
  };
  /** The row of a unified match. */
  const rowOf = (h: DiffHit): HTMLElement | null =>
    (body.current?.querySelector(`[data-hunk="${h.key}"]`)?.children[h.line + 1] as HTMLElement | undefined) ?? null;
  // A new query goes to the first match at or below the top of the view.
  const lastMatch = useRef(match);
  useEffect(() => {
    if (lastMatch.current === match) return;
    lastMatch.current = match;
    if (!find.open || found.list.length === 0) return;
    let at = 0;
    if (viewer === "split" && split.current) {
      const top = split.current.top();
      at = found.list.findIndex((h) => split.current!.y(h.side!, h.s!, h.n!) >= top);
    } else if (body.current) {
      const top = body.current.getBoundingClientRect().top;
      at = found.list.findIndex((h) => (rowOf(h)?.getBoundingClientRect().top ?? -1) >= top);
    }
    setFind((f) => ({ ...f, at: Math.max(0, at), go: f.go + 1 }));
  }, [match, found]); // eslint-disable-line react-hooks/exhaustive-deps
  // The current match in view: its line a third of the way down, then its characters.
  useEffect(() => {
    if (!find.open || !cur) return;
    if (viewer === "split") {
      split.current?.reveal(cur.side!, cur.s!, cur.n!, false);
      const t = window.setTimeout(() => document.querySelector(".diff-tab .sbs-pane .find-hit.current")?.scrollIntoView({ block: "nearest", inline: "nearest" }), 80);
      return () => window.clearTimeout(t);
    }
    const box = body.current;
    const row = rowOf(cur);
    if (!box || !row) return;
    const y = row.getBoundingClientRect().top - box.getBoundingClientRect().top + box.scrollTop;
    if (y < box.scrollTop || y > box.scrollTop + box.clientHeight - 40) box.scrollTop = y - box.clientHeight / 3;
    row.querySelector(".find-hit.current")?.scrollIntoView({ block: "nearest", inline: "nearest" });
  }, [find.go]); // eslint-disable-line react-hooks/exhaustive-deps
  // The palette's diff commands, for the diff shown.
  useCommands((id) => {
    if (id === "diff.find") {
      setFind((f) => ({ ...f, open: true }));
      requestAnimationFrame(() => findBox.current?.select());
    } else if (id === "diff.next" || id === "diff.previous") stepChange(id === "diff.next" ? 1 : -1);
    else if (id === "diff.split" || id === "diff.unified") setViewer(id === "diff.split" ? "split" : "unified");
    else if (id === "diff.collapse") setCollapse(!collapse[viewer]);
    else if (id === "diff.blame") setBlameOn(!blameOn);
    else if (id.startsWith("diff.ws.") && WHITESPACE.some((w) => w.value === id.slice(8))) setWhitespace(id.slice(8) as Whitespace);
  });
  // Away from the tree, which copies its own row's, the key copies the shown file's path.
  const shownPath = hideFiles ? null : (file?.path ?? null);
  useEffect(() => {
    if (!shownPath) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.defaultPrevented || !isCopyPathKey(e)) return;
      e.preventDefault();
      copyPath(shownPath);
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [shownPath, copyPath]);
  // Ctrl+F opens the find bar (with the selected text, when there is some on one line) and F3 steps.
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      const ctrl = (e.ctrlKey || e.metaKey) && !e.altKey;
      if (ctrl && !e.shiftKey && (e.code === "KeyF" || e.key.toLowerCase() === "f")) {
        e.preventDefault();
        const picked = window.getSelection()?.toString() ?? "";
        const seed = picked && !picked.includes("\n") && picked.length <= 200 ? picked : null;
        setFind((f) => ({ ...f, open: true, q: seed ? { ...f.q, query: seed } : f.q }));
        requestAnimationFrame(() => findBox.current?.select());
      } else if (e.key === "F3" && find.open) {
        e.preventDefault();
        stepFind(e.shiftKey ? -1 : 1);
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  });
  const closeFind = () => {
    setFind((f) => ({ ...f, open: false }));
    (viewer === "unified" ? body.current : document.querySelector<HTMLElement>(".diff-tab .sbs-pane"))?.focus();
  };

  // The unified viewer's stripe: the added and removed runs and the matches, where they are drawn.
  const [stripe, setStripe] = useState<{ total: number; marks: StripeMark[] } | null>(null);
  useLayoutEffect(() => {
    const box = body.current;
    if (viewer !== "unified" || !box || !shown || folded) {
      setStripe(null);
      return;
    }
    const origin = box.getBoundingClientRect().top - box.scrollTop;
    const out: StripeMark[] = [];
    let run: StripeMark | null = null;
    for (const el of box.querySelectorAll<HTMLElement>(".dl.add, .dl.del")) {
      const r = el.getBoundingClientRect();
      const color = el.classList.contains("add") ? "--add-sign" : "--del-sign";
      const top = r.top - origin;
      if (run && run.color === color && Math.abs(run.top + run.height - top) < 2) run.height = top + r.height - run.top;
      else out.push((run = { top, height: r.height, color }));
    }
    let last = "";
    let current: StripeMark | null = null;
    for (const h of found.list) {
      if (out.length >= MAX_MARKS) break;
      const at = `${h.key}/${h.line}`;
      const isCurrent = h === cur;
      if (at === last && !isCurrent) continue;
      last = at;
      const row = rowOf(h);
      if (!row) continue;
      const r = row.getBoundingClientRect();
      const mark = { top: r.top - origin, height: r.height, color: isCurrent ? "--hit-current" : "--hit" };
      if (isCurrent) current = mark;
      else out.push(mark);
    }
    if (current) out.push(current);
    setStripe({ total: box.scrollHeight, marks: out });
  }, [shown, viewer, folded, found, cur, model, marks, error]); // eslint-disable-line react-hooks/exhaustive-deps

  return (
    <div
      className={hideFiles ? "diff-tab no-files" : "diff-tab"}
      onKeyDown={(e) => {
        // Alt+Up/Down walk the files, as the IDE's "previous/next file" do; F7 the changes.
        if (e.altKey && (e.key === "ArrowDown" || e.key === "ArrowUp")) {
          e.preventDefault();
          step(e.key === "ArrowDown" ? 1 : -1);
        } else if (e.key === "F7") {
          e.preventDefault();
          stepChange(e.shiftKey ? -1 : 1);
        }
      }}
    >
      {!hideFiles && (
        <div className="diff-files">
          <div className="diff-files-head">
            {copiedPath ? <span className="fv-copied">{copiedPath}</span> : !files ? "Reading…" : viewed.size > 0 ? `${viewed.size} of ${files.length} viewed` : `${files.length} ${files.length === 1 ? "file" : "files"}`}
            {!copiedPath && lineTotal && <LineDelta n={lineTotal} both />}
          </div>
          {files && live && files.length === 0 ? (
            <p className="placeholder">No uncommitted changes: the worktree matches HEAD.</p>
          ) : (
            files && (
              <FileTree
                files={files}
                selected={file?.path}
                onSelect={onFile}
                viewed={canView ? viewed : null}
                onViewed={canView ? (f, on) => markViewed(f, on, false) : undefined}
                notes={notes}
                lines={lines}
                onCopy={copyPath}
              />
            )
          )}
        </div>
      )}
      <div className="diff-main">
        <div className="diff-head">
          <div className="diff-title">
            {file ? (
              <>
                <span className={`s-${file.status} diff-path`}>{displayPath(file.path)}</span>
                <span className="diff-status">
                  {STATUS_TEXT[file.status]}
                  {file.oldPath && ` from ${displayPath(file.oldPath)}`}
                </span>
                {onHistory && historyRev && (
                  <button
                    className="link diff-history"
                    title={`The commits that changed this file up to ${shortRev(historyRev)}, following renames`}
                    onClick={() => onHistory(historyPath!, historyRev)}
                  >
                    History
                  </button>
                )}
                {onOpenFile && !live && historyRev && file.status !== "D" && (
                  <button
                    className="link diff-history"
                    title={`The whole file as ${shortRev(historyRev)} has it, in the Files tab, at this diff's first change`}
                    onClick={() => onOpenFile(file.path, historyRev, firstChange(diff))}
                  >
                    Open file
                  </button>
                )}
                {diff && diff.sections.some((s) => s.patches.some((p) => p.hunks.length > 0)) && (
                  <button
                    className="link diff-history"
                    title={`This file's diff as patch text${diff.truncated ? " (cut, as the viewer is)" : ""}, for the clipboard`}
                    onClick={() => {
                      navigator.clipboard.writeText(patchText(diff));
                      setCopiedDiff(true);
                    }}
                  >
                    {copiedDiff ? "Copied" : "Copy diff"}
                  </button>
                )}
                {canView && (
                  <label className="viewed-box" title="Viewed: fold this file and dim it in the list until its content changes; the next file not viewed opens">
                    <input type="checkbox" checked={viewed.has(file.path)} onChange={(e) => markViewed(file, e.target.checked, true)} />
                    Viewed
                  </label>
                )}
              </>
            ) : (
              <span className="diff-status">No file</span>
            )}
            {sides && (
              <>
                <div className="segmented small" role="group" aria-label="What to compare">
                  <button
                    className={tab.spec.kind === "compare" ? "on" : ""}
                    title={`Only ${shortRev(sides[1])}'s changes since it left ${shortRev(sides[0])} (git diff A...B)`}
                    onClick={() => tab.spec.kind !== "compare" && onSpec({ kind: "compare", base: sides[0], head: sides[1] })}
                  >
                    Since they parted
                  </button>
                  <button
                    className={tab.spec.kind === "between" ? "on" : ""}
                    title="Every difference between the two, whatever happened on each side (git diff A B)"
                    onClick={() => tab.spec.kind !== "between" && onSpec({ kind: "between", from: sides[0], to: sides[1] })}
                  >
                    All differences
                  </button>
                </div>
              </>
            )}
            <span className="toolbar-gap" />
            {diff && (
              <span className="diff-changes">
                <button className="tool-icon" title="Previous change (Shift+F7)" disabled={changes === 0} onClick={() => stepChange(-1)}>
                  ‹
                </button>
                {changes === 0 ? "No changes" : `${changes.toLocaleString("en-US")} ${changes === 1 ? "change" : "changes"}`}
                <button className="tool-icon" title="Next change (F7)" disabled={changes === 0} onClick={() => stepChange(1)}>
                  ›
                </button>
              </span>
            )}
            <button className="tool-icon" title="Previous file (Alt+Up)" disabled={index <= 0} onClick={() => step(-1)}>
              ↑
            </button>
            <button
              className="tool-icon"
              title="Next file (Alt+Down)"
              disabled={index < 0 || index >= ordered.length - 1}
              onClick={() => step(1)}
            >
              ↓
            </button>
          </div>
          <div className="diff-tools">
            {sides ? (
              <div className="diff-label diff-sides">
                <span title={sides[0]}>{shortRev(sides[0])}</span>
                <button
                  className="tool-icon"
                  title={`Swap the sides: ${shortRev(sides[1])} on the left, ${shortRev(sides[0])} on the right`}
                  onClick={() =>
                    onSpec(
                      tab.spec.kind === "compare"
                        ? { kind: "compare", base: sides[1], head: sides[0] }
                        : { kind: "between", from: sides[1], to: sides[0] },
                    )
                  }
                >
                  ⇄
                </button>
                <span title={sides[1]}>{shortRev(sides[1])}</span>
              </div>
            ) : live ? (
              <LiveLabel status={status} error={statusError} />
            ) : (
              <div className="diff-label">
                {tab.label}
                {diff && !diff.combined && " · each commit's own change to this file, oldest first (the selection has gaps)"}
              </div>
            )}
            <span className="toolbar-gap" />
            <select className="diff-select" value={whitespace} title="Whitespace" onChange={(e) => setWhitespace(e.target.value as Whitespace)}>
              {WHITESPACE.map((w) => (
                <option key={w.value} value={w.value}>
                  {w.label}
                </option>
              ))}
            </select>
            <button
              className={blameOn && !tooMany ? "diff-toggle on" : "diff-toggle"}
              title={
                tooMany
                  ? `Blame covers at most ${MAX_SECTIONS} commits of a selection with gaps`
                  : blameOn
                    ? "Who wrote each line: each side as its own revision has it. Click to hide"
                    : "Show who wrote each line, each side as its own revision has it"
              }
              aria-pressed={blameOn && !tooMany}
              disabled={tooMany}
              onClick={() => setBlameOn(!blameOn)}
            >
              {blamePending ? "Blame…" : "Blame"}
            </button>
            <button
              className={collapse[viewer] ? "diff-toggle on" : "diff-toggle"}
              title={collapse[viewer] ? "Unchanged lines are folded; click to show the whole file" : "The whole file is shown; click to fold unchanged lines"}
              aria-pressed={collapse[viewer]}
              onClick={() => setCollapse(!collapse[viewer])}
            >
              Collapse unchanged
            </button>
            <div className="segmented small" role="group" aria-label="Viewer">
              <button className={viewer === "unified" ? "on" : ""} onClick={() => setViewer("unified")}>
                Unified
              </button>
              <button className={viewer === "split" ? "on" : ""} onClick={() => setViewer("split")}>
                Side-by-side
              </button>
            </div>
          </div>
          {find.open && (
            <FindBar
              q={find.q}
              onQuery={(q) => setFind((f) => ({ ...f, q, at: 0 }))}
              count={countText(find.q, match, find.at, found.list.length)}
              bad={!!match.error}
              total={found.list.length}
              onStep={stepFind}
              onClose={closeFind}
              placeholder={viewer === "split" ? "Find in both sides" : "Find in the diff"}
              input={findBox}
            />
          )}
        </div>
        {folded ? (
          <div className="diff-body">
            <div className="viewed-fold">
              <span>Viewed. It unticks itself when the file changes.</span>
              <button className="link" onClick={() => setUnfolded(file!.path)}>
                Show the diff
              </button>
            </div>
          </div>
        ) : viewer === "split" ? (
          <div className="diff-body split">
            {error && <p className="placeholder warn">{error}</p>}
            {blameWarn}
            {reviewList}
            {!error && file && !diff && <p className="placeholder">Reading the diff…</p>}
            {diff && diff.sections.every((s) => s.patches.length === 0) && <p className="placeholder">No changes to this file here.</p>}
            {diff && pictures && sections && (
              <div className="pic-list">
                {diff.sections.map((section, s) => (
                  <div key={s} className="dsec">
                    {section.oid && (
                      <div className="dsec-head" title={section.oid}>
                        <span className="hash">{section.oid.slice(0, 8)}</span> {section.subject}
                      </div>
                    )}
                    {section.patches.map((patch, p) => (
                      <div key={p}>
                        <PictureDiff repoPath={repo.path} spec={tab.spec} sections={sections} section={s} patch={patch} />
                        {patch.hunks.length > 0 && <p className="placeholder">Its text changes are in the Unified viewer.</p>}
                      </div>
                    ))}
                  </div>
                ))}
              </div>
            )}
            {diff && !pictures && diff.sections.some((s) => s.patches.length > 0) && (
              <SideBySide
                ref={split}
                diff={diff}
                titles={titles}
                onExpand={() => setCollapse(false)}
                blame={model}
                onBlameHover={onHover}
                onBlamePick={onPick}
                pick={pick}
                onNumber={onNumber}
                moves={moves}
                onMove={onMove}
                review={marks}
                find={splitFind}
                lang={lang}
                ws={code.whitespace}
              />
            )}
            {diff?.truncated && <p className="placeholder warn">The diff is longer than 50,000 lines; the rest is not shown.</p>}
          </div>
        ) : (
        <div className="stripe-wrap">
        <div className={`diff-body${model ? " with-blame" : ""}${marks ? " with-review" : ""}`} ref={body} tabIndex={0}>
          {error && <p className="placeholder warn">{error}</p>}
          {blameWarn}
          {reviewList}
          {!error && file && !diff && <p className="placeholder">Reading the diff…</p>}
          {shown?.sections.map((section, s) => (
            <div key={s} className="dsec">
              {section.oid && (
                <div className="dsec-head" title={section.oid}>
                  <span className="hash">{section.oid.slice(0, 8)}</span> {section.subject}
                </div>
              )}
              {section.patches.map((patch, p) => (
                <div key={p} className="dpatch">
                  {(section.patches.length > 1 || patch.notes.length > 0) && (
                    <div className="dpatch-head">
                      {patch.oldPath && patch.newPath && patch.oldPath !== patch.newPath
                        ? `${displayPath(patch.oldPath)} → ${displayPath(patch.newPath)}`
                        : displayPath(patch.newPath ?? patch.oldPath ?? "")}
                      {patch.notes.length > 0 && <span className="dpatch-notes">{patch.notes.join(" · ")}</span>}
                    </div>
                  )}
                  {isPicturePatch(patch) && sections ? (
                    <PictureDiff repoPath={repo.path} spec={tab.spec} sections={sections} section={s} patch={patch} />
                  ) : (
                    patch.binary && <p className="placeholder">Binary file; no text diff.</p>
                  )}
                  {!patch.binary && patch.hunks.length === 0 && <p className="placeholder">No changes to the content.</p>}
                  {patch.hunks.map((hunk, h) => {
                    const id = `${s}:${p}:${h}`;
                    return (
                      <HunkView key={h} id={id} hunk={hunk} blame={hunkBlame?.[s] ?? null} section={s}
                        pick={pick?.section === s ? pick : null}
                        onNumber={onNumber}
                        moves={moves[s] && moves[s].size > 0 ? moves[s] : null}
                        onMove={onMove}
                        review={marks}
                        hits={found.unified.get(id) ?? null}
                        current={cur && cur.key === id ? { line: cur.line, from: cur.from } : null}
                        lang={lang}
                        ws={code.whitespace}
                      />
                    );
                  })}
                </div>
              ))}
            </div>
          ))}
          {diff && diff.sections.every((s) => s.patches.length === 0) && (
            <p className="placeholder">No changes to this file here.</p>
          )}
          {shown !== diff && (
            <button className="apply show-all" onClick={() => setShowAll(true)}>
              Show all {total.toLocaleString()} lines
            </button>
          )}
          {diff?.truncated && <p className="placeholder warn">The diff is longer than 50,000 lines; the rest is not shown.</p>}
        </div>
        {stripe && (
          <Stripe
            total={stripe.total}
            marks={stripe.marks}
            title="The changes (and the matches of a find) over the whole diff; click to go there"
            onPick={(y) => {
              const box = body.current;
              if (box) box.scrollTop = Math.max(0, y - box.clientHeight / 2);
            }}
          />
        )}
        </div>
        )}
      </div>
      {model && <BlameTipHost model={model} bind={tip} />}
      {card && review && <ThreadCard answer={review} threads={card.threads} x={card.x} y={card.y} onClose={closeCard} />}
      {lineMenu && diff && (
        <LineMenu
          key={`${lineMenu.pick.section}:${lineMenu.pick.side}:${lineMenu.pick.from}:${lineMenu.pick.to}:${lineMenu.x}:${lineMenu.y}`}
          repoPath={repo.path}
          spec={tab.spec}
          diff={diff}
          pick={lineMenu.pick}
          github={github}
          onLineHistory={onLineHistory}
          x={lineMenu.x}
          y={lineMenu.y}
          onClose={closeLineMenu}
        />
      )}
    </div>
  );
}

/** Short names of a ref ("origin/dev" for refs/remotes/origin/dev) or a commit id (its first 8). */
function shortRev(name: string): string {
  return name.startsWith("refs/") ? name.replace(/^refs\/(heads|remotes|tags)\//, "") : name.slice(0, 8);
}

/** A comparison's name: "origin/dev...feature" since they parted, "v1.2..main" for all differences. */
export function specLabel(spec: DiffSpec): string {
  if (spec.kind === "compare") return `${shortRev(spec.base)}...${shortRev(spec.head)}`;
  if (spec.kind === "between") return `${shortRev(spec.from)}..${shortRev(spec.to)}`;
  if (spec.kind === "worktree") return "Changes";
  return spec.oids.length === 1 ? spec.oids[0].slice(0, 8) : `${spec.oids.length} commits`;
}

/** The two sides of a comparison, left first. */
function compareSides(spec: DiffSpec): [string, string] | null {
  if (spec.kind === "compare") return [spec.base, spec.head];
  if (spec.kind === "between") return [spec.from, spec.to];
  return null;
}

/** What each side of the side-by-side viewer shows, as PyCharm heads them: a revision and the path. */
function sideTitles(tab: DiffTab, file: FileChange | null, diff: FileDiff | null): [string, string] {
  const newPath = file ? displayPath(file.path) : "";
  const oldPath = file ? displayPath(file.oldPath ?? file.path) : "";
  const spec = tab.spec;
  let before = "Before";
  let after = "After";
  if (spec.kind === "compare") {
    before = `${shortRev(spec.base)}, where ${shortRev(spec.head)} left it`;
    after = shortRev(spec.head);
  } else if (spec.kind === "between") {
    before = shortRev(spec.from);
    after = shortRev(spec.to);
  } else if (spec.kind === "worktree") {
    before = "HEAD";
    after = "On disk";
  } else if (!diff || diff.combined) {
    // Commits are newest first; a chain is diffed from the oldest one's parent.
    before = `${spec.oids[spec.oids.length - 1].slice(0, 8)}^`;
    after = spec.oids[0].slice(0, 8);
  }
  return [`${before}  ${oldPath}`, `${after}  ${newPath}`];
}
