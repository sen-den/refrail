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

export type Discovery = {
  roots: string[];
  repos: Repo[];
  elapsedMs: number;
  watchErrors: [string, string][];
};

export type GraphSummary = {
  key: string;
  rows: number;
  headRow: number | null;
  heads: number;
  logMs: number;
  layoutMs: number;
  longEdgeMin: number;
  longEdgeVisible: number;
};

export type RefLabel = {
  name: string;
  kind: "head" | "local" | "remote" | "tag" | "other";
  current: boolean;
};

export type Line = { from: number; to: number; up: boolean; color: number };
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
  lane: number;
  color: number;
  width: number;
  lines: Line[];
  arrows: Arrow[];
};
