import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { clock, logDate } from "./format";
import type { Notify, Repo, RepoStatus, Unread, Worktree } from "./types";

/** Pinned repos, in the order they were pinned (the webview's storage). */
const PINS = "refrail.pinned";

function loadPins(): string[] {
  try {
    const saved = JSON.parse(localStorage.getItem(PINS) ?? "[]");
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
  /** Hide a repo, or show it again. */
  onHide: (repo: Repo, hidden: boolean) => void;
  /** Choose the folders scanned for repos. */
  onRoots: () => void;
};

const HIDE_TITLE = "Leave it out of this list, the background fetch, the notifications and the tray's count until you show it again";

/** The command a fetch runs, shown before it runs. */
export const FETCH_COMMAND = "git fetch --prune origin";

function shortHead(wt: Worktree) {
  return wt.head ? wt.head.slice(0, 7) : "no commits";
}

function BranchLabel({ wt }: { wt: Worktree }) {
  if (wt.branch) return <span className="branch">{wt.branch}</span>;
  return <span className="branch detached">detached {shortHead(wt)}</span>;
}

function DirtyDot({ wt }: { wt: Worktree }) {
  if (wt.dirty === true) return <span className="dot dirty" title="Uncommitted changes" />;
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

export default function RepoRail({ repos, hidden, error, selectedId, statuses, onSelect, onRescan, onFetch, onMarkRead, onHide, onRoots }: Props) {
  const [collapsed, setCollapsed] = useState<Set<string>>(new Set());
  const [pins, setPins] = useState<string[]>(loadPins);
  const [showHidden, setShowHidden] = useState(false);
  const pin = (id: string, on: boolean) => {
    const next = on ? [...pins.filter((p) => p !== id), id] : pins.filter((p) => p !== id);
    localStorage.setItem(PINS, JSON.stringify(next));
    setPins(next);
  };
  // Pinned repos first, in pin order; then the rest as scanned. Hidden ones go to the bottom.
  const shown = repos?.filter((r) => !hidden.has(r.id)) ?? null;
  const hiddenRepos = repos?.filter((r) => hidden.has(r.id)) ?? [];
  const ordered = shown && [
    ...pins.map((id) => shown.find((r) => r.id === id)).filter((r): r is Repo => !!r),
    ...shown.filter((r) => !pins.includes(r.id)),
  ];
  const [menu, setMenu] = useState<{ x: number; y: number; repo: Repo } | null>(null);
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

  const toggle = (id: string) =>
    setCollapsed((prev) => {
      const next = new Set(prev);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });

  const fetchable = shown?.filter((r) => !r.error).length ?? 0;
  const menuStatus = menu ? statuses.get(menu.repo.id) : undefined;
  const menuUnread = menuStatus?.unread;

  return (
    <aside className="pane rail">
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
          {ordered!.map((repo, index) => {
            const pinned = pins.includes(repo.id);
            const lastPinned = pinned && !pins.slice(pins.indexOf(repo.id) + 1).some((id) => ordered!.some((r) => r.id === id));
            const main = repo.worktrees.find((w) => w.main);
            const linked = repo.worktrees.filter((w) => !w.main);
            const open = !collapsed.has(repo.id);
            const status = statuses.get(repo.id);
            return (
              <li
                key={repo.id}
                className={[repo.submoduleOf && "submodule", pinned && "pinned", lastPinned && index < ordered!.length - 1 && "last-pinned"].filter(Boolean).join(" ") || undefined}
              >
                <div
                  className={repo.id === selectedId ? "repo-row selected" : "repo-row"}
                  title={repo.error ?? [repo.path, fetchLine(status)].filter(Boolean).join("\n")}
                  onClick={() => onSelect(repo)}
                  onContextMenu={(e) => {
                    e.preventDefault();
                    if (!repo.error) setMenu({ x: e.clientX, y: e.clientY, repo });
                  }}
                >
                  <span
                    className={linked.length ? "chevron" : "chevron empty"}
                    onClick={(e) => {
                      e.stopPropagation();
                      if (linked.length) toggle(repo.id);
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
                    <span
                      className="count"
                      title={`${linked.length} more worktree${linked.length === 1 ? "" : "s"} of this repo; ▸ shows them`}
                    >
                      +{linked.length}
                    </span>
                  )}
                </div>
                {open && linked.length > 0 && (
                  <ul className="worktree-list">
                    {linked.map((wt) => (
                      <li key={wt.path} className="worktree-row" title={worktreeTitle(wt)}>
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
          })}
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
                    className={repo.id === selectedId ? "repo-row hidden-row selected" : "repo-row hidden-row"}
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
      {menu && (
        <div className="context-menu" style={{ left: menu.x, top: menu.y }} onMouseDown={(e) => e.stopPropagation()}>
          <button
            className="menu-item"
            disabled={menuStatus?.fetch.running || menuStatus?.fetch.noOrigin}
            title={`Runs ${FETCH_COMMAND} in ${menu.repo.path}`}
            onClick={() => {
              onFetch([menu.repo.id]);
              setMenu(null);
            }}
          >
            Fetch now <span className="menu-command">{FETCH_COMMAND}</span>
          </button>
          <button
            className="menu-item"
            disabled={!menuUnread || (menuUnread.commits === 0 && branchChanges(menuUnread) === 0)}
            title="Take a new snapshot of the origin branches without opening the repo"
            onClick={() => {
              onMarkRead(menu.repo);
              setMenu(null);
            }}
          >
            Mark as read
          </button>
          <div className="menu-separator" />
          <button
            className="menu-item"
            onClick={() => {
              pin(menu.repo.id, !pins.includes(menu.repo.id));
              setMenu(null);
            }}
          >
            {pins.includes(menu.repo.id) ? "Unpin" : "Pin to top"}
          </button>
          <button
            className="menu-item"
            title={HIDE_TITLE}
            onClick={() => {
              onHide(menu.repo, true);
              setMenu(null);
            }}
          >
            Hide
          </button>
          <div className="menu-separator" />
          {NOTIFY.map((n) => (
            <button
              key={n.level}
              className="menu-item"
              title={n.title}
              onClick={() => {
                invoke("set_notify", { id: menu.repo.id, level: n.level }).catch(() => {});
                setMenu(null);
              }}
            >
              <span className="menu-check">{(menuStatus?.notify ?? "rules") === n.level ? "✓" : ""}</span>
              {n.label}
            </button>
          ))}
        </div>
      )}
    </aside>
  );
}
