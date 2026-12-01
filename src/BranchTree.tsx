import { useEffect, useMemo, useState } from "react";
import { RefIcon } from "./log/RefLabels";
import type { BranchRef, Refs, Repo } from "./types";

// The JetBrains branches panel: HEAD, Local, Remote (by remote), Tags, branches nested by the
// folders in their names, favorites starred and listed first. A click shows the branch's
// commit in the log; a double click filters the log to that branch.

type Props = {
  repo: Repo;
  refs: Refs | null;
  error: string | null;
  /** Branches the log is filtered to (full names). */
  filtered: string[];
  onJump: (oid: string, name: string) => void;
  onFilterBranch: (full: string) => void;
  /** The branch others are compared with ("origin/dev"), if the repo has one. */
  compareBase: string | null;
  onCompare: (head: BranchRef) => void;
};

type Node = { key: string; name: string; dirs: Map<string, Node>; refs: BranchRef[] };

/** Branches starred until the user says otherwise, as JetBrains stars the trunk. */
const DEFAULT_FAVORITES = ["refs/heads/master", "refs/heads/main", "refs/heads/dev"].flatMap((r) => [
  r,
  r.replace("refs/heads/", "refs/remotes/origin/"),
]);

function favoritesKey(repo: Repo) {
  return `refrail.favorites.${repo.id}`;
}

function loadFavorites(repo: Repo): { add: string[]; remove: string[] } {
  try {
    const saved = JSON.parse(localStorage.getItem(favoritesKey(repo)) ?? "");
    return { add: saved.add ?? [], remove: saved.remove ?? [] };
  } catch {
    return { add: [], remove: [] };
  }
}

function tree(refs: BranchRef[], key: string, strip: (r: BranchRef) => string): Node {
  const root: Node = { key, name: "", dirs: new Map(), refs: [] };
  for (const ref of refs) {
    const parts = strip(ref).split("/");
    let node = root;
    for (const part of parts.slice(0, -1)) {
      let next = node.dirs.get(part);
      if (!next) {
        next = { key: `${node.key}/${part}`, name: part, dirs: new Map(), refs: [] };
        node.dirs.set(part, next);
      }
      node = next;
    }
    node.refs.push(ref);
  }
  return root;
}

function leafName(ref: BranchRef) {
  return ref.name.slice(ref.name.lastIndexOf("/") + 1);
}

export default function BranchTree({ repo, refs, error, filtered, onJump, onFilterBranch, compareBase, onCompare }: Props) {
  const [menu, setMenu] = useState<{ x: number; y: number; ref: BranchRef } | null>(null);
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
  const [open, setOpen] = useState<Set<string>>(new Set());
  const [query, setQuery] = useState("");
  const [favorites, setFavorites] = useState(() => loadFavorites(repo));
  const [favoritesOf, setFavoritesOf] = useState(repo.id);
  if (favoritesOf !== repo.id) {
    setFavoritesOf(repo.id);
    setFavorites(loadFavorites(repo));
  }

  const isFavorite = (r: BranchRef) =>
    favorites.add.includes(r.full) || (DEFAULT_FAVORITES.includes(r.full) && !favorites.remove.includes(r.full));
  const toggleFavorite = (r: BranchRef) => {
    const on = !isFavorite(r);
    const next = {
      add: favorites.add.filter((f) => f !== r.full),
      remove: favorites.remove.filter((f) => f !== r.full),
    };
    if (on && !DEFAULT_FAVORITES.includes(r.full)) next.add.push(r.full);
    if (!on && DEFAULT_FAVORITES.includes(r.full)) next.remove.push(r.full);
    localStorage.setItem(favoritesKey(repo), JSON.stringify(next));
    setFavorites(next);
  };

  const q = query.trim().toLowerCase();
  const groups = useMemo(() => {
    const all = (refs?.refs ?? []).filter((r) => !q || r.name.toLowerCase().includes(q));
    const remotes = new Map<string, BranchRef[]>();
    for (const r of all.filter((r) => r.kind === "remote")) {
      const remote = r.name.slice(0, r.name.indexOf("/"));
      remotes.set(remote, [...(remotes.get(remote) ?? []), r]);
    }
    const remoteRoot: Node = { key: "remote", name: "", dirs: new Map(), refs: [] };
    for (const [remote, list] of remotes) {
      const node = tree(list, `remote/${remote}`, (r) => r.name.slice(remote.length + 1));
      node.name = remote;
      remoteRoot.dirs.set(remote, node);
    }
    return [
      { title: "Local", node: tree(all.filter((r) => r.kind === "local"), "local", (r) => r.name) },
      { title: "Remote", node: remoteRoot },
      { title: "Tags", node: tree(all.filter((r) => r.kind === "tag"), "tags", (r) => r.name) },
    ];
  }, [refs, q]);

  const toggle = (key: string) =>
    setOpen((prev) => {
      const next = new Set(prev);
      if (next.has(key)) next.delete(key);
      else next.add(key);
      return next;
    });
  const isOpen = (key: string) => !!q || open.has(key);

  const renderNode = (node: Node, depth: number): React.ReactNode[] => {
    const out: React.ReactNode[] = [];
    const dirs = [...node.dirs.values()].sort((a, b) => a.name.localeCompare(b.name));
    for (const dir of dirs) {
      out.push(
        <li key={dir.key} className="bt-row" style={{ paddingLeft: 6 + depth * 14 }} onClick={() => toggle(dir.key)}>
          <span className="bt-chevron">{isOpen(dir.key) ? "⌄" : "›"}</span>
          <span className="bt-folder">{dir.name}</span>
        </li>,
      );
      if (isOpen(dir.key)) out.push(...renderNode(dir, depth + 1));
    }
    const refsHere = [...node.refs].sort(
      (a, b) => Number(isFavorite(b)) - Number(isFavorite(a)) || a.name.localeCompare(b.name),
    );
    for (const ref of refsHere) {
      const classes = ["bt-row", "bt-ref"];
      if (ref.current) classes.push("current");
      if (filtered.includes(ref.full)) classes.push("filtered");
      out.push(
        <li
          key={ref.full}
          className={classes.join(" ")}
          style={{ paddingLeft: 6 + depth * 14 + 12 }}
          title={[
            ref.name,
            ref.upstream && `tracks ${ref.upstream}`,
            ref.worktree && `checked out in ${ref.worktree}`,
            "Click: show in the log · Double-click: show only this branch · Right-click: more",
          ]
            .filter(Boolean)
            .join("\n")}
          onClick={() => onJump(ref.oid, ref.name)}
          onDoubleClick={() => onFilterBranch(ref.full)}
          onContextMenu={(e) => {
            e.preventDefault();
            setMenu({ x: e.clientX, y: e.clientY, ref });
          }}
        >
          <RefIcon kind={ref.kind} />
          <span className="bt-name">{leafName(ref)}</span>
          {ref.worktree && !ref.current && <span className="bt-wt">wt</span>}
          <span
            className={isFavorite(ref) ? "bt-star on" : "bt-star"}
            title={isFavorite(ref) ? "Remove from favorites" : "Add to favorites"}
            onClick={(e) => {
              e.stopPropagation();
              toggleFavorite(ref);
            }}
          >
            {isFavorite(ref) ? "★" : "☆"}
          </span>
        </li>,
      );
    }
    return out;
  };

  const head = refs?.head;
  return (
    <section className="pane branches">
      <div className="bt-search">
        <span className="search-icon">⌕</span>
        <input value={query} placeholder="Branch or tag" spellCheck={false} onChange={(e) => setQuery(e.target.value)} />
      </div>
      {error && <p className="placeholder warn">{error}</p>}
      <ul className="bt">
        {head && (
          <li
            className="bt-row bt-head"
            style={{ paddingLeft: 18 }}
            title="Show HEAD in the log"
            onClick={() => onJump(head, "HEAD")}
            onDoubleClick={() => onFilterBranch("HEAD")}
          >
            HEAD ({refs?.headBranch ? `Current Branch: ${refs.headBranch}` : `detached at ${head.slice(0, 8)}`})
          </li>
        )}
        {groups.map(({ title, node }) => {
          const key = node.key;
          const empty = node.dirs.size === 0 && node.refs.length === 0;
          return [
            <li key={key} className={empty ? "bt-row bt-group empty" : "bt-row bt-group"} style={{ paddingLeft: 6 }} onClick={() => toggle(key)}>
              <span className="bt-chevron">{empty ? "" : isOpen(key) ? "⌄" : "›"}</span>
              {title}
            </li>,
            ...(isOpen(key) ? renderNode(node, 1) : []),
          ];
        })}
      </ul>
      {menu && (
        <div className="context-menu" style={{ left: menu.x, top: menu.y }} onMouseDown={(e) => e.stopPropagation()}>
          <button
            className="menu-item"
            onClick={() => {
              onJump(menu.ref.oid, menu.ref.name);
              setMenu(null);
            }}
          >
            Show in the log
          </button>
          <button
            className="menu-item"
            onClick={() => {
              onFilterBranch(menu.ref.full);
              setMenu(null);
            }}
          >
            Show only this branch
          </button>
          <button
            className="menu-item"
            disabled={!compareBase || compareBase === menu.ref.name}
            title={compareBase ? `The changes on ${menu.ref.name} since it left ${compareBase} (git diff ${compareBase}...${menu.ref.name})` : "The repo has no origin/dev, origin/main or origin/master"}
            onClick={() => {
              onCompare(menu.ref);
              setMenu(null);
            }}
          >
            Compare with {compareBase ?? "origin/dev"}
          </button>
        </div>
      )}
    </section>
  );
}
