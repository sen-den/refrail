import { useCallback, useEffect, useMemo, useRef, useState, type MouseEvent as ReactMouseEvent } from "react";
import { getVersion } from "@tauri-apps/api/app";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import "./App.css";
import RepoRail, { FETCH_COMMAND, ago } from "./RepoRail";
import BranchTree from "./BranchTree";
import LogView from "./log/LogView";
import Details from "./Details";
import Console from "./Console";
import OpDialog from "./ops/OpDialog";
import DiffView, { specLabel, type DiffTab } from "./diff/DiffView";
import HistoryView, { historyTabTitle, type HistoryTab } from "./diff/HistoryView";
import ComparePicker from "./ComparePicker";
import StatsView, { type StatsScope } from "./stats/StatsView";
import GithubDialog from "./GithubDialog";
import WoodpeckerDialog from "./WoodpeckerDialog";
import CiLogView, { ciLogTabTitle, type CiLogTab } from "./ci/CiLogView";
import CiView, { type CiRequest } from "./ci/CiView";
import DeployDialog, { type DeployAsk } from "./ci/DeployDialog";
import { CiLogContext, type CiLogActions } from "./github";
import CatchUp from "./claude/CatchUp";
import ClaudeDialog from "./claude/ClaudeDialog";
import RootsDialog from "./RootsDialog";
import ThemeDialog from "./theme/ThemeDialog";
import { getSettings, setSettings, SIZE_DEFAULT, SIZE_MAX, SIZE_MIN, useTheme, useThemeSettings, type ThemeMode } from "./theme/store";
import Shortcuts from "./Shortcuts";
import { sendCommand, typing } from "./commands";
import { setCodePrefs, useCodePrefs } from "./codePrefs";
import { byMark, setMark, setSubject, sorted, toggleBookmark, useBookmarks } from "./bookmarks";
import { BookmarkList, MarkPrompt } from "./log/Bookmarks";
import { presetById } from "./theme/presets";
import GoTo from "./goto/GoTo";
import FilesView, { IGNORED_KEY, type FilesRequest } from "./files/FilesView";
import type { GoItem } from "./goto/match";
import { colorId, type BranchActions } from "./branches";
import { fileName } from "./FileTree";
import { loadView, saveGraph, savedGraph, type ViewOptions } from "./log/ViewMenu";
import {
  NO_FILTER,
  type BlameCommit,
  type BranchRef,
  type CommitDetails,
  type DiffSpec,
  type Discovery,
  type FileChange,
  type GitInfo,
  type GithubRepo,
  type GithubStatus,
  type LogRef,
  type TokenHost,
  type ClaudeStatus,
  type Identity,
  type LogFilter,
  type OpRequest,
  type Project,
  type Refs,
  type Repo,
  type RepoStatus,
  type ScheduleInfo,
  type Worktree,
} from "./types";

const TABS = ["Log", "Files", "CI", "Stats", "Console"] as const;
const TREE_FOLDED = "refrail.branches.folded";
/** The project whose Stats were open last, if one was. */
const LAST_PROJECT = "refrail.lastProject";
/** Branches hidden from a repo's log ("Hide branch"), per repo. */
const hiddenKey = (repoId: string) => `refrail.hidden.${repoId}`;

function loadHidden(repoId: string): string[] {
  try {
    const saved = JSON.parse(localStorage.getItem(hiddenKey(repoId)) ?? "[]");
    return Array.isArray(saved) ? saved.filter((h) => typeof h === "string") : [];
  } catch {
    return [];
  }
}
/** "Log", "Files", "Stats", "Console", a Diff tab as `diff:<id>`, a History tab as `history:<id>` or a CI log as `log:<id>`. */
type Tab = (typeof TABS)[number] | `diff:${number}` | `history:${number}` | `log:${number}`;

/** Whether a tab closes: the diff, history and CI log tabs do. */
const closable = (t: string) => !(TABS as readonly string[]).includes(t);

/** The interface size of Appearance, kept within its range. */
function zoom(size: number) {
  const s = getSettings();
  const to = Math.min(SIZE_MAX, Math.max(SIZE_MIN, size));
  if (to !== s.uiSize) setSettings({ ...s, uiSize: to });
}

/** The Log's view menu as commands: the option, what turning it on says, and what turning it off says. */
const VIEW_COMMANDS: [keyof ViewOptions, string, string][] = [
  ["author", "show the author column", "hide the author column"],
  ["date", "show the date column", "hide the date column"],
  ["hash", "show the hash column", "hide the hash column"],
  ["ci", "show the CI column", "hide the CI column"],
  ["tagNames", "show tag names", "tags as icons only"],
  ["longEdges", "draw long edges whole", "cut long edges into arrows"],
  ["compactRefs", "compact references", "every label with its name"],
  ["refsLeft", "labels before the subject", "labels at the right end"],
  ["boldMine", "my commits in bold", "my commits plain"],
  ["tintCurrent", "tint the current branch", "no tint for the current branch"],
  ["dimMerges", "dim merge commits", "merge commits in full color"],
];
/** Diff tabs kept open at most; opening another closes the oldest. */
const MAX_DIFF_TABS = 10;
/** Places Back and Forward keep at most. */
const MAX_PLACES = 100;
/** A place Back and Forward return to: a tab and, in the Log, the selected commit. */
type Place = { tab: string; oid: string | null };
/** Bases a branch is compared with, the first one the repo has. */
const COMPARE_BASES = ["refs/remotes/origin/dev", "refs/remotes/origin/main", "refs/remotes/origin/master"];
/** The commit this build is made from, shown next to the version: builds between releases share the version. */
const BUILD_COMMIT = __BUILD_COMMIT__;

function diffTabTitle(t: DiffTab): string {
  if (t.spec.kind !== "commits") return t.label;
  return t.file ? `Diff: ${fileName(t.file.path)}` : "Diff";
}

const LAST_REPO = "refrail.lastRepo";

function GitStatus() {
  const [info, setInfo] = useState<GitInfo | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    invoke<GitInfo>("git_info")
      .then(setInfo)
      .catch((e) => setError(String(e)));
  }, []);

  if (error) return <span className="warn">git not available: {error}</span>;
  if (!info) return <span>checking git…</span>;
  return (
    <span>
      git {info.version}
      {!info.replay_supported && <span className="warn"> · rebase operations need git 2.44+</span>}
    </span>
  );
}

/** GitHub in the status bar: who refrail reads it as, or that it is not connected. */
function GithubItem({ status, repo, onOpen }: { status: GithubStatus | null; repo: GithubRepo | null; onOpen: () => void }) {
  if (!status) return null;
  const where = repo ? ` · ${repo.owner}/${repo.name}` : "";
  return (
    <button
      className={status.connected ? "status-item status-button" : "status-item status-button warn"}
      onClick={onOpen}
      title={status.connected ? `GitHub as ${status.login}, token from ${status.source}. Click for details.` : (status.error ?? "Click to connect GitHub.")}
    >
      {status.connected ? `GitHub: ${status.login}${where}` : "GitHub: not connected"}
    </button>
  );
}

/** The theme in the status bar: its preset's name; a click opens Appearance. */
function ThemeItem({ onOpen }: { onOpen: () => void }) {
  const settings = useThemeSettings();
  // The palette, not only the settings: in System mode the OS switching changes it alone.
  const mode = useTheme().mode;
  const name = presetById(settings[mode].preset, mode).name;
  const changed = settings[mode].bg || settings[mode].fg || settings[mode].accent;
  return (
    <button
      className="status-item status-button theme-item"
      onClick={onOpen}
      title={`Appearance: ${settings.mode === "system" ? `System (now ${mode})` : mode === "dark" ? "Dark" : "Light"}, ${name}${changed ? " with changed colors" : ""}, ${settings.contrast === "strong" ? "Strong" : "Default"} contrast. Click to change the theme and fonts.`}
    >
      ◐ {name}
      {changed ? "*" : ""}
    </button>
  );
}

/** Claude Code in the status bar: ready, or not signed in. Hidden when it is not installed. */
function ClaudeItem({ status, onOpen }: { status: ClaudeStatus | null; onOpen: () => void }) {
  if (!status?.installed) return null;
  return (
    <button
      className={status.loggedIn ? "status-item status-button" : "status-item status-button warn"}
      onClick={onOpen}
      title={status.loggedIn ? `Claude Code ${status.version}: digests and reviews. Click for details.` : "Claude Code is not signed in. Click to sign in."}
    >
      {status.loggedIn ? "Claude: ready" : "Claude: sign in"}
    </button>
  );
}

/** The background fetch in the status bar: how the last round went and when the next one runs. */
function FetchStatus({ info, statuses }: { info: ScheduleInfo | null; statuses: Map<string, RepoStatus> }) {
  const [, setTick] = useState(0);
  useEffect(() => {
    const timer = setInterval(() => setTick((t) => t + 1), 30_000);
    return () => clearInterval(timer);
  }, []);
  if (!info) return null;
  const running = [...statuses.values()].filter((s) => s.fetch.running).length;
  // A hidden repo's last failure is not the round's: it is no longer fetched.
  const failed = [...statuses.values()].filter((s) => s.fetch.error && !s.hidden);
  const paused = failed.filter((s) => s.fetch.authFailed).length;
  const parts: string[] = [];
  if (running > 0) parts.push(`fetching ${running}…`);
  else if (info.lastRound) {
    const r = info.lastRound;
    parts.push(`fetched ${r.fetched} repos ${ago(r.started)} in ${(r.ms / 1000).toFixed(1)} s`);
  }
  if (info.everyMinutes === null) parts.push("background fetch off");
  else if (info.nextAt && running === 0) {
    const minutes = Math.max(0, Math.round((info.nextAt - Date.now()) / 60_000));
    parts.push(minutes === 0 ? "next fetch in under a minute" : `next fetch in ${minutes} min`);
  }
  return (
    <span
      className="status-item fetch-status"
      title={`Background fetch: ${FETCH_COMMAND} in every repo${info.everyMinutes ? `, every ${info.everyMinutes} min` : ""}, 4 at a time. The Console tab logs each one.`}
    >
      {parts.join(" · ")}
      {failed.length > 0 && (
        <span className="warn">
          {" "}
          · {failed.length} failed{paused > 0 ? ` (${paused} paused: sign-in)` : ""}
        </span>
      )}
    </span>
  );
}

/** A pane width the user can drag, remembered across launches. */
function useWidth(name: string, initial: number): [number, (w: number) => void] {
  const key = `refrail.width.${name}`;
  const [width, setWidth] = useState(() => Number(localStorage.getItem(key)) || initial);
  const set = useCallback(
    (w: number) => {
      const clamped = Math.round(Math.max(120, Math.min(900, w)));
      localStorage.setItem(key, String(clamped));
      setWidth(clamped);
    },
    [key],
  );
  return [width, set];
}

function Splitter({ width, onWidth, invert = false }: { width: number; onWidth: (w: number) => void; invert?: boolean }) {
  return (
    <div
      className="splitter"
      onPointerDown={(e) => {
        const start = e.clientX;
        const startWidth = width;
        const target = e.currentTarget;
        target.setPointerCapture(e.pointerId);
        const move = (ev: PointerEvent) => onWidth(startWidth + (invert ? start - ev.clientX : ev.clientX - start));
        const up = () => {
          target.removeEventListener("pointermove", move);
          target.removeEventListener("pointerup", up);
        };
        target.addEventListener("pointermove", move);
        target.addEventListener("pointerup", up);
      }}
    />
  );
}

export default function App() {
  const [appVersion, setAppVersion] = useState<string | null>(null);
  useEffect(() => {
    getVersion()
      .then(setAppVersion)
      .catch(() => setAppVersion(null));
  }, []);
  const [tab, setTab] = useState<Tab>("Log");
  const [diffTabs, setDiffTabs] = useState<DiffTab[]>([]);
  const [historyTabs, setHistoryTabs] = useState<HistoryTab[]>([]);
  const [logTabs, setLogTabs] = useState<CiLogTab[]>([]);
  /** The Files tab is drawn once shown (then kept, as the Log is), and a file asked for from elsewhere. */
  const [filesSeen, setFilesSeen] = useState(false);
  const [filesRequest, setFilesRequest] = useState<FilesRequest | null>(null);
  const filesSeq = useRef(0);
  useEffect(() => {
    if (tab === "Files") setFilesSeen(true);
  }, [tab]);
  /** The CI tab, likewise drawn once shown; a pipeline or its setup asked for from elsewhere. */
  const [ciSeen, setCiSeen] = useState(false);
  const [ciRequest, setCiRequest] = useState<CiRequest | null>(null);
  const ciSeq = useRef(0);
  useEffect(() => {
    if (tab === "CI") setCiSeen(true);
  }, [tab]);
  const ciRequestDone = useCallback((seq: number) => setCiRequest((r) => (r?.seq === seq ? null : r)), []);
  /** The deploy dialog (phase 56), and how many deploys were sent, so the Log reads its targets again. */
  const [deployAsk, setDeployAsk] = useState<DeployAsk | null>(null);
  const deploySeq = useRef(0);
  const [deploys, setDeploys] = useState(0);
  /** The selected repo's usual deploy target, as the Log read it. */
  const [deployTarget, setDeployTarget] = useState<{ repo: string; target: string | null } | null>(null);
  const deploy = useCallback((commit: string, target: string | null) => setDeployAsk({ seq: ++deploySeq.current, commit, target }), []);
  /** The Woodpecker server whose token dialog is open, and what to do once a token is saved. */
  const [tokenFor, setTokenFor] = useState<{ server: TokenHost; then?: () => void } | null>(null);
  const diffTabId = useRef(0);
  const [discovery, setDiscovery] = useState<Discovery | null>(null);
  const [repos, setRepos] = useState<Repo[] | null>(null);
  // Repos hidden from the rail (kept in the core's store, which leaves them out of its work).
  const [hidden, setHidden] = useState<Set<string>>(new Set());
  // Named groups of repos (kept in the core's store), and the one whose Stats are open.
  const [projects, setProjects] = useState<Project[]>([]);
  const [selectedProject, setSelectedProject] = useState<string | null>(() => localStorage.getItem(LAST_PROJECT));
  // Bumped when the refs of a repo of the open project move.
  const [projectVersion, setProjectVersion] = useState(0);
  const [scanError, setScanError] = useState<string | null>(null);
  const [selectedId, setSelectedId] = useState<string | null>(() => localStorage.getItem(LAST_REPO));
  // Bumped when the selected repo's refs move, so the log and the branch tree reload.
  const [version, setVersion] = useState(0);
  const [filter, setFilter] = useState<LogFilter>(() => {
    const last = localStorage.getItem(LAST_REPO);
    return { ...NO_FILTER, hidden: last ? loadHidden(last) : [], ...savedGraph() };
  });
  const [refs, setRefs] = useState<Refs | null>(null);
  const [refsError, setRefsError] = useState<string | null>(null);
  const [me, setMe] = useState<Identity | null>(null);
  const [jump, setJump] = useState<{ oid: string; name: string; seq: number } | null>(null);
  const [selection, setSelection] = useState<string[]>([]);
  const [railWidth, setRailWidth] = useWidth("rail", 210);
  const [treeWidth, setTreeWidth] = useWidth("branches", 160);
  // The branch panel starts folded into a strip: commits come first, branches on request.
  const [treeFolded, setTreeFolded] = useState(() => localStorage.getItem(TREE_FOLDED) !== "0");
  const foldTree = (folded: boolean) => {
    localStorage.setItem(TREE_FOLDED, folded ? "1" : "0");
    setTreeFolded(folded);
  };
  /** A branch highlighted in the graph: from the tree or a ref label's menu. */
  const [highlight, setHighlight] = useState<{ full: string; name: string; color: number } | null>(null);
  const [detailsWidth, setDetailsWidth] = useWidth("details", 360);
  const [statuses, setStatuses] = useState<Map<string, RepoStatus>>(new Map());
  const [schedule, setSchedule] = useState<ScheduleInfo | null>(null);
  // Bumped when the open repo's "new" marks were recounted without its refs moving (it was
  // opened), so the log fetches its rows again.
  const [marks, setMarks] = useState(0);
  // The operation being planned or run in the dialog.
  const [op, setOp] = useState<OpRequest | null>(null);
  /** "Compare with…" open for this branch. */
  const [comparing, setComparing] = useState<BranchRef | null>(null);
  const [ghStatus, setGhStatus] = useState<GithubStatus | null>(null);
  const [ghRepo, setGhRepo] = useState<GithubRepo | null>(null);
  const [ghDialog, setGhDialog] = useState(false);
  const [claudeStatus, setClaudeStatus] = useState<ClaudeStatus | null>(null);
  const [claudeDialog, setClaudeDialog] = useState(false);
  const [rootsDialog, setRootsDialog] = useState(false);
  const [themeDialog, setThemeDialog] = useState(false);
  const closeOp = useCallback(() => setOp(null), []);

  // "Go to anything": Ctrl+K anywhere, the K key whatever the keyboard layout; Ctrl+Shift+P opens
  // it as the command palette, with ">" typed. Dismissed, it gives the focus back to where it was.
  const [goTo, setGoTo] = useState(false);
  const [goToStart, setGoToStart] = useState({ text: "", seq: 0 });
  const goBack = useRef<HTMLElement | null>(null);
  const goToOpen = useRef(false);
  goToOpen.current = goTo;
  const openGoTo = useCallback((text: string) => {
    if (!goToOpen.current) goBack.current = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    setGoToStart((s) => ({ text, seq: s.seq + 1 }));
    setGoTo(true);
  }, []);
  useEffect(() => {
    const key = (e: KeyboardEvent) => {
      if (!(e.ctrlKey || e.metaKey) || e.altKey) return;
      const palette = e.shiftKey && (e.code === "KeyP" || e.key.toLowerCase() === "p");
      const anything = !e.shiftKey && (e.code === "KeyK" || e.key.toLowerCase() === "k");
      if (!palette && !anything) return;
      e.preventDefault();
      const box = document.querySelector<HTMLInputElement>(".goto-search input");
      if (goToOpen.current && box && box.value.startsWith(">") === palette) {
        box.select();
        return;
      }
      openGoTo(palette ? ">" : "");
    };
    window.addEventListener("keydown", key, true);
    return () => window.removeEventListener("keydown", key, true);
  }, [openGoTo]);
  /** The shortcut sheet (F1), the panes hidden for the tabs (Ctrl+Shift+F12), a tab's right-click menu. */
  const [sheet, setSheet] = useState(false);
  const closeSheet = useCallback(() => setSheet(false), []);
  const [maximized, setMaximized] = useState(false);
  const [tabMenu, setTabMenu] = useState<{ x: number; y: number; tab: Tab } | null>(null);
  const [markPrompt, setMarkPrompt] = useState<{ mode: "set" | "go"; oid?: string } | null>(null);
  const [bookmarkList, setBookmarkList] = useState(false);
  useEffect(() => {
    if (!tabMenu) return;
    const close = () => setTabMenu(null);
    const escape = (e: KeyboardEvent) => e.key === "Escape" && close();
    document.addEventListener("mousedown", close);
    document.addEventListener("keydown", escape);
    window.addEventListener("blur", close);
    return () => {
      document.removeEventListener("mousedown", close);
      document.removeEventListener("keydown", escape);
      window.removeEventListener("blur", close);
    };
  }, [tabMenu]);
  const closeGoTo = useCallback((picked: boolean) => {
    setGoTo(false);
    const back = goBack.current;
    goBack.current = null;
    if (!picked && back?.isConnected) back.focus();
    else if (picked && document.activeElement instanceof HTMLElement) document.activeElement.blur();
  }, []);

  const putStatus = useCallback(
    (s: RepoStatus) =>
      setStatuses((prev) => {
        const next = new Map(prev);
        next.set(s.id, s);
        return next;
      }),
    [],
  );

  // Unread counts and fetch state: what the core has so far, then every change.
  useEffect(() => {
    const status = listen<RepoStatus>("repo-status", (event) => putStatus(event.payload));
    const info = listen<ScheduleInfo>("schedule", (event) => setSchedule(event.payload));
    invoke<RepoStatus[]>("repo_statuses").then((all) =>
      setStatuses((prev) => {
        // Events may have brought newer ones already.
        const next = new Map(prev);
        for (const s of all) if (!next.has(s.id)) next.set(s.id, s);
        return next;
      }),
    );
    invoke<ScheduleInfo>("schedule_info").then((i) => setSchedule((prev) => prev ?? i));
    return () => {
      status.then((stop) => stop());
      info.then((stop) => stop());
    };
  }, [putStatus]);

  const reposRef = useRef<Repo[] | null>(null);
  reposRef.current = repos;
  const hiddenRef = useRef(hidden);
  hiddenRef.current = hidden;
  const selectedRef = useRef<string | null>(null);
  selectedRef.current = selectedId;
  // The open project's repo ids, for the repo-changed listener.
  const projectReposRef = useRef<string[]>([]);
  projectReposRef.current = projects.find((p) => p.name === selectedProject)?.repos ?? [];

  const refresh = useCallback((repo: Repo) => {
    invoke<Repo>("refresh_repo", { path: repo.path })
      .then((fresh) => setRepos((prev) => prev && prev.map((r) => (r.id === repo.id ? { ...fresh, id: repo.id } : r))))
      .catch(() => {
        /* the repo may be mid-operation; the next change event retries */
      });
  }, []);

  const scan = useCallback(() => {
    setRepos(null);
    setScanError(null);
    invoke<Discovery>("discover")
      .then((d) => {
        const hide = new Set(d.hidden);
        setDiscovery(d);
        setHidden(hide);
        setProjects(d.projects);
        // A project reopened from last time must still be there.
        setSelectedProject((p) => (p && d.projects.some((x) => x.name === p) ? p : null));
        setRepos(d.repos);
        // The scan skips `git status`; fill in the dirty markers repo by repo (not of hidden ones).
        d.repos.filter((r) => !r.error && !hide.has(r.id)).forEach(refresh);
      })
      .catch((e) => setScanError(String(e)));
  }, [refresh]);

  useEffect(scan, [scan]);

  // Repos whose refs moved since the log last read them. The log keeps each repo's view, so a
  // repo fetched while another was open is read again when it is opened, not shown as it was.
  const movedRef = useRef(new Set<string>());
  const takeMoved = useCallback((id: string) => movedRef.current.delete(id), []);

  useEffect(() => {
    const unlisten = listen<string[]>("repo-changed", (event) => {
      for (const id of event.payload) {
        movedRef.current.add(id);
        const repo = reposRef.current?.find((r) => r.id === id);
        if (repo && (!hiddenRef.current.has(id) || id === selectedRef.current)) refresh(repo);
        if (id === selectedRef.current) setVersion((v) => v + 1);
        if (projectReposRef.current.includes(id)) setProjectVersion((v) => v + 1);
      }
    });
    return () => {
      unlisten.then((stop) => stop());
    };
  }, [refresh]);

  const selected = repos?.find((r) => r.id === selectedId) ?? null;
  const repoBookmarks = useBookmarks(selected && !selected.error ? selected.id : null);
  const selectedPath = selected && !selected.error ? selected.path : null;

  // Claude Code: installed and signed in? Once; its dialog looks again.
  useEffect(() => {
    invoke<ClaudeStatus>("claude_status")
      .then(setClaudeStatus)
      .catch(() => {});
  }, []);

  // GitHub: whether it is connected (once; the dialog changes it), and the open repo there.
  useEffect(() => {
    invoke<GithubStatus>("github_status")
      .then(setGhStatus)
      .catch(() => {});
  }, []);
  useEffect(() => {
    setGhRepo(null);
    if (!selectedPath) return;
    let cancelled = false;
    invoke<GithubRepo | null>("github_repo", { path: selectedPath })
      .then((r) => !cancelled && setGhRepo(r))
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, [selectedPath]);
  const github = ghStatus?.connected ? ghRepo : null;

  // Branch tree refs: on opening a repo and whenever its refs move.
  useEffect(() => {
    if (!selectedPath) return;
    let cancelled = false;
    invoke<Refs>("repo_refs", { path: selectedPath })
      .then((r) => {
        if (cancelled) return;
        setRefs(r);
        setRefsError(null);
      })
      .catch((e) => !cancelled && setRefsError(String(e)));
    return () => {
      cancelled = true;
    };
  }, [selectedPath, version]);

  useEffect(() => {
    if (!selectedPath) return;
    let cancelled = false;
    setMe(null);
    invoke<Identity>("repo_identity", { path: selectedPath })
      .then((m) => !cancelled && setMe(m))
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, [selectedPath]);

  // Opening a repo marks what arrived since it was last opened and clears its badge.
  const selectedRepoId = selectedPath ? selected?.id : null;
  const markOpen = useCallback(
    (id: string, path: string, isCancelled: () => boolean = () => false) => {
      invoke<RepoStatus>("unread_open", { id, path })
        .then((s) => {
          if (isCancelled()) return;
          putStatus(s);
          setMarks((m) => m + 1);
        })
        .catch(() => {
          /* no origin refs to read; nothing is marked */
        });
    },
    [putStatus],
  );
  useEffect(() => {
    if (!selectedPath || !selectedRepoId) return;
    let cancelled = false;
    markOpen(selectedRepoId, selectedPath, () => cancelled);
    return () => {
      cancelled = true;
    };
  }, [selectedRepoId, selectedPath, markOpen]);

  const fetchRepos = useCallback((ids: string[] | null) => {
    invoke("fetch_repos", { ids });
  }, []);

  const hideRepo = useCallback(
    (repo: Repo, hide: boolean) => {
      invoke("set_hidden", { id: repo.id, hidden: hide })
        .then(() => {
          setHidden((prev) => {
            const next = new Set(prev);
            if (hide) next.add(repo.id);
            else next.delete(repo.id);
            return next;
          });
          // Shown again: its dirty markers were not kept up to date while it was hidden.
          if (!hide) refresh(repo);
        })
        .catch(() => {});
    },
    [refresh],
  );

  const markRead = useCallback(
    (repo: Repo) => {
      invoke<RepoStatus>("unread_mark_read", { id: repo.id, path: repo.path })
        .then(putStatus)
        .catch(() => {});
    },
    [putStatus],
  );

  /** Opens a repo; `fresh` starts it over (no filter, no selection) even when it is open already. */
  const open = (repo: Repo, fresh = false) => {
    const fromProject = selectedProject !== null;
    if (fromProject) {
      setSelectedProject(null);
      localStorage.removeItem(LAST_PROJECT);
    }
    // The tab shown stays when another repo opens (its Files, its CI…); only the tabs of the repo
    // left behind (diffs, histories, CI logs) give way to the Log.
    const kept: Tab = !repo.error && (TABS as readonly string[]).includes(tab) ? tab : "Log";
    if (repo.id === selectedId && !fresh) {
      // Clicking the open repo again opens it again: what was new is now seen.
      if (!repo.error) markOpen(repo.id, repo.path);
      if (fromProject) setTab(kept);
      return;
    }
    localStorage.setItem(LAST_REPO, repo.id);
    setSelectedId(repo.id);
    setOp(null);
    setFilter({ ...NO_FILTER, hidden: loadHidden(repo.id), ...savedGraph() });
    setHighlight(null);
    setRefs(null);
    setSelection([]);
    setJump(null);
    // Back and Forward start again with the repo: their places are its commits and tabs.
    places.current = { list: [], at: -1 };
    arriving.current = null;
    // Diffs, histories and CI logs belong to the repo they were opened in.
    setDiffTabs([]);
    setHistoryTabs([]);
    setLogTabs([]);
    setFilesRequest(null);
    setFilesSeen(kept === "Files");
    setCiRequest(null);
    setCiSeen(kept === "CI");
    setTab(kept);
  };

  /** Opens a project's Stats: its repos counted together. The Log stays per repo. */
  const selectProject = (name: string) => {
    setSelectedProject(name);
    localStorage.setItem(LAST_PROJECT, name);
    setOp(null);
    if (tab !== "Console") setTab("Stats");
  };

  const saveProjects = useCallback((next: Project[], renamed?: { from: string; to: string }) => {
    invoke<Project[]>("save_projects", { projects: next })
      .then((saved) => {
        setProjects(saved);
        // The open project follows a rename, and closes when deleted.
        setSelectedProject((p) => {
          const name = p && renamed && p === renamed.from ? renamed.to : p;
          const kept = name && saved.some((x) => x.name === name) ? name : null;
          if (kept) localStorage.setItem(LAST_PROJECT, kept);
          else localStorage.removeItem(LAST_PROJECT);
          return kept;
        });
      })
      .catch(() => {});
  }, []);

  /** Opens a comparison's tab at `file`, or at the file whose path is `want` once the list is read. */
  const openDiff = useCallback((spec: DiffSpec, file: FileChange | null, label: string, want: string | null = null) => {
    const key = JSON.stringify(spec);
    setDiffTabs((tabs) => {
      const same = tabs.find((t) => JSON.stringify(t.spec) === key);
      if (same) {
        setTab(`diff:${same.id}`);
        return tabs.map((t) => (t.id === same.id ? { ...t, file: file ?? (want ? null : t.file), want } : t));
      }
      const id = ++diffTabId.current;
      setTab(`diff:${id}`);
      return [...tabs, { id, spec, file, want, label }].slice(-MAX_DIFF_TABS);
    });
  }, []);

  /** A blamed line's commit as its own diff tab, at the file as that commit named it. */
  const openBlamed = useCallback(
    (c: BlameCommit) => openDiff({ kind: "commits", oids: [c.oid] }, null, `${c.oid.slice(0, 8)} ${c.summary}`, c.path),
    [openDiff],
  );

  /**
   * A file's history up to `rev` in its own tab, or with `lines` the history of those lines; the
   * same file, lines and revision again go back to their tab.
   */
  const openHistory = useCallback((path: string, rev: string, lines: [number, number] | null = null) => {
    setHistoryTabs((tabs) => {
      const same = tabs.find((t) => t.path === path && t.rev === rev && (t.lines?.join() ?? "") === (lines?.join() ?? ""));
      if (same) {
        setTab(`history:${same.id}`);
        return tabs;
      }
      const id = ++diffTabId.current;
      setTab(`history:${id}`);
      return [...tabs, { id, path, rev, lines }].slice(-MAX_DIFF_TABS);
    });
  }, []);
  const openLineHistory = useCallback(
    (path: string, rev: string, from: number, to: number) => openHistory(path, rev, [from, to]),
    [openHistory],
  );

  /** A file in the Files tab, at a revision (null: the checked-out branch) and a line. */
  const openFile = useCallback((path: string, rev: string | null, line = 1) => {
    setFilesRequest({ rev, path, line, seq: ++filesSeq.current });
    setTab("Files");
  }, []);
  const filesRequestDone = useCallback((seq: number) => setFilesRequest((r) => (r?.seq === seq ? null : r)), []);

  /** A check's log in its own tab; the same check of the same commit goes back to its tab. */
  const openLog = useCallback((log: LogRef) => {
    setLogTabs((tabs) => {
      const same = tabs.find((t) => t.log.oid === log.oid && t.log.check.name === log.check.name);
      if (same) {
        setTab(`log:${same.id}`);
        return tabs;
      }
      const id = ++diffTabId.current;
      setTab(`log:${id}`);
      return [...tabs, { id, log }].slice(-MAX_DIFF_TABS);
    });
  }, []);
  const onDeployTarget = useCallback((repo: string, target: string | null) => setDeployTarget({ repo, target }), []);
  // A deploy dialog belongs to the repo it was opened on.
  useEffect(() => setDeployAsk(null), [selectedId]);
  const openCi = useCallback((p: { host: string; repo: number; number: number }) => {
    setCiRequest({ ...p, seq: ++ciSeq.current });
    setTab("CI");
  }, []);
  const ciActions: CiLogActions = useMemo(
    () => ({ openLog, addToken: (server: TokenHost, then?: () => void) => setTokenFor({ server, then }), openCi, deploy }),
    [openLog, openCi, deploy],
  );

  const closeLog = (id: number) => {
    setLogTabs((tabs) => tabs.filter((t) => t.id !== id));
    if (tab === `log:${id}`) setTab("Log");
  };

  const closeHistory = (id: number) => {
    setHistoryTabs((tabs) => tabs.filter((t) => t.id !== id));
    if (tab === `history:${id}`) setTab("Log");
  };

  const closeDiff = (id: number) => {
    setDiffTabs((tabs) => tabs.filter((t) => t.id !== id));
    if (tab === `diff:${id}`) setTab("Log");
  };

  const setDiffFile = useCallback((id: number, file: FileChange) => {
    setDiffTabs((tabs) => tabs.map((t) => (t.id === id ? { ...t, file } : t)));
  }, []);

  /** A comparison switched to the other kind or swapped: the same tab, the same file if the new list has it. */
  const setDiffSpec = useCallback((id: number, spec: DiffSpec) => {
    setDiffTabs((tabs) => tabs.map((t) => (t.id === id ? { ...t, spec, label: specLabel(spec), file: null, want: t.file?.path ?? t.want ?? null } : t)));
  }, []);

  /** A file compared at two revisions (the Files tab's "Compare with…", a history's two rows): every difference, opened at the file. */
  const onCompareFile = useCallback(
    (from: string, to: string, path: string) => {
      const spec: DiffSpec = { kind: "between", from, to };
      openDiff(spec, null, specLabel(spec), path);
    },
    [openDiff],
  );

  /** Two revisions compared: all differences from the left to the right. */
  const onBetween = useCallback((from: string, to: string) => {
    const spec: DiffSpec = { kind: "between", from, to };
    openDiff(spec, null, specLabel(spec));
  }, [openDiff]);

  // The open project's repos the rail shows; with none, the open repo is shown instead.
  const project = projects.find((p) => p.name === selectedProject) ?? null;
  const projectRepos = project && repos ? repos.filter((r) => project.repos.includes(r.id) && !r.error && !hidden.has(r.id)) : [];
  const projectScope: StatsScope | null =
    project && projectRepos.length > 0 ? { id: `project:${project.name}`, name: project.name, repos: projectRepos, project: true } : null;

  const diffActive = (tab.startsWith("diff:") || tab.startsWith("history:")) && !projectScope;
  // A Diff tab, the Files, CI and Stats tabs take the details column too: the details
  // describe the log's selection. A project has no log of its own.
  const wide = diffActive || tab === "Files" || tab === "CI" || tab === "Stats" || projectScope !== null;

  // The tabs in the bar's order. The diff, history and CI log tabs close; Log, Files, Stats and
  // Console stay.
  const tabOrder: Tab[] = projectScope
    ? [...TABS]
    : [...TABS, ...diffTabs.map((t): Tab => `diff:${t.id}`), ...historyTabs.map((t): Tab => `history:${t.id}`), ...logTabs.map((t): Tab => `log:${t.id}`)];
  const closeTab = (t: Tab) => {
    const [kind, id] = t.split(":");
    if (kind === "diff") closeDiff(Number(id));
    else if (kind === "history") closeHistory(Number(id));
    else if (kind === "log") closeLog(Number(id));
  };
  /** Closes every closable tab but `keep`, which is then shown; with none, the Log is shown if the open tab closed. */
  const closeTabs = (keep: Tab | null) => {
    setDiffTabs((ts) => ts.filter((t) => `diff:${t.id}` === keep));
    setHistoryTabs((ts) => ts.filter((t) => `history:${t.id}` === keep));
    setLogTabs((ts) => ts.filter((t) => `log:${t.id}` === keep));
    setTab(keep ?? (closable(tab) ? "Log" : tab));
  };
  const cycleTab = (by: 1 | -1) => {
    const i = tabOrder.indexOf(tab);
    setTab(tabOrder[(Math.max(i, 0) + by + tabOrder.length) % tabOrder.length]);
  };
  const openTabMenu = (e: ReactMouseEvent, t: Tab) => {
    e.preventDefault();
    setTabMenu({ x: e.clientX, y: e.clientY, tab: t });
  };
  /** A middle click closes a tab; its mouse-down would start the webview's scrolling. */
  const middle = (t: Tab) => ({
    onMouseDown: (e: ReactMouseEvent) => e.button === 1 && e.preventDefault(),
    onAuxClick: (e: ReactMouseEvent) => e.button === 1 && closeTab(t),
    onContextMenu: (e: ReactMouseEvent) => openTabMenu(e, t),
  });
  const keyActs = useRef({ closeTab, cycleTab, tab });
  keyActs.current = { closeTab, cycleTab, tab };
  /** The bookmark keys' actions, set once the render has them all. */
  const bmKeys = useRef<{ toggle: () => void; prompt: (mode: "set" | "go") => void; list: () => void; go: (mark: string) => void } | null>(null);
  // F1 or ? the sheet; Ctrl+= Ctrl+- Ctrl+0 the interface size; Ctrl+W, Ctrl+Tab and
  // Ctrl+Shift+Tab the tabs; Ctrl+Shift+F12 maximize, as JetBrains' "Hide all tool windows".
  // Bookmarks: F11, Ctrl+F11 or m, Shift+F11, Ctrl+1 to 9 and '.
  useEffect(() => {
    const key = (e: KeyboardEvent) => {
      const ctrl = (e.ctrlKey || e.metaKey) && !e.altKey;
      const plain = !e.ctrlKey && !e.metaKey && !e.altKey;
      const a = keyActs.current;
      const bm = bmKeys.current;
      if ((e.key === "F1" && !ctrl && !e.altKey) || (e.key === "?" && !ctrl && !e.altKey && !typing(e.target))) {
        e.preventDefault();
        setSheet(true);
      } else if (e.key === "F11" && bm && !e.altKey) {
        e.preventDefault();
        if (e.shiftKey) bm.list();
        else if (ctrl) bm.prompt("set");
        else bm.toggle();
      } else if (plain && !e.shiftKey && (e.key === "m" || e.code === "KeyM") && bm && !typing(e.target)) {
        bm.prompt("set");
      } else if (plain && (e.key === "'" || e.code === "Quote") && !e.shiftKey && bm && !typing(e.target)) {
        e.preventDefault();
        bm.prompt("go");
      } else if (!ctrl) {
        return;
      } else if (!e.shiftKey && /^Digit[1-9]$/.test(e.code) && bm) {
        e.preventDefault();
        bm.go(e.code.slice(5));
      } else if (e.key === "F12" && e.shiftKey) {
        e.preventDefault();
        setMaximized((m) => !m);
      } else if (e.key === "Tab") {
        e.preventDefault();
        a.cycleTab(e.shiftKey ? -1 : 1);
      } else if (e.code === "Equal" || e.code === "NumpadAdd" || e.key === "=" || e.key === "+") {
        e.preventDefault();
        zoom(getSettings().uiSize + 1);
      } else if (e.shiftKey) {
        return;
      } else if (e.code === "Minus" || e.code === "NumpadSubtract" || e.key === "-") {
        e.preventDefault();
        zoom(getSettings().uiSize - 1);
      } else if (e.code === "Digit0" || e.code === "Numpad0") {
        e.preventDefault();
        zoom(SIZE_DEFAULT);
      } else if (e.code === "KeyW" || e.key.toLowerCase() === "w") {
        e.preventDefault();
        if (closable(a.tab)) a.closeTab(a.tab);
      }
    };
    window.addEventListener("keydown", key);
    return () => window.removeEventListener("keydown", key);
  }, []);
  const compareBase = COMPARE_BASES.map((b) => refs?.refs.find((r) => r.full === b)).find((r) => r !== undefined) ?? null;
  const onCompare = useCallback(
    (head: BranchRef) => {
      if (!compareBase) return;
      openDiff({ kind: "compare", base: compareBase.full, head: head.full }, null, `${compareBase.name}...${head.name}`);
    },
    [compareBase, openDiff],
  );

  const showPath = useCallback((path: string) => {
    setFilter((f) => ({ ...f, paths: [path] }));
    setTab("Log");
  }, []);

  const showAuthor = useCallback((name: string) => {
    setFilter((f) => ({ ...f, users: [name] }));
    setTab("Log");
  }, []);

  // Jumps are numbered app-wide: opening another repo clears the jump, and its next one is new.
  const jumpSeq = useRef(0);
  const onJump = useCallback((oid: string, name: string) => {
    setTab("Log");
    setJump({ oid, name, seq: ++jumpSeq.current });
  }, []);

  // Back and Forward (PyCharm's Ctrl+Alt+← →, VS Code's Alt+← →, Vim's Ctrl+O and Ctrl+I, the
  // mouse's side buttons) through places: a tab and, in the Log, the selected commit. Stepping
  // through the Log moves the current place instead of adding one, as Vim's jump list does.
  const places = useRef<{ list: Place[]; at: number }>({ list: [], at: -1 });
  /** The place Back or Forward is going to: what arrives meanwhile is that, not a new place. */
  const arriving = useRef<{ place: Place; until: number } | null>(null);
  const visit = useCallback((p: Place, step: boolean) => {
    const h = places.current;
    const going = arriving.current;
    if (going && Date.now() < going.until) {
      if (going.place.tab === p.tab && (p.tab !== "Log" || going.place.oid === p.oid)) arriving.current = null;
      return;
    }
    arriving.current = null;
    const now = h.list[h.at];
    if (now && now.tab === p.tab && now.oid === p.oid) return;
    if (now && step && now.tab === "Log" && p.tab === "Log") {
      h.list[h.at] = p;
      return;
    }
    h.list = [...h.list.slice(0, h.at + 1), p].slice(-MAX_PLACES);
    h.at = h.list.length - 1;
  }, []);
  const selectionRef = useRef(selection);
  selectionRef.current = selection;
  useEffect(() => visit({ tab, oid: tab === "Log" ? (selectionRef.current[0] ?? null) : null }, false), [tab, visit]);
  const tabRef = useRef(tab);
  tabRef.current = tab;
  const onLogSelect = useCallback(
    (oids: string[], stepped: boolean) => {
      setSelection(oids);
      if (tabRef.current === "Log") visit({ tab: "Log", oid: oids[0] ?? null }, stepped);
    },
    [visit],
  );
  /** Whether a place's tab is still open. */
  const openTabs = useRef(new Set<string>());
  openTabs.current = new Set<string>([
    ...TABS,
    ...diffTabs.map((t) => `diff:${t.id}`),
    ...historyTabs.map((t) => `history:${t.id}`),
    ...logTabs.map((t) => `log:${t.id}`),
  ]);
  const goPlace = useCallback((by: -1 | 1) => {
    const h = places.current;
    let i = h.at + by;
    while (i >= 0 && i < h.list.length && !openTabs.current.has(h.list[i].tab)) i += by;
    if (i < 0 || i >= h.list.length) return;
    h.at = i;
    const p = h.list[i];
    arriving.current = { place: p, until: Date.now() + 1500 };
    setTab(p.tab as Tab);
    if (p.tab === "Log" && p.oid && p.oid !== selectionRef.current[0]) setJump({ oid: p.oid, name: p.oid.slice(0, 8), seq: ++jumpSeq.current });
    else if (p.tab === tabRef.current) arriving.current = null;
  }, []);
  useEffect(() => {
    const typing = (t: EventTarget | null) => t instanceof HTMLElement && (t.tagName === "INPUT" || t.tagName === "TEXTAREA" || t.isContentEditable);
    const key = (e: KeyboardEvent) => {
      const arrows = (e.key === "ArrowLeft" || e.key === "ArrowRight") && e.altKey && !e.shiftKey && !e.metaKey;
      // Ctrl+O and Ctrl+I by their keys' places, so any keyboard layout has them.
      const vim = e.ctrlKey && !e.altKey && !e.shiftKey && !e.metaKey && (e.code === "KeyO" || e.code === "KeyI") && !typing(e.target);
      if (!arrows && !vim) return;
      // Alt+← in a text box moves by words elsewhere; here it is Back everywhere but there.
      if (arrows && !e.ctrlKey && typing(e.target)) return;
      e.preventDefault();
      goPlace(e.key === "ArrowLeft" || e.code === "KeyO" ? -1 : 1);
    };
    // The mouse's back and forward buttons: the webview would otherwise go through its own history.
    const button = (e: MouseEvent) => {
      if (e.button !== 3 && e.button !== 4) return;
      e.preventDefault();
      if (e.type === "mouseup") goPlace(e.button === 3 ? -1 : 1);
    };
    window.addEventListener("keydown", key);
    window.addEventListener("mousedown", button);
    window.addEventListener("mouseup", button);
    return () => {
      window.removeEventListener("keydown", key);
      window.removeEventListener("mousedown", button);
      window.removeEventListener("mouseup", button);
    };
  }, [goPlace]);

  /**
   * A commit in a repo's log, from Stats: the repo is opened first when it is not open. From a
   * project it opens fresh, so a filter left from earlier cannot hide the commit.
   */
  const jumpIn = (repo: Repo, oid: string, name: string) => {
    if (selectedProject) open(repo, true);
    else if (repo.id !== selectedId) open(repo);
    onJump(oid, name);
  };

  /** A repo's log filtered to a path, from Stats. */
  const showPathIn = (repo: Repo, path: string) => {
    if (selectedProject) open(repo, true);
    else if (repo.id !== selectedId) open(repo);
    showPath(path);
  };

  /** A worktree's uncommitted changes, in a tab of its repo kept up to date. */
  const openChanges = (repo: Repo, wt: Worktree) => {
    if (selectedProject) open(repo, true);
    else if (repo.id !== selectedId) open(repo);
    openDiff({ kind: "worktree", path: wt.path }, null, `Changes: ${wt.name}${wt.branch ? ` (${wt.branch})` : ""}`);
  };

  /** A file's history from Stats: its repo is opened first when it is not open. */
  const showHistoryIn = (repo: Repo, path: string, rev: string) => {
    if (selectedProject) open(repo, true);
    else if (repo.id !== selectedId) open(repo);
    openHistory(path, rev);
  };

  /** A file in the Files tab from Stats, at a revision: its repo is opened first when it is not open. */
  const openFileIn = (repo: Repo, path: string, rev: string) => {
    if (selectedProject) open(repo, true);
    else if (repo.id !== selectedId) open(repo);
    openFile(path, rev);
  };

  // Hidden branches are kept per repo.
  const hiddenJson = JSON.stringify(filter.hidden);
  useEffect(() => {
    if (selectedId) localStorage.setItem(hiddenKey(selectedId), hiddenJson);
  }, [selectedId, hiddenJson]);

  const branchActions: BranchActions = {
    compareBase: compareBase?.name ?? null,
    onJump,
    onFilterBranch: (full) => setFilter((f) => ({ ...f, branches: [full] })),
    onCompare,
    onCompareWith: setComparing,
    onBetween,
    onOperation: setOp,
    // Clicking the highlighted branch again clears it; another shows its tip too.
    onHighlight: (ref) => {
      if (highlight?.full === ref.full) {
        setHighlight(null);
        return;
      }
      setHighlight({ full: ref.full, name: ref.name, color: colorId(ref.name, ref.kind) });
      onJump(ref.oid, ref.name);
    },
    onHide: (fulls) => setFilter((f) => ({ ...f, hidden: [...new Set([...f.hidden, ...fulls])] })),
  };
  const treeColumn = treeFolded ? 22 : treeWidth;

  // "Go to anything": repos, projects and the open repo's branches and tags (its files and
  // commits are the box's own). Built while the box is open; picks call the latest actions.
  const goActions = useRef({ open, selectProject, jumpIn, showHistoryIn });
  goActions.current = { open, selectProject, jumpIn, showHistoryIn };
  const goItems: GoItem[] = useMemo(() => {
    if (!goTo) return [];
    // A repo's folder under its root, when that says more than its name; the whole path elsewhere.
    const roots = (discovery?.roots ?? []).map((root) => root.replace(/[\\/]+$/, ""));
    const where = (r: Repo): string | undefined => {
      if (r.error) return "cannot be read";
      const root = roots.find((x) => r.path.length > x.length + 1 && r.path.slice(0, x.length).toLowerCase() === x.toLowerCase() && "\\/".includes(r.path[x.length]));
      if (!root) return r.path.length > 60 ? `…${r.path.slice(-59)}` : r.path;
      const under = r.path.slice(root.length + 1);
      return under === r.name ? undefined : under;
    };
    const items: GoItem[] = [];
    for (const r of repos ?? []) {
      if (hidden.has(r.id)) continue;
      items.push({ key: `repo:${r.id}`, kind: "repo", label: r.name, detail: where(r), run: () => goActions.current.open(r) });
    }
    for (const p of projects) {
      const n = p.repos.length;
      items.push({ key: `project:${p.name}`, kind: "project", label: p.name, detail: `${n} repo${n === 1 ? "" : "s"}`, run: () => goActions.current.selectProject(p.name) });
    }
    if (selected && !selected.error && refs) {
      for (const r of refs.refs) {
        if ((r.kind !== "local" && r.kind !== "remote" && r.kind !== "tag") || r.name.endsWith("/HEAD")) continue;
        items.push({
          key: `ref:${selected.id}:${r.full}`,
          kind: r.kind === "local" ? "branch" : r.kind,
          label: r.name,
          detail: r.current ? "checked out" : r.worktree ? `checked out in ${r.worktree.split(/[\\/]/).pop()}` : undefined,
          run: () => goActions.current.jumpIn(selected, r.oid, r.name),
        });
      }
    }
    if (selected && !selected.error) {
      for (const b of sorted(repoBookmarks)) {
        const name = b.mark ? `bookmark ${b.mark}` : b.oid.slice(0, 8);
        items.push({
          key: `bookmark:${selected.id}:${b.oid}`,
          kind: "bookmark",
          label: `${b.mark ? `${b.mark} ` : ""}${b.subject || b.oid.slice(0, 8)}`,
          detail: b.oid.slice(0, 8),
          run: () => goActions.current.jumpIn(selected, b.oid, name),
        });
      }
    }
    return items;
  }, [goTo, repos, hidden, projects, selected, refs, discovery, repoBookmarks]);

  // Bookmarks on the open repo's commits: F11 on the selected one, a letter or digit with
  // Ctrl+F11 or m, ' or Ctrl+digit to go to one, Shift+F11 to list them.
  const bmRepo = selected && !selected.error && !projectScope ? selected : null;
  const fillSubject = (repo: Repo, oid: string) =>
    invoke<CommitDetails[]>("commit_details", { path: repo.path, oids: [oid] })
      .then(([d]) => d && setSubject(repo.id, oid, d.message.split("\n")[0]))
      .catch(() => {});
  const goBookmark = (mark: string) => {
    const b = bmRepo && byMark(bmRepo.id, mark);
    if (b) onJump(b.oid, `bookmark ${mark}`);
  };
  bmKeys.current = bmRepo
    ? {
        toggle: () => {
          const oid = selection[0];
          if (tab !== "Log" || !oid) return;
          toggleBookmark(bmRepo.id, oid, "");
          fillSubject(bmRepo, oid);
        },
        prompt: (mode) => {
          if (mode === "set" && (tab !== "Log" || !selection[0])) return;
          setMarkPrompt({ mode, oid: mode === "set" ? selection[0] : undefined });
        },
        list: () => setBookmarkList(true),
        go: goBookmark,
      }
    : null;

  // The command palette's entries, built when the box opens; each runs after the box closed.
  const code = useCodePrefs();
  const cmdActs = useRef({ closeTab, closeTabs, cycleTab, goPlace, fetchRepos, scan, foldTree, tab, treeFolded, maximized, uiSize: 13 });
  cmdActs.current = { closeTab, closeTabs, cycleTab, goPlace, fetchRepos, scan, foldTree, tab, treeFolded, maximized, uiSize: getSettings().uiSize };
  const commands: GoItem[] = useMemo(() => {
    if (!goTo) return [];
    const a = cmdActs.current;
    const repoOpen = !!selected && !selected.error && !projectScope;
    const list: [id: string, label: string, keys: string | undefined, run: () => void][] = [];
    const add = (id: string, label: string, keys: string | undefined, run: () => void) => list.push([id, label, keys, run]);
    /** A command of a view that is drawn only once shown: shown first, then asked. */
    const later = (show: Tab, id: string) => () => {
      setTab(show);
      window.setTimeout(() => sendCommand(id), 150);
    };

    add("anything", "Go to anything", "Ctrl+K", () => openGoTo(""));
    add("sheet", "Keyboard shortcuts", "F1", () => setSheet(true));
    for (const t of TABS) add(`tab.${t}`, t === "Stats" ? "Show Stats" : `Show the ${t === "Files" ? "Files tab" : t}`, undefined, () => setTab(t));
    if (repoOpen) {
      add("files.grep", "Find in files", "Ctrl+Shift+F", later("Files", "files.grep"));
      add("files.filter", "Go to a file at the revision (filter the paths)", "Ctrl+P", later("Files", "files.filter"));
      const ignoredShown = localStorage.getItem(IGNORED_KEY) !== "0";
      add("files.ignored", ignoredShown ? "Files: hide the files git ignores" : "Files: show the files git ignores", undefined, later("Files", "files.ignored"));
      if (a.tab === "Files") {
        add("files.previous", "The file's previous revision", "Alt+,", () => sendCommand("files.previous"));
        add("files.next", "The file's next revision", "Alt+.", () => sendCommand("files.next"));
      }
    }
    add("back", "Back", "Alt+←", () => a.goPlace(-1));
    add("forward", "Forward", "Alt+→", () => a.goPlace(1));
    add("tab.next", "Next tab", "Ctrl+Tab", () => a.cycleTab(1));
    add("tab.previous", "Previous tab", "Ctrl+Shift+Tab", () => a.cycleTab(-1));
    if (closable(a.tab)) add("tab.close", "Close the tab", "Ctrl+W", () => a.closeTab(a.tab));
    if (tabOrder.some((t) => closable(t) && t !== a.tab)) add("tab.others", "Close the other tabs", undefined, () => a.closeTabs(closable(a.tab) ? a.tab : null));
    if (tabOrder.some(closable)) add("tab.all", "Close all tabs", undefined, () => a.closeTabs(null));
    add("maximize", a.maximized ? "Show the panes again" : "Maximize the tabs (hide the repos, branches and details)", "Ctrl+Shift+F12", () => setMaximized((m) => !m));
    add("branches", a.treeFolded ? "Show the branches" : "Hide the branches", undefined, () => a.foldTree(!a.treeFolded));

    add("zoom.in", `Zoom in: a larger interface (${a.uiSize} px now)`, "Ctrl+=", () => zoom(getSettings().uiSize + 1));
    add("zoom.out", `Zoom out: a smaller interface (${a.uiSize} px now)`, "Ctrl+−", () => zoom(getSettings().uiSize - 1));
    add("zoom.reset", `Zoom back to the default size (${SIZE_DEFAULT} px)`, "Ctrl+0", () => zoom(SIZE_DEFAULT));
    const mode = (m: ThemeMode, label: string) => add(`theme.${m}`, label, undefined, () => setSettings({ ...getSettings(), mode: m }));
    mode("dark", "Theme: dark");
    mode("light", "Theme: light");
    mode("system", "Theme: as the system");
    add("appearance", "Appearance: theme, fonts, size", undefined, () => setThemeDialog(true));
    add("syntax", code.syntax ? "Syntax colors off" : "Syntax colors on", undefined, () => setCodePrefs({ syntax: !code.syntax }));
    add("whitespace", code.whitespace ? "Hide spaces and tabs" : "Show spaces and tabs", undefined, () => setCodePrefs({ whitespace: !code.whitespace }));

    if (repoOpen) {
      const bm = bmKeys.current;
      if (a.tab === "Log" && selection[0]) {
        add("bookmark", "Bookmark the selected commit, or no longer", "F11", () => bm?.toggle());
        add("bookmark.mark", "Bookmark the selected commit with a letter or digit", "Ctrl+F11", () => bm?.prompt("set"));
      }
      add("bookmark.go", "Go to a bookmark by its letter or digit", "'", () => bm?.prompt("go"));
      add("bookmark.list", "Bookmarks", "Shift+F11", () => bm?.list());
    }
    add("fetch", "Fetch all repos", undefined, () => a.fetchRepos(null));
    add("rescan", "Rescan the root folders", undefined, () => a.scan());
    add("roots", "Root folders", undefined, () => setRootsDialog(true));
    add("github", "GitHub connection", undefined, () => setGhDialog(true));
    add("claude", "Claude Code connection", undefined, () => setClaudeDialog(true));

    if (repoOpen) {
      const view = loadView();
      const graph = (k: "firstParent" | "noMerges", turnOn: string, turnOff: string) =>
        add(`log.${k}`, `Log: ${filter[k] ? turnOff : turnOn}`, undefined, () => {
          setTab("Log");
          saveGraph({ [k]: !filter[k] });
          setFilter((f) => ({ ...f, [k]: !f[k] }));
        });
      graph("firstParent", "show first parent only", "show every parent");
      graph("noMerges", "leave merge commits out", "show merge commits");
      for (const [k, turnOn, turnOff] of VIEW_COMMANDS) {
        add(`log.view.${k}`, `Log: ${view[k] ? turnOff : turnOn}`, undefined, () => {
          setTab("Log");
          sendCommand(`log.view.${k}`);
        });
      }
    }
    if (repoOpen && (a.tab.startsWith("diff:") || a.tab.startsWith("history:"))) {
      add("diff.find", "Diff: find", "Ctrl+F", () => sendCommand("diff.find"));
      add("diff.next", "Diff: next change", "F7", () => sendCommand("diff.next"));
      add("diff.previous", "Diff: previous change", "Shift+F7", () => sendCommand("diff.previous"));
      add("diff.split", "Diff: side by side", undefined, () => sendCommand("diff.split"));
      add("diff.unified", "Diff: unified", undefined, () => sendCommand("diff.unified"));
      add("diff.collapse", "Diff: fold or unfold the unchanged lines", undefined, () => sendCommand("diff.collapse"));
      add("diff.blame", "Diff: blame on or off", undefined, () => sendCommand("diff.blame"));
      add("diff.ws.keep", "Diff: do not ignore whitespace", undefined, () => sendCommand("diff.ws.keep"));
      add("diff.ws.ignore", "Diff: ignore whitespace", undefined, () => sendCommand("diff.ws.ignore"));
      add("diff.ws.ignoreLines", "Diff: ignore whitespace and blank lines", undefined, () => sendCommand("diff.ws.ignoreLines"));
    }
    return list.map(([id, label, keys, run]) => ({ key: `command:${id}`, kind: "command", label, detail: keys, run }));
  }, [goTo]); // eslint-disable-line react-hooks/exhaustive-deps

  return (
    <CiLogContext.Provider value={ciActions}>
    <div
      className={maximized ? "app maximized" : "app"}
      style={{
        gridTemplateColumns: maximized
          ? "minmax(0, 1fr)"
          : wide
            ? `${railWidth}px 4px ${treeColumn}px 4px 1fr`
            : `${railWidth}px 4px ${treeColumn}px 4px 1fr 4px ${detailsWidth}px`,
      }}
    >
      {/* Maximized, the panes are hidden, not dropped, so they come back as they were. */}
      <div className="pane-group" hidden={maximized}>
      <RepoRail
        repos={repos}
        hidden={hidden}
        error={scanError}
        selectedId={selectedId}
        statuses={statuses}
        onSelect={open}
        onRescan={scan}
        onFetch={fetchRepos}
        onMarkRead={markRead}
        onChanges={openChanges}
        onHide={hideRepo}
        onCi={(repo) => {
          open(repo);
          setCiRequest({ setup: true, seq: ++ciSeq.current });
          setTab("CI");
        }}
        onRoots={() => setRootsDialog(true)}
        projects={projects}
        selectedProject={projectScope ? projectScope.name : null}
        onSelectProject={selectProject}
        onProjects={saveProjects}
      />
      <Splitter width={railWidth} onWidth={setRailWidth} />

      {treeFolded ? (
        <aside className="pane branches-strip">
          <button className="strip-button" title="Show the branches (right-clicking a ref label in the log gives the same menu)" onClick={() => foldTree(false)}>
            Branches
          </button>
        </aside>
      ) : selected && !selected.error && !projectScope ? (
        <BranchTree
          {...branchActions}
          repo={selected}
          refs={refs}
          me={me}
          error={refsError}
          filtered={filter.branches}
          highlighted={highlight?.full ?? null}
          onFold={() => foldTree(true)}
        />
      ) : (
        <section className="pane branches" />
      )}
      {treeFolded ? <div className="splitter" /> : <Splitter width={treeWidth} onWidth={setTreeWidth} />}
      </div>

      <main className="pane center">
        <nav className="tabs">
          {TABS.map((t) => (
            <button
              key={t}
              className={t === tab ? "tab active" : "tab"}
              onClick={() => setTab(t)}
              onDoubleClick={() => setMaximized((m) => !m)}
              onContextMenu={(e) => openTabMenu(e, t)}
            >
              {t}
            </button>
          ))}
          {projectScope && <span className="tab-scope">Project {projectScope.name}</span>}
          {!projectScope && diffTabs.map((t) => (
            <span key={t.id} className={tab === `diff:${t.id}` ? "tab diff active" : "tab diff"} title={t.label} {...middle(`diff:${t.id}`)}>
              <button className="tab-name" onClick={() => setTab(`diff:${t.id}`)} onDoubleClick={() => setMaximized((m) => !m)}>
                {diffTabTitle(t)}
              </button>
              <button className="tab-close" title="Close" onClick={() => closeDiff(t.id)}>
                ×
              </button>
            </span>
          ))}
          {!projectScope && historyTabs.map((t) => (
            <span
              key={t.id}
              className={tab === `history:${t.id}` ? "tab diff active" : "tab diff"}
              title={`${t.path}${t.lines ? `, lines ${t.lines[0]}–${t.lines[1]}` : ""} up to ${t.rev}`}
              {...middle(`history:${t.id}`)}
            >
              <button className="tab-name" onClick={() => setTab(`history:${t.id}`)} onDoubleClick={() => setMaximized((m) => !m)}>
                {historyTabTitle(t, historyTabs)}
              </button>
              <button className="tab-close" title="Close" onClick={() => closeHistory(t.id)}>
                ×
              </button>
            </span>
          ))}
          {!projectScope && logTabs.map((t) => (
            <span key={t.id} className={tab === `log:${t.id}` ? "tab diff active" : "tab diff"} title={`${t.log.check.name} on ${t.log.oid.slice(0, 8)}`} {...middle(`log:${t.id}`)}>
              <button className="tab-name" onClick={() => setTab(`log:${t.id}`)} onDoubleClick={() => setMaximized((m) => !m)}>
                {ciLogTabTitle(t, logTabs)}
              </button>
              <button className="tab-close" title="Close" onClick={() => closeLog(t.id)}>
                ×
              </button>
            </span>
          ))}
        </nav>
        {projectScope && (tab === "Log" || tab === "Files" || tab === "CI") && (
          <div className="placeholder">
            The {tab === "Log" ? "Log" : tab === "CI" ? "CI tab" : "Files tab"} is per repo; open one of {projectScope.name}'s:{" "}
            {projectScope.repos.map((r, i) => (
              <span key={r.id}>
                {i > 0 && ", "}
                <button className="link" onClick={() => open(r)}>
                  {r.name}
                </button>
              </span>
            ))}
            .
          </div>
        )}
        {selected && !selected.error ? (
          <div className="tab-body" hidden={tab !== "Log" || projectScope !== null}>
            <CatchUp repo={selected} marks={marks} claude={claudeStatus} onJump={onJump} />
            <LogView
              repo={selected}
              filter={filter}
              onFilter={setFilter}
              refs={refs}
              me={me}
              version={version}
              takeMoved={takeMoved}
              marks={marks}
              jump={jump}
              onSelect={onLogSelect}
              onOperation={setOp}
              github={github}
              highlight={highlight && { color: highlight.color, name: highlight.name }}
              onClearHighlight={() => setHighlight(null)}
              claude={claudeStatus}
              actions={branchActions}
              active={tab === "Log" && projectScope === null}
              deploys={deploys}
              onDeployTarget={onDeployTarget}
            />
          </div>
        ) : (
          (tab === "Log" || tab === "Files" || tab === "CI") && !projectScope && <div className="placeholder">{selected?.error ?? "Select a repository."}</div>
        )}
        {selected && !selected.error && filesSeen && (
          <div className="tab-body" hidden={tab !== "Files" || projectScope !== null}>
            <FilesView
              key={selected.id}
              repo={selected}
              refs={refs}
              version={version}
              active={tab === "Files" && projectScope === null}
              request={filesRequest}
              onRequestDone={filesRequestDone}
              github={ghRepo}
              onJump={onJump}
              onOpenCommit={openBlamed}
              onHistory={openHistory}
              onLineHistory={openLineHistory}
              onShowPath={showPath}
              onCompare={onCompareFile}
            />
          </div>
        )}
        {selected && !selected.error && ciSeen && (
          <div className="tab-body" hidden={tab !== "CI" || projectScope !== null}>
            <CiView
              key={selected.id}
              repo={selected}
              refs={refs}
              active={tab === "CI" && projectScope === null}
              request={ciRequest}
              onRequestDone={ciRequestDone}
              onJump={onJump}
              onOpenLog={openLog}
              onAddToken={ciActions.addToken}
              deployTarget={deployTarget?.repo === selected.id ? deployTarget.target : null}
              onDeploy={deploy}
            />
          </div>
        )}
        {selected && !selected.error && deployAsk && (
          <DeployDialog
            key={deployAsk.seq}
            repo={selected}
            refs={refs}
            ask={deployAsk}
            onDone={(started, message) => {
              setDeployAsk(null);
              setDeploys((d) => d + 1);
              setCiRequest({ ...(started ?? {}), notice: { text: message, ok: !!started }, seq: ++ciSeq.current });
              setTab("CI");
            }}
            onRunBuild={(branch) => {
              setDeployAsk(null);
              setCiRequest({ build: branch, seq: ++ciSeq.current });
              setTab("CI");
            }}
            onClose={() => setDeployAsk(null)}
          />
        )}
        {tab === "Stats" &&
          (projectScope ? (
            <div className="tab-body">
              <StatsView
                scope={projectScope}
                version={projectVersion}
                onJump={jumpIn}
                onOperation={setOp}
                onShowPath={showPathIn}
                onShowHistory={showHistoryIn}
                onOpenFile={openFileIn}
                onShowAuthor={null}
                github={null}
              />
            </div>
          ) : selected && !selected.error ? (
            <div className="tab-body">
              <StatsView
                scope={{ id: selected.id, name: selected.name, repos: [selected], project: false }}
                version={version}
                onJump={jumpIn}
                onOperation={setOp}
                onShowPath={showPathIn}
                onShowHistory={showHistoryIn}
                onOpenFile={openFileIn}
                onShowAuthor={showAuthor}
                github={github}
              />
            </div>
          ) : (
            <div className="placeholder">{selected?.error ?? "Select a repository."}</div>
          ))}
        {tab === "Console" && (
          <div className="tab-body">
            <Console />
          </div>
        )}
        {selected &&
          !selected.error &&
          !projectScope &&
          diffTabs
            .filter((t) => tab === `diff:${t.id}`)
            .map((t) => (
              <div key={t.id} className="tab-body">
                <DiffView
                  repo={selected}
                  tab={t}
                  version={version}
                  onFile={(f) => setDiffFile(t.id, f)}
                  onJump={onJump}
                  onOpenCommit={openBlamed}
                  onSpec={(spec) => setDiffSpec(t.id, spec)}
                  github={ghRepo}
                  onHistory={openHistory}
                  onLineHistory={openLineHistory}
                  onOpenFile={openFile}
                />
              </div>
            ))}
        {selected &&
          !selected.error &&
          !projectScope &&
          historyTabs
            .filter((t) => tab === `history:${t.id}`)
            .map((t) => (
              <div key={t.id} className="tab-body">
                <HistoryView repo={selected} tab={t} onJump={onJump} onOpenCommit={openBlamed} github={ghRepo} onLineHistory={openLineHistory} onCompare={onCompareFile} />
              </div>
            ))}
        {selected &&
          !selected.error &&
          !projectScope &&
          logTabs
            .filter((t) => tab === `log:${t.id}`)
            .map((t) => (
              <div key={t.id} className="tab-body">
                <CiLogView tab={t} onAddToken={ciActions.addToken} />
              </div>
            ))}
      </main>
      <div className="pane-group" hidden={maximized}>
      {!wide && <Splitter width={detailsWidth} onWidth={setDetailsWidth} invert />}

      {wide ? null : selected && !selected.error ? (
        <Details
          repo={selected}
          refs={refs}
          me={me}
          oids={selection}
          onOpenDiff={(file, label) => openDiff({ kind: "commits", oids: selection }, file, label)}
          onHistory={openHistory}
          onOpenFile={(path, rev) => openFile(path, rev)}
          github={ghRepo}
          onJump={onJump}
        />
      ) : (
        <aside className="pane details" />
      )}
      </div>

      {tabMenu && (
        <div className="context-menu" style={{ left: tabMenu.x, top: tabMenu.y }} onMouseDown={(e) => e.stopPropagation()}>
          <button
            className="menu-item"
            disabled={!closable(tabMenu.tab)}
            onClick={() => {
              closeTab(tabMenu.tab);
              setTabMenu(null);
            }}
          >
            Close<span className="menu-key">Ctrl+W</span>
          </button>
          <button
            className="menu-item"
            disabled={!tabOrder.some((t) => closable(t) && t !== tabMenu.tab)}
            onClick={() => {
              closeTabs(tabMenu.tab);
              setTabMenu(null);
            }}
          >
            Close others
          </button>
          <button
            className="menu-item"
            disabled={!tabOrder.some(closable)}
            onClick={() => {
              closeTabs(null);
              setTabMenu(null);
            }}
          >
            Close all
          </button>
          <div className="menu-separator" />
          <button
            className="menu-item"
            onClick={() => {
              setMaximized((m) => !m);
              setTabMenu(null);
            }}
          >
            {maximized ? "Show the panes" : "Maximize the tabs"}
            <span className="menu-key">Ctrl+Shift+F12</span>
          </button>
        </div>
      )}

      {op && selected && !selected.error && (
        <OpDialog repo={selected} request={op} onClose={closeOp} onRequest={setOp} claude={claudeStatus} refs={refs} me={me} />
      )}

      {comparing && selected && refs && (
        <ComparePicker
          repo={selected}
          refs={refs.refs}
          me={me}
          head={comparing}
          onClose={() => setComparing(null)}
          onPick={(base, kind) => {
            const spec: DiffSpec =
              kind === "compare" ? { kind: "compare", base: base.rev, head: comparing.full } : { kind: "between", from: base.rev, to: comparing.full };
            openDiff(spec, null, specLabel(spec));
          }}
        />
      )}
      {ghDialog && <GithubDialog status={ghStatus} onStatus={setGhStatus} onClose={() => setGhDialog(false)} />}
      {tokenFor && <WoodpeckerDialog server={tokenFor.server} onSaved={() => tokenFor.then?.()} onClose={() => setTokenFor(null)} />}
      {goTo && (
        <GoTo
          key={goToStart.seq}
          start={goToStart.text}
          commands={commands}
          items={goItems}
          repo={selected && !selected.error ? selected : null}
          onFile={(path, head) => selected && goActions.current.showHistoryIn(selected, path, head)}
          onCommit={(oid, name) => selected && goActions.current.jumpIn(selected, oid, name)}
          onClose={closeGoTo}
        />
      )}
      {claudeDialog && <ClaudeDialog status={claudeStatus} onStatus={setClaudeStatus} onClose={() => setClaudeDialog(false)} />}
      {rootsDialog && <RootsDialog onClose={() => setRootsDialog(false)} onSaved={scan} />}
      {themeDialog && <ThemeDialog onClose={() => setThemeDialog(false)} />}
      {sheet && <Shortcuts onClose={closeSheet} />}
      {markPrompt && bmRepo && (
        <MarkPrompt
          mode={markPrompt.mode}
          oid={markPrompt.oid}
          list={repoBookmarks}
          onClose={() => setMarkPrompt(null)}
          onPick={(mark) => {
            setMarkPrompt(null);
            if (markPrompt.mode === "go") goBookmark(mark);
            else if (markPrompt.oid) {
              setMark(bmRepo.id, markPrompt.oid, mark, "");
              fillSubject(bmRepo, markPrompt.oid);
            }
          }}
        />
      )}
      {bookmarkList && bmRepo && <BookmarkList repo={bmRepo} list={repoBookmarks} onJump={onJump} onClose={() => setBookmarkList(false)} />}

      <footer className="statusbar">
        <GitStatus />
        <GithubItem status={ghStatus} repo={ghRepo} onOpen={() => setGhDialog(true)} />
        <ClaudeItem status={claudeStatus} onOpen={() => setClaudeDialog(true)} />
        <FetchStatus info={schedule} statuses={statuses} />
        {discovery && (
          <span className="status-item" title={discovery.roots.join("\n")}>
            {discovery.repos.length} repos under {discovery.roots.join(", ")} · scanned in {discovery.elapsedMs} ms
            {discovery.watchErrors.length > 0 && (
              <span className="warn"> · {discovery.watchErrors.length} not watched</span>
            )}
          </span>
        )}
        {maximized && (
          <button className="status-item status-button" title="The repos, branches and details are hidden; click or press Ctrl+Shift+F12 to show them" onClick={() => setMaximized(false)}>
            Panes hidden
          </button>
        )}
        <ThemeItem onOpen={() => setThemeDialog(true)} />
        {appVersion && (
          <span
            className="status-item app-version"
            title={
              BUILD_COMMIT
                ? `refrail ${appVersion}, built from commit ${BUILD_COMMIT.replace("+", "")}${BUILD_COMMIT.endsWith("+") ? " with changes not committed" : ""}`
                : `refrail ${appVersion}`
            }
          >
            v{appVersion}
            {BUILD_COMMIT && ` · ${BUILD_COMMIT}`}
          </span>
        )}
      </footer>
    </div>
    </CiLogContext.Provider>
  );
}
