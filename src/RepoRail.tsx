import { useEffect, useRef, useState, type PointerEvent as ReactPointerEvent, type ReactNode } from "react";
import { invoke } from "@tauri-apps/api/core";
import { clock, logDate } from "./format";
import ProjectDialog, { draftFrom, type ProjectDraft } from "./ProjectDialog";
import type { Notify, Project, Repo, RepoStatus, Unread, Worktree } from "./types";

/** Pinned repos, in the order they were pinned (the webview's storage). */
const PINS = "refrail.pinned";
/** Projects folded in the rail, by name. */
const FOLDED = "refrail.projects.folded";
/** Repos whose worktrees are shown under them; every other repo keeps its worktrees folded, as "+N". */
const WORKTREES_OPEN = "refrail.worktrees.open";
/** The order the author put the repos in, by id; a repo not in it comes after them, as scanned. */
const ORDER = "refrail.repos.order";

/** `list` with `id` moved to `to`, counted among the others. */
function moved(list: string[], id: string, to: number): string[] {
  const rest = list.filter((x) => x !== id);
  rest.splice(Math.max(0, Math.min(to, rest.length)), 0, id);
  return rest;
}

/** `ids` with the members of `band` in `next`'s order, each in a place one of them held. */
function reslot(ids: string[], band: string[], next: string[]): string[] {
  const out = [...ids];
  ids
    .map((id, i) => (band.includes(id) ? i : -1))
    .filter((i) => i >= 0)
    .forEach((slot, k) => {
      out[slot] = next[k];
    });
  return out;
}

/** Repos that move among each other: the pinned ones, a project's (pinned and not), the rest. */
type Band = { ids: string[]; pinned: boolean; project?: Project };

function loadList(key: string): string[] {
  try {
    const saved = JSON.parse(localStorage.getItem(key) ?? "[]");
    return Array.isArray(saved) ? saved : [];
  } catch {
    return [];
  }
}

const NOTIFY: { level: Notify; label: string; title: string }[] = [
  { level: "rules", label: "Notify: by the rules", title: "The trunk moved by someone else, pushes to your branches, force-pushes, CI failing on your branch" },
  { level: "everything", label: "Notify: about everything", title: "The rules, and a line for every fetch that brought anything new" },
  { level: "off", label: "Notify: off", title: "No notifications from this repo; the badge still counts" },
];

type Props = {
  repos: Repo[] | null;
  /** Ids of the repos hidden from the list (shown under "Hidden" at the bottom). */
  hidden: Set<string>;
  error: string | null;
  selectedId: string | null;
  statuses: Map<string, RepoStatus>;
  onSelect: (repo: Repo) => void;
  onRescan: () => void;
  /** Fetch these repos now, or all of them but the hidden ones with null. */
  onFetch: (ids: string[] | null) => void;
  onMarkRead: (repo: Repo) => void;
  /** A worktree's uncommitted changes, in a Changes tab kept up to date. */
  onChanges: (repo: Repo, wt: Worktree) => void;
  /** Hide a repo, or show it again. */
  onHide: (repo: Repo, hidden: boolean) => void;
  /** Opens the repo's CI tab with its setup dialog. */
  onCi: (repo: Repo) => void;
  /** Choose the folders scanned for repos. */
  onRoots: () => void;
  projects: Project[];
  /** The project whose Stats are open, if one is. */
  selectedProject: string | null;
  onSelectProject: (name: string) => void;
  /** Save a changed list of projects; `renamed` when the dialog renamed one. */
  onProjects: (projects: Project[], renamed?: { from: string; to: string }) => void;
};

const HIDE_TITLE = "Leave it out of this list, the background fetch, the notifications and the tray's count until you show it again";

/** The command a fetch runs, shown before it runs. */
export const FETCH_COMMAND = "git fetch --prune origin";

const CHANGES_TITLE =
  "The worktree's uncommitted changes against its HEAD, staged or not, and its untracked files, kept up to date while the tab shows. Read only.";

function shortHead(wt: Worktree) {
  return wt.head ? wt.head.slice(0, 7) : "no commits";
}

function BranchLabel({ wt }: { wt: Worktree }) {
  if (wt.branch) return <span className="branch">{wt.branch}</span>;
  return <span className="branch detached">detached {shortHead(wt)}</span>;
}

function DirtyDot({ wt }: { wt: Worktree }) {
  if (wt.dirty === true) {
    const n = wt.changes ?? 0;
    const what = n > 0 ? `${n} uncommitted ${n === 1 ? "change" : "changes"}` : "Uncommitted changes";
    return <span className="dot dirty" title={`${what}; right-click: Changes`} />;
  }
  if (wt.dirty === false) return <span className="dot" />;
  return <span className="dot unknown" title="Checking status…" />;
}

function worktreeTitle(wt: Worktree) {
  const notes = [wt.path];
  if (wt.external) notes.push("outside the root folders");
  if (wt.locked) notes.push("locked");
  if (wt.prunable) notes.push("folder is gone (prunable)");
  return notes.join("\n");
}

/** "just now", "5 min ago", "3 h ago", then the log's date form. */
export function ago(ms: number, now = Date.now()): string {
  const minutes = Math.floor((now - ms) / 60_000);
  if (minutes < 1) return "just now";
  if (minutes < 60) return `${minutes} min ago`;
  if (minutes < 12 * 60) return `${Math.floor(minutes / 60)} h ago`;
  return logDate(ms / 1000);
}

function branchChanges(u: Unread): number {
  return u.created.length + u.deleted.length + u.forced.length;
}

function list(label: string, names: string[]) {
  if (names.length === 0) return null;
  const shown = names.slice(0, 8).join(", ");
  return `${label}: ${shown}${names.length > 8 ? ` and ${names.length - 8} more` : ""}`;
}

function unreadTitle(u: Unread): string {
  const lines = [
    u.commits > 0
      ? `${u.commits} new ${u.commits === 1 ? "commit" : "commits"} on origin since you opened this repo (${logDate(u.since / 1000)})`
      : `Branch changes on origin since you opened this repo (${logDate(u.since / 1000)})`,
    list("New branches", u.created),
    list("Deleted", u.deleted),
    list("Force-pushed", u.forced),
    "Open the repo to see them marked in the log; right-click: mark as read.",
  ];
  return lines.filter(Boolean).join("\n");
}

function UnreadBadge({ status }: { status: RepoStatus | undefined }) {
  const u = status?.unread;
  if (!u) return null;
  const changes = branchChanges(u);
  if (u.commits === 0 && changes === 0) return null;
  return (
    <span className={u.commits > 0 ? "unread" : "unread branches-only"} title={unreadTitle(u)}>
      {u.commits > 0 ? (u.commits > 999 ? "999+" : u.commits) : `⎇${changes}`}
    </span>
  );
}

function FetchMark({ status }: { status: RepoStatus | undefined }) {
  const f = status?.fetch;
  if (!f) return null;
  if (f.running) return <span className="fetching" title={`Fetching: ${FETCH_COMMAND}`} />;
  if (f.error) {
    const title = f.authFailed
      ? `Fetch could not sign in; background fetch is paused for this repo until you fetch it by hand (right-click → Fetch now).\n\n${f.error}`
      : `The last fetch failed${f.lastTry ? ` (${ago(f.lastTry)})` : ""}; it is tried again with the next round.\n\n${f.error}`;
    return (
      <span className={f.authFailed ? "fetch-warn auth" : "fetch-warn"} title={title}>
        ⚠
      </span>
    );
  }
  return null;
}

function fetchLine(status: RepoStatus | undefined): string | null {
  const f = status?.fetch;
  if (!f) return null;
  if (f.noOrigin) return "No origin remote: nothing to fetch";
  if (f.lastOk) return `Fetched ${ago(f.lastOk)} (${clock(new Date(f.lastOk))})`;
  return null;
}

export default function RepoRail({
  repos,
  hidden,
  error,
  selectedId,
  statuses,
  onSelect,
  onRescan,
  onFetch,
  onMarkRead,
  onChanges,
  onHide,
  onCi,
  onRoots,
  projects,
  selectedProject,
  onSelectProject,
  onProjects,
}: Props) {
  const [opened, setOpened] = useState<string[]>(() => loadList(WORKTREES_OPEN));
  const [order, setOrder] = useState<string[]>(() => loadList(ORDER));
  const [pins, setPins] = useState<string[]>(() => loadList(PINS));
  const [folded, setFolded] = useState<string[]>(() => loadList(FOLDED));
  const [showHidden, setShowHidden] = useState(false);
  const [draft, setDraft] = useState<ProjectDraft | null>(null);
  const pin = (id: string, on: boolean) => {
    const next = on ? [...pins.filter((p) => p !== id), id] : pins.filter((p) => p !== id);
    localStorage.setItem(PINS, JSON.stringify(next));
    setPins(next);
  };
  const fold = (name: string) => {
    const next = folded.includes(name) ? folded.filter((n) => n !== name) : [...folded, name];
    localStorage.setItem(FOLDED, JSON.stringify(next));
    setFolded(next);
  };
  // Hidden repos go to the bottom; the rest are pinned repos first, in pin order, then projects
  // with their repos, then the other repos, each in the order the author put them in. A project's
  // repos keep their order in the project itself, in refrail's store: the webview's storage loses
  // its last writes when refrail quits or an update replaces it.
  const rank = new Map(order.map((id, i) => [id, i]));
  const ordered = (list: Repo[]) =>
    list
      .map((r, i) => [r, rank.get(r.id) ?? order.length + i] as const)
      .sort((a, b) => a[1] - b[1])
      .map(([r]) => r);
  const shown = repos?.filter((r) => !hidden.has(r.id)) ?? null;
  const hiddenRepos = repos?.filter((r) => hidden.has(r.id)) ?? [];
  const projectOf = new Map<string, Project>(projects.flatMap((p) => p.repos.map((id) => [id, p] as const)));
  const byPins = (list: Repo[]) => [
    ...pins.map((id) => list.find((r) => r.id === id)).filter((r): r is Repo => !!r),
    ...list.filter((r) => !pins.includes(r.id)),
  ];
  const loose = shown ? byPins(ordered(shown.filter((r) => !projectOf.has(r.id)))) : [];
  const pinnedLoose = loose.filter((r) => pins.includes(r.id));
  const restLoose = loose.filter((r) => !pins.includes(r.id));
  const groups = shown
    ? projects.map((project) => ({ project, members: byPins(project.repos.map((id) => shown.find((r) => r.id === id)).filter((r): r is Repo => !!r)) })).filter((g) => g.members.length > 0)
    : [];
  const [menu, setMenu] = useState<{ x: number; y: number; repo?: Repo; project?: Project; worktree?: { repo: Repo; wt: Worktree } } | null>(null);
  /** The projects after moving a repo into `to` (null: out of every project). */
  const moveRepo = (id: string, to: Project | null) =>
    projects
      .map((p) => (p === to ? { ...p, repos: [...p.repos.filter((r) => r !== id), id] } : { ...p, repos: p.repos.filter((r) => r !== id) }))
      .filter((p) => p.repos.length > 0);
  // Re-render once a minute so "5 min ago" stays true.
  const [, setMinute] = useState(0);
  useEffect(() => {
    const timer = setInterval(() => setMinute((m) => m + 1), 60_000);
    return () => clearInterval(timer);
  }, []);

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

  const toggle = (id: string) => {
    const next = opened.includes(id) ? opened.filter((x) => x !== id) : [...opened, id];
    localStorage.setItem(WORKTREES_OPEN, JSON.stringify(next));
    setOpened(next);
  };

  // Which repos a repo moves among.
  const bands = new Map<string, Band>();
  const band = (list: Repo[], pinned: boolean, project?: Project) => {
    const b: Band = { ids: list.map((r) => r.id), pinned, project };
    for (const r of list) bands.set(r.id, b);
  };
  band(pinnedLoose, true);
  band(restLoose, false);
  for (const g of groups) {
    band(
      g.members.filter((r) => pins.includes(r.id)),
      true,
    );
    band(
      g.members.filter((r) => !pins.includes(r.id)),
      false,
      g.project,
    );
  }
  /** Moves a repo to `to` among its band and keeps the order: pinned ones in the pins, a project's
   *  in the project (saved in refrail's store), the rest in ORDER. */
  const reorder = (id: string, to: number) => {
    const b = bands.get(id);
    if (!b) return;
    const next = moved(b.ids, id, to);
    if (next.every((x, i) => x === b.ids[i])) return;
    if (b.pinned) {
      const p = reslot(pins, b.ids, next);
      localStorage.setItem(PINS, JSON.stringify(p));
      setPins(p);
    } else if (b.project) {
      const p = b.project;
      onProjects(projects.map((x) => (x === p ? { ...x, repos: reslot(x.repos, b.ids, next) } : x)));
    } else {
      const all = repos?.map((r) => r.id) ?? [];
      const o = reslot([...order, ...all.filter((x) => !rank.has(x))], b.ids, next);
      localStorage.setItem(ORDER, JSON.stringify(o));
      setOrder(o);
    }
  };

  // Dragging a repo row: past 5 px it moves, a line shows where it lands, Escape puts it back.
  const [drag, setDrag] = useState<{ id: string; to: number } | null>(null);
  /** Set from a drag's release until the click it causes has passed, so a drop opens nothing. */
  const dropped = useRef(false);
  const startDrag = (e: ReactPointerEvent, repo: Repo) => {
    const b = bands.get(repo.id);
    if (e.button !== 0 || !b || b.ids.length < 2) return;
    const startY = e.clientY;
    const row = e.currentTarget as HTMLElement;
    const others = b.ids.filter((x) => x !== repo.id);
    let moving = false;
    let to = b.ids.indexOf(repo.id);
    const move = (ev: PointerEvent) => {
      if (!moving && Math.abs(ev.clientY - startY) < 5) return;
      if (!moving) {
        // Captured only once it moves, so a plain click (on the row or its ▸) stays a click; a
        // release outside the window still ends the drag.
        try {
          row.setPointerCapture(ev.pointerId);
        } catch {
          // A pointer the browser no longer tracks: the window listeners still see the release.
        }
      }
      moving = true;
      to = others.filter((x) => {
        const row = document.querySelector(`.repo-row[data-repo="${CSS.escape(x)}"]`);
        if (!row) return false;
        const r = row.getBoundingClientRect();
        return ev.clientY > r.top + r.height / 2;
      }).length;
      setDrag({ id: repo.id, to });
    };
    const end = (keep: boolean) => {
      window.removeEventListener("pointermove", move);
      window.removeEventListener("pointerup", up);
      window.removeEventListener("pointercancel", cancel);
      window.removeEventListener("blur", cancel);
      window.removeEventListener("keydown", key, true);
      if (moving) {
        dropped.current = true;
        setTimeout(() => (dropped.current = false), 0);
        if (keep) reorder(repo.id, to);
      }
      setDrag(null);
    };
    const up = () => end(true);
    const cancel = () => end(false);
    const key = (ev: KeyboardEvent) => {
      if (ev.key !== "Escape") return;
      ev.stopPropagation();
      end(false);
    };
    window.addEventListener("pointermove", move);
    window.addEventListener("pointerup", up);
    window.addEventListener("pointercancel", cancel);
    window.addEventListener("blur", cancel);
    window.addEventListener("keydown", key, true);
  };
  /** The drop line on a row while a repo is dragged: above the row it lands before, or below the last. */
  const dropClass = (id: string) => {
    if (!drag) return null;
    if (id === drag.id) return "dragging";
    const b = bands.get(drag.id);
    if (!b || !b.ids.includes(id)) return null;
    const others = b.ids.filter((x) => x !== drag.id);
    if (drag.to < others.length) return others[drag.to] === id ? "drop-before" : null;
    return others[others.length - 1] === id ? "drop-after" : null;
  };

  const fetchable = shown?.filter((r) => !r.error).length ?? 0;
  const menuStatus = menu?.repo ? statuses.get(menu.repo.id) : undefined;
  const menuUnread = menuStatus?.unread;
  const menuProject = menu?.repo ? projectOf.get(menu.repo.id) : undefined;
  const menuMembers = menu?.project ? (groups.find((g) => g.project === menu.project)?.members ?? []) : [];

  const renderRepo = (repo: Repo, separator: boolean) => {
    const main = repo.worktrees.find((w) => w.main);
    const linked = repo.worktrees.filter((w) => !w.main);
    const open = opened.includes(repo.id);
    const status = statuses.get(repo.id);
    return (
      <li
        key={repo.id}
        className={[repo.submoduleOf && "submodule", pins.includes(repo.id) && "pinned", separator && "last-pinned"].filter(Boolean).join(" ") || undefined}
      >
        <div
          className={["repo-row", repo.id === selectedId && !selectedProject && "selected", dropClass(repo.id)].filter(Boolean).join(" ")}
          data-repo={repo.id}
          title={repo.error ?? [repo.path, fetchLine(status)].filter(Boolean).join("\n")}
          onPointerDown={(e) => startDrag(e, repo)}
          onClick={() => !dropped.current && onSelect(repo)}
          onContextMenu={(e) => {
            e.preventDefault();
            if (!repo.error) setMenu({ x: e.clientX, y: e.clientY, repo });
          }}
        >
          <span
            className={linked.length ? "chevron" : "chevron empty"}
            onClick={(e) => {
              e.stopPropagation();
              if (linked.length && !dropped.current) toggle(repo.id);
            }}
          >
            {linked.length ? (open ? "▾" : "▸") : ""}
          </span>
          <span className="repo-name">
            {repo.submoduleOf && <span className="marker">sub</span>}
            {repo.name}
          </span>
          {status?.notify === "off" && (
            <span className="notify-mark" title="Notifications are off for this repo">
              🔕
            </span>
          )}
          <UnreadBadge status={status} />
          <FetchMark status={status} />
          {repo.error ? (
            <span className="branch warn">unreadable</span>
          ) : main ? (
            <>
              <BranchLabel wt={main} />
              <DirtyDot wt={main} />
            </>
          ) : (
            <span className="branch detached">bare</span>
          )}
          {!open && linked.length > 0 && (
            <span className="count" title={`${linked.length} more worktree${linked.length === 1 ? "" : "s"} of this repo; ▸ shows them`}>
              +{linked.length}
            </span>
          )}
        </div>
        {open && linked.length > 0 && (
          <ul className="worktree-list">
            {linked.map((wt) => (
              <li
                key={wt.path}
                className="worktree-row"
                title={worktreeTitle(wt)}
                onContextMenu={(e) => {
                  e.preventDefault();
                  setMenu({ x: e.clientX, y: e.clientY, worktree: { repo, wt } });
                }}
              >
                <span className="wt-name">
                  {wt.name}
                  {wt.external && <span className="marker">ext</span>}
                  {wt.prunable && <span className="marker warn">gone</span>}
                </span>
                <BranchLabel wt={wt} />
                <DirtyDot wt={wt} />
              </li>
            ))}
          </ul>
        )}
      </li>
    );
  };

  const renderProject = ({ project, members }: { project: Project; members: Repo[] }) => {
    const open = !folded.includes(project.name);
    const unread = members.map((r) => [r, statuses.get(r.id)?.unread?.commits ?? 0] as const).filter(([, n]) => n > 0);
    const total = unread.reduce((sum, [, n]) => sum + n, 0);
    return (
      <li key={`project:${project.name}`} className="project">
        <div
          className={selectedProject === project.name ? "repo-row project-row selected" : "repo-row project-row"}
          title={`${project.name}: ${members.map((r) => r.name).join(", ")}\nClick for the project's Stats; the Log is per repo. Right-click to edit it.`}
          onClick={() => onSelectProject(project.name)}
          onContextMenu={(e) => {
            e.preventDefault();
            setMenu({ x: e.clientX, y: e.clientY, project });
          }}
        >
          <span
            className="chevron"
            onClick={(e) => {
              e.stopPropagation();
              fold(project.name);
            }}
          >
            {open ? "▾" : "▸"}
          </span>
          <span className="repo-name project-name">{project.name}</span>
          {!open && total > 0 && (
            <span className="unread" title={unread.map(([r, n]) => `${r.name}: ${n} new`).join("\n")}>
              {total > 999 ? "999+" : total}
            </span>
          )}
          <span className="count project-count" title={`${members.length} repo${members.length === 1 ? "" : "s"}`}>
            {members.length}
          </span>
        </div>
        {open && <ul className="repo-list project-members">{members.map((r) => renderRepo(r, false))}</ul>}
      </li>
    );
  };

  return (
    <aside className={drag ? "pane rail dragging" : "pane rail"}>
      <header className="pane-title with-action">
        <span>Repositories</span>
        <span>
          <button
            className="icon-button"
            title={`Fetch all ${fetchable} repos now: ${FETCH_COMMAND} in each`}
            disabled={fetchable === 0}
            onClick={() => onFetch(null)}
          >
            ⇣
          </button>
          <button className="icon-button" title="Scan the root folders again" onClick={onRescan}>
            ⟳
          </button>
          <button className="icon-button" title="Choose the root folders refrail scans for repositories" onClick={onRoots}>
            ⚙
          </button>
        </span>
      </header>
      {error && <p className="placeholder warn">{error}</p>}
      {!repos && !error && <p className="placeholder">Scanning…</p>}
      {repos && repos.length === 0 && (
        <p className="placeholder">
          No repositories under the root folders.{" "}
          <button className="link" onClick={onRoots}>
            Choose folders…
          </button>
        </p>
      )}
      {repos && (
        <ul className="repo-list">
          {pinnedLoose.map((r, i) => renderRepo(r, i === pinnedLoose.length - 1 && (groups.length > 0 || restLoose.length > 0)))}
          {groups.map(renderProject)}
          {restLoose.map((r) => renderRepo(r, false))}
        </ul>
      )}
      {hiddenRepos.length > 0 && (
        <div className="rail-hidden">
          <button className="link muted-link" aria-expanded={showHidden} onClick={() => setShowHidden((s) => !s)}>
            {showHidden ? "▾" : "▸"} Hidden ({hiddenRepos.length})
          </button>
          {showHidden && (
            <ul className="repo-list">
              {hiddenRepos.map((repo) => (
                <li key={repo.id}>
                  <div
                    className={repo.id === selectedId && !selectedProject ? "repo-row hidden-row selected" : "repo-row hidden-row"}
                    title={`${repo.path}\nNot fetched in the background and never notifies; click to open it anyway`}
                    onClick={() => onSelect(repo)}
                  >
                    <span className="chevron empty" />
                    <span className="repo-name">{repo.name}</span>
                    <button
                      className="link unhide"
                      title="Back to the list, the background fetch, the notifications and the tray's count"
                      onClick={(e) => {
                        e.stopPropagation();
                        onHide(repo, false);
                      }}
                    >
                      Unhide
                    </button>
                  </div>
                </li>
              ))}
            </ul>
          )}
        </div>
      )}
      {menu?.repo && (
        <RepoMenu
          x={menu.x}
          y={menu.y}
          repo={menu.repo}
          status={menuStatus}
          unread={menuUnread}
          pinned={pins.includes(menu.repo.id)}
          project={menuProject}
          projects={projects}
          onFetch={onFetch}
          onMarkRead={onMarkRead}
          onPin={(on) => pin(menu.repo!.id, on)}
          onStep={(() => {
            const b = bands.get(menu.repo!.id);
            const at = b ? b.ids.indexOf(menu.repo!.id) : -1;
            return {
              up: b && at > 0 ? () => reorder(menu.repo!.id, at - 1) : null,
              down: b && at >= 0 && at < b.ids.length - 1 ? () => reorder(menu.repo!.id, at + 1) : null,
            };
          })()}
          onHide={() => onHide(menu.repo!, true)}
          onCi={() => onCi(menu.repo!)}
          onChanges={(() => {
            const main = menu.repo!.worktrees.find((w) => w.main && !w.prunable);
            return main ? () => onChanges(menu.repo!, main) : null;
          })()}
          onMove={(to) => onProjects(moveRepo(menu.repo!.id, to))}
          onNewProject={() => setDraft(draftFrom(menu.repo!, shown ?? [], projects))}
          onClose={() => setMenu(null)}
        />
      )}
      {menu?.worktree && (
        <div className="context-menu" style={{ left: menu.x, top: menu.y }} onMouseDown={(e) => e.stopPropagation()}>
          <button
            className="menu-item"
            title={CHANGES_TITLE}
            disabled={menu.worktree.wt.prunable}
            onClick={() => {
              onChanges(menu.worktree!.repo, menu.worktree!.wt);
              setMenu(null);
            }}
          >
            Changes
          </button>
        </div>
      )}
      {menu?.project && (
        <div className="context-menu" style={{ left: menu.x, top: menu.y }} onMouseDown={(e) => e.stopPropagation()}>
          <button
            className="menu-item"
            onClick={() => {
              onSelectProject(menu.project!.name);
              setMenu(null);
            }}
          >
            Open its Stats
          </button>
          <button
            className="menu-item"
            disabled={menuMembers.length === 0}
            title={`Runs ${FETCH_COMMAND} in each of its repos`}
            onClick={() => {
              onFetch(menuMembers.filter((r) => !r.error).map((r) => r.id));
              setMenu(null);
            }}
          >
            Fetch its repos now
          </button>
          <div className="menu-separator" />
          <button
            className="menu-item"
            onClick={() => {
              const p = menu.project!;
              setDraft({ name: p.name, picked: [...p.repos], editing: p.name, note: null });
              setMenu(null);
            }}
          >
            Edit…
          </button>
          <button
            className="menu-item"
            title="Its repos go back to the list; nothing else changes"
            onClick={() => {
              onProjects(projects.filter((p) => p !== menu.project));
              setMenu(null);
            }}
          >
            Delete project
          </button>
        </div>
      )}
      {draft && (
        <ProjectDialog
          repos={shown ?? []}
          projects={projects}
          draft={draft}
          onSave={(next, name) => {
            const renamed = draft.editing !== null && draft.editing !== name ? { from: draft.editing, to: name } : undefined;
            if (renamed && folded.includes(renamed.from)) {
              const kept = folded.map((n) => (n === renamed.from ? renamed.to : n));
              localStorage.setItem(FOLDED, JSON.stringify(kept));
              setFolded(kept);
            }
            onProjects(next, renamed);
            setDraft(null);
          }}
          onClose={() => setDraft(null)}
        />
      )}
    </aside>
  );
}

/** A repo's context menu: fetch, mark as read, pin, hide, its project, notifications. */
function RepoMenu({
  x,
  y,
  repo,
  status,
  unread,
  pinned,
  project,
  projects,
  onFetch,
  onMarkRead,
  onPin,
  onStep,
  onHide,
  onCi,
  onMove,
  onNewProject,
  onChanges,
  onClose,
}: {
  x: number;
  y: number;
  repo: Repo;
  status: RepoStatus | undefined;
  unread: Unread | null | undefined;
  pinned: boolean;
  /** The project the repo is in, if any. */
  project: Project | undefined;
  projects: Project[];
  onFetch: (ids: string[]) => void;
  onMarkRead: (repo: Repo) => void;
  onPin: (on: boolean) => void;
  /** One place up or down among its neighbours (pinned, its project's, the rest); null at an end. */
  onStep: { up: (() => void) | null; down: (() => void) | null };
  onHide: () => void;
  onCi: () => void;
  /** The main checkout's Changes; null for a bare repo. */
  onChanges: (() => void) | null;
  /** Into another project, or out of its own with null. */
  onMove: (to: Project | null) => void;
  onNewProject: () => void;
  onClose: () => void;
}) {
  const item = (label: ReactNode, action: () => void, extra: { title?: string; disabled?: boolean; key?: string } = {}) => (
    <button
      key={extra.key}
      className="menu-item"
      title={extra.title}
      disabled={extra.disabled}
      onClick={() => {
        action();
        onClose();
      }}
    >
      {label}
    </button>
  );
  return (
    <div className="context-menu" style={{ left: x, top: y }} onMouseDown={(e) => e.stopPropagation()}>
      {item(
        <>
          Fetch now <span className="menu-command">{FETCH_COMMAND}</span>
        </>,
        () => onFetch([repo.id]),
        { title: `Runs ${FETCH_COMMAND} in ${repo.path}`, disabled: status?.fetch.running || status?.fetch.noOrigin },
      )}
      {onChanges && item("Changes", onChanges, { title: CHANGES_TITLE })}
      {item("Mark as read", () => onMarkRead(repo), {
        title: "Take a new snapshot of the origin branches without opening the repo",
        disabled: !unread || (unread.commits === 0 && branchChanges(unread) === 0),
      })}
      <div className="menu-separator" />
      {item(pinned ? "Unpin" : "Pin to top", () => onPin(!pinned))}
      {item("Move up", () => onStep.up?.(), { title: "One place up among its neighbours; a repo can also be dragged", disabled: !onStep.up })}
      {item("Move down", () => onStep.down?.(), { title: "One place down among its neighbours; a repo can also be dragged", disabled: !onStep.down })}
      {item("Hide", onHide, { title: HIDE_TITLE })}
      {item("CI settings…", onCi, { title: "Where this repo's pipelines are: found in its commits' checks, a Woodpecker server, or none" })}
      <div className="menu-separator" />
      {project && item(`Remove from ${project.name}`, () => onMove(null), { title: "Back among the repos of no project; a project with no repo left goes" })}
      {projects
        .filter((p) => p !== project)
        .map((p) => item(project ? `Move to ${p.name}` : `Add to ${p.name}`, () => onMove(p), { key: p.name }))}
      {item("New project…", onNewProject, { title: "Name a group of repos; repos sharing this one's name prefix are offered with it" })}
      <div className="menu-separator" />
      {NOTIFY.map((n) =>
        item(
          <>
            <span className="menu-check">{(status?.notify ?? "rules") === n.level ? "✓" : ""}</span>
            {n.label}
          </>,
          () => {
            invoke("set_notify", { id: repo.id, level: n.level }).catch(() => {});
          },
          { title: n.title, key: n.level },
        ),
      )}
    </div>
  );
}
