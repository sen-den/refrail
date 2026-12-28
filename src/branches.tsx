import { useEffect } from "react";
import type { BranchRef, Identity, OpRequest, RefKind } from "./types";
import { getPalette } from "./theme/store";
import type { Palette } from "./theme/palette";

// What every branch list shares: the colors (the graph's lanes, the tree's dots, the ref
// labels), one order, the favorites, and the branch menu (the tree's and the ref labels').

/** Branches that are the trunk: never finalized, rebased or deleted from refrail. */
export const TRUNKS = ["dev", "main", "master"];

// ---------------------------------------------------------------------------------------------
// Colors

/** Java's `String.hashCode`, as the JetBrains log hashes branch names. */
export function javaHash(text: string): number {
  let h = 0;
  for (let i = 0; i < text.length; i++) h = (Math.imul(h, 31) + text.charCodeAt(i)) | 0;
  return h;
}

/**
 * The color id Rust gives a branch's lane (graph::layout::branch_color): 13 × the Java hash of
 * its name, a remote branch named without its remote so it shares its local branch's color.
 */
export function colorId(name: string, kind: RefKind): number {
  const short = kind === "remote" ? name.slice(name.indexOf("/") + 1) : name;
  return Math.imul(javaHash(short), 13) | 0;
}

/** The trunks keep fixed colors: dev on the olive of the JetBrains reference, main and master blue. */
const FIXED = new Map<number, "dev" | "main">([
  [colorId("dev", "local"), "dev"],
  [colorId("main", "local"), "main"],
  [colorId("master", "local"), "main"],
]);

/** A lane's hue from a hash of its color id, as django-model2puml colors its apps. */
const laneHue = (id: number) => (((Math.imul(id, 0x9e3779b1) >>> 0) / 0x1_0000_0000) * 360).toFixed(1);

/**
 * A lane's color for a canvas: its hue at the one lightness and chroma the theme gives its
 * lanes (lighter on a dark background, darker on a light one). Any id (a branch's, or a side
 * fragment's small layout index) lands on a well-spread hue.
 */
export function laneColor(id: number, lane: Palette["lane"] = getPalette().lane): string {
  const fixed = FIXED.get(id);
  if (fixed) return fixed === "dev" ? lane.dev : lane.main;
  return `oklch(${lane.l} ${lane.c} ${laneHue(id)})`;
}

/** The same color as CSS for the page, through the theme's variables, so it follows a theme change by itself. */
export function laneCss(id: number): string {
  const fixed = FIXED.get(id);
  if (fixed) return `var(--lane-${fixed})`;
  return `oklch(var(--lane-l) var(--lane-c) ${laneHue(id)})`;
}

export function refColor(name: string, kind: RefKind): string {
  return laneCss(colorId(name, kind));
}

// ---------------------------------------------------------------------------------------------
// Favorites (per repo, in the webview's storage)

export type Favorites = { add: string[]; remove: string[] };

/** Branches starred until the user says otherwise, as JetBrains stars the trunk. */
const DEFAULT_FAVORITES = ["refs/heads/master", "refs/heads/main", "refs/heads/dev"].flatMap((r) => [
  r,
  r.replace("refs/heads/", "refs/remotes/origin/"),
]);

const favoritesKey = (repoId: string) => `refrail.favorites.${repoId}`;

export function loadFavorites(repoId: string): Favorites {
  try {
    const saved = JSON.parse(localStorage.getItem(favoritesKey(repoId)) ?? "");
    return { add: saved.add ?? [], remove: saved.remove ?? [] };
  } catch {
    return { add: [], remove: [] };
  }
}

export function isFavorite(f: Favorites, full: string): boolean {
  return f.add.includes(full) || (DEFAULT_FAVORITES.includes(full) && !f.remove.includes(full));
}

/** The favorites with `full` starred or not, saved. */
export function setFavorite(repoId: string, f: Favorites, full: string, on: boolean): Favorites {
  const next = { add: f.add.filter((x) => x !== full), remove: f.remove.filter((x) => x !== full) };
  if (on && !DEFAULT_FAVORITES.includes(full)) next.add.push(full);
  if (!on && DEFAULT_FAVORITES.includes(full)) next.remove.push(full);
  localStorage.setItem(favoritesKey(repoId), JSON.stringify(next));
  return next;
}

// ---------------------------------------------------------------------------------------------
// One order for every branch list

const TRUNK_ORDER = ["master", "main", "dev"];

/**
 * origin's master, main, dev, then the local ones, then another remote's, then favorites, then
 * your own branches (you wrote the tip), then the rest, newest first; ties by name.
 */
export function compareBranches(a: BranchRef, b: BranchRef, favorites: Favorites, me: Identity | null): number {
  const trunk = (r: BranchRef) => {
    const slash = r.kind === "remote" ? r.name.indexOf("/") : -1;
    const i = TRUNK_ORDER.indexOf(r.name.slice(slash + 1));
    if (i < 0 || r.kind === "tag") return 99;
    const where = r.kind === "local" ? 1 : r.name.slice(0, slash) === "origin" ? 0 : 2;
    return where * TRUNK_ORDER.length + i;
  };
  const mine = (r: BranchRef) => !!me && !!r.authorEmail && me.emails.includes(r.authorEmail);
  return (
    trunk(a) - trunk(b) ||
    Number(isFavorite(favorites, b.full)) - Number(isFavorite(favorites, a.full)) ||
    Number(mine(b)) - Number(mine(a)) ||
    b.date - a.date ||
    a.name.localeCompare(b.name)
  );
}

/** Places of branches in that order, and what they have not pushed, by `rankKey`: for a list that has only names and kinds. */
export type BranchRanks = Map<string, { place: number; unpushed: number }>;

export const unpushedText = (n: number) => `${n} ${n === 1 ? "commit" : "commits"} not pushed to origin`;

export const rankKey = (r: { kind: RefKind; name: string }) => `${r.kind}:${r.name}`;

export function branchRanks(refs: BranchRef[], favorites: Favorites, me: Identity | null): BranchRanks {
  const branches = refs.filter((r) => r.kind === "local" || r.kind === "remote");
  return new Map(branches.sort((a, b) => compareBranches(a, b, favorites, me)).map((r, i) => [rankKey(r), { place: i, unpushed: r.unpushed }]));
}

/** A branch commits can be cherry-picked onto; one checked out says where, and is not offered. */
export type PickTarget = { name: string; disabled: string | null };

/** Local branches other than the trunks, in the branch tree's order. */
export function pickTargets(refs: BranchRef[], favorites: Favorites, me: Identity | null): PickTarget[] {
  return refs
    .filter((r) => r.kind === "local" && !TRUNKS.includes(r.name))
    .sort((a, b) => compareBranches(a, b, favorites, me))
    .map((r) => ({ name: r.name, disabled: r.worktree ? `checked out in ${r.worktree}` : null }));
}

// ---------------------------------------------------------------------------------------------
// The branch menu

/** The operations a branch offers, as [label, request, title]. */
export function operationsFor(ref: BranchRef, base: string): [string, OpRequest, string][] {
  const out: [string, OpRequest, string][] = [];
  const short = (name: string) => name.slice(name.indexOf("/") + 1);
  if (ref.kind === "remote" && ref.name.startsWith("origin/")) {
    const branch = short(ref.name);
    if (branch === "HEAD" || TRUNKS.includes(branch)) return out;
    out.push([`Finalize ${ref.name} into ${base}…`, { kind: "finalize", branch }, `Fast-forward ${base} on origin to this branch (review finalize)`]);
    out.push([`Delete ${ref.name}…`, { kind: "delete", refs: [ref.full] }, "Delete the branch on origin"]);
  } else if (ref.kind === "local") {
    if (TRUNKS.includes(ref.name)) return out;
    out.push([`Rebase ${ref.name} onto ${base}…`, { kind: "rebase", branch: ref.name }, "git replay its own commits onto the trunk, without a checkout, and push with a lease"]);
    if (ref.upstream?.startsWith("origin/") && !TRUNKS.includes(short(ref.upstream))) {
      out.push([`Finalize ${ref.upstream} into ${base}…`, { kind: "finalize", branch: short(ref.upstream) }, `Fast-forward ${base} on origin to ${ref.upstream}`]);
    }
    out.push([`Delete ${ref.name}…`, { kind: "delete", refs: [ref.full] }, "Delete the local branch"]);
  } else if (ref.kind === "tag") {
    out.push([`Delete tag ${ref.name}…`, { kind: "delete", refs: [ref.full] }, "Delete the tag here (not on origin)"]);
  }
  return out;
}

export type BranchActions = {
  /** The branch others are compared with ("origin/dev"), if the repo has one. */
  compareBase: string | null;
  onJump: (oid: string, name: string) => void;
  onFilterBranch: (full: string) => void;
  onCompare: (ref: BranchRef) => void;
  /** Pick the other side of a comparison with this branch. */
  onCompareWith: (ref: BranchRef) => void;
  /** Two revisions (full refs or commit ids), every difference from the left to the right. */
  onBetween: (from: string, to: string) => void;
  onOperation: (request: OpRequest) => void;
  /** Highlight a branch's commits in the graph. */
  onHighlight: (ref: BranchRef) => void;
  /** Leave these refs out of the log. */
  onHide: (fulls: string[]) => void;
};

/**
 * The branch menu, for one branch or for a ref label's group ("origin & dev"): the first ref
 * is the one shown, compared and highlighted; every ref's operations are listed.
 */
export function BranchMenu({ x, y, refs, onClose, ...a }: BranchActions & { x: number; y: number; refs: BranchRef[]; onClose: () => void }) {
  useEffect(() => {
    const escape = (e: KeyboardEvent) => e.key === "Escape" && onClose();
    document.addEventListener("mousedown", onClose);
    document.addEventListener("keydown", escape);
    window.addEventListener("blur", onClose);
    return () => {
      document.removeEventListener("mousedown", onClose);
      document.removeEventListener("keydown", escape);
      window.removeEventListener("blur", onClose);
    };
  }, [onClose]);
  const ref = refs[0];
  if (!ref) return null;
  const base = a.compareBase ?? "origin/dev";
  const ops = refs.flatMap((r) => operationsFor(r, base));
  const names = refs.map((r) => r.name).join(" and ");
  const item = (label: string, run: () => void, title?: string, disabled = false) => (
    <button
      key={label}
      className="menu-item"
      title={title}
      disabled={disabled}
      onClick={() => {
        run();
        onClose();
      }}
    >
      {label}
    </button>
  );
  return (
    <div className="context-menu" style={{ left: x, top: y }} onMouseDown={(e) => e.stopPropagation()}>
      {item(`Highlight ${ref.name}`, () => a.onHighlight(ref), "Brighten its commits in the graph and dim the rest; Esc clears it")}
      {item("Show in the log", () => a.onJump(ref.oid, ref.name))}
      {item(`Show only ${ref.name}`, () => a.onFilterBranch(ref.full), "Filter the log to this branch")}
      {item(`Hide ${names}`, () => a.onHide(refs.map((r) => r.full)), "Leave it out of the log until you show it again from the toolbar")}
      {item(
        `Compare with ${base}`,
        () => a.onCompare(ref),
        a.compareBase ? `The changes on ${ref.name} since it left ${base} (git diff ${base}...${ref.name})` : "The repo has no origin/dev, origin/main or origin/master",
        !a.compareBase || a.compareBase === ref.name,
      )}
      {item("Compare with…", () => a.onCompareWith(ref), "Pick a branch, tag or commit to compare it with: all differences, or only its changes since they parted")}
      {item("New branch here…", () => a.onOperation({ kind: "create", tag: false, name: "", at: ref.oid, push: false }), "Create a branch or a tag at this commit")}
      {ops.length > 0 && <div className="menu-separator" />}
      {ops.map(([label, request, title]) =>
        item(label, () => a.onOperation(request), title, !a.compareBase && (request.kind === "finalize" || request.kind === "rebase")),
      )}
    </div>
  );
}
