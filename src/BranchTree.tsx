import { useMemo, useState } from "react";
import { RefIcon } from "./log/RefLabels";
import { BranchMenu, compareBranches, isFavorite, loadFavorites, refColor, setFavorite, type BranchActions } from "./branches";
import type { BranchRef, Identity, Refs, Repo } from "./types";

// The JetBrains branches panel: HEAD, Local, Remote (by remote), Tags, branches nested by the
// folders in their names. One order everywhere: master, main, dev, favorites, your branches,
// then the newest. A dot in the branch's lane color ties it to the graph. A click highlights
// the branch's commits in place; a double click filters the log to it.

type Props = BranchActions & {
  repo: Repo;
  refs: Refs | null;
  me: Identity | null;
  error: string | null;
  /** Branches the log is filtered to (full names). */
  filtered: string[];
  /** The branch highlighted in the graph (full name). */
  highlighted: string | null;
  /** Fold the panel into a strip. */
  onFold: () => void;
};

type Node = { key: string; name: string; dirs: Map<string, Node>; refs: BranchRef[] };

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

export default function BranchTree(props: Props) {
  const { repo, refs, me, error, filtered, highlighted, onFold, ...actions } = props;
  const [menu, setMenu] = useState<{ x: number; y: number; ref: BranchRef } | null>(null);
  const [open, setOpen] = useState<Set<string>>(new Set());
  const [query, setQuery] = useState("");
  const [favorites, setFavorites] = useState(() => loadFavorites(repo.id));
  const [favoritesOf, setFavoritesOf] = useState(repo.id);
  if (favoritesOf !== repo.id) {
    setFavoritesOf(repo.id);
    setFavorites(loadFavorites(repo.id));
  }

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
          <span className={isOpen(dir.key) ? "bt-chevron open" : "bt-chevron"}>›</span>
          <span className="bt-folder">{dir.name}</span>
        </li>,
      );
      if (isOpen(dir.key)) out.push(...renderNode(dir, depth + 1));
    }
    const refsHere = [...node.refs].sort((a, b) => compareBranches(a, b, favorites, me));
    for (const ref of refsHere) {
      const classes = ["bt-row", "bt-ref"];
      if (ref.current) classes.push("current");
      if (filtered.includes(ref.full)) classes.push("filtered");
      if (highlighted === ref.full) classes.push("highlighted");
      const fav = isFavorite(favorites, ref.full);
      out.push(
        <li
          key={ref.full}
          className={classes.join(" ")}
          style={{ paddingLeft: 6 + depth * 14 + 12 }}
          title={[
            ref.name,
            ref.upstream && `tracks ${ref.upstream}`,
            ref.worktree && `checked out in ${ref.worktree}`,
            "Click: highlight its commits · Double-click: show only this branch · Right-click: more",
          ]
            .filter(Boolean)
            .join("\n")}
          onClick={() => actions.onHighlight(ref)}
          onDoubleClick={() => actions.onFilterBranch(ref.full)}
          onContextMenu={(e) => {
            e.preventDefault();
            setMenu({ x: e.clientX, y: e.clientY, ref });
          }}
        >
          <span className="bt-dot" style={{ background: refColor(ref.name, ref.kind) }} aria-hidden />
          <RefIcon kind={ref.kind} />
          <span className="bt-name">{leafName(ref)}</span>
          {ref.worktree && !ref.current && <span className="bt-wt">wt</span>}
          <span
            className={fav ? "bt-star on" : "bt-star"}
            title={fav ? "Remove from favorites" : "Add to favorites"}
            onClick={(e) => {
              e.stopPropagation();
              setFavorites(setFavorite(repo.id, favorites, ref.full, !fav));
            }}
          >
            {fav ? "★" : "☆"}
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
        <button className="icon-button bt-fold" title="Fold the branches into a strip (the ref labels in the log have the same menu)" onClick={onFold}>
          «
        </button>
      </div>
      {error && <p className="placeholder warn">{error}</p>}
      <ul className="bt">
        {head && (
          <li
            className="bt-row bt-head"
            style={{ paddingLeft: 18 }}
            title="Show HEAD in the log"
            onClick={() => actions.onJump(head, "HEAD")}
            onDoubleClick={() => actions.onFilterBranch("HEAD")}
          >
            HEAD ({refs?.headBranch ? `Current Branch: ${refs.headBranch}` : `detached at ${head.slice(0, 8)}`})
          </li>
        )}
        {groups.map(({ title, node }) => {
          const key = node.key;
          const empty = node.dirs.size === 0 && node.refs.length === 0;
          return [
            <li key={key} className={empty ? "bt-row bt-group empty" : "bt-row bt-group"} style={{ paddingLeft: 6 }} onClick={() => toggle(key)}>
              <span className={isOpen(key) && !empty ? "bt-chevron open" : "bt-chevron"}>{empty ? "" : "›"}</span>
              {title}
            </li>,
            ...(isOpen(key) ? renderNode(node, 1) : []),
          ];
        })}
      </ul>
      {menu && <BranchMenu {...actions} x={menu.x} y={menu.y} refs={[menu.ref]} onClose={() => setMenu(null)} />}
    </section>
  );
}
