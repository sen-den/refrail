// "Go to anything" (Ctrl+K): the query's letters in order anywhere in a name, case ignored,
// scored higher for runs of letters and for letters that start a word or a folder, and a little
// higher in a path's last part, so "mar" puts app/marks.py before docs/grammar.md.

export type Match = { score: number; at: number[] };

/** A word starts after these, and at a camelCase hump. */
const SEPARATORS = "/\\_-. ";
const START = 10;
const FOLDER = 9;
const WORD = 7;
const PLAIN = 1;
const IN_NAME = 2;
const RUN = 6;
const GAP = 1;

function bonus(text: string, j: number, nameFrom: number): number {
  const inName = j >= nameFrom ? IN_NAME : 0;
  if (j === 0) return START + inName;
  const prev = text[j - 1];
  if (prev === "/" || prev === "\\") return FOLDER + inName;
  if (SEPARATORS.includes(prev)) return WORD + inName;
  const c = text[j];
  const hump = c !== c.toLowerCase() && prev !== prev.toUpperCase() && prev === prev.toLowerCase();
  return (hump ? WORD : PLAIN) + inName;
}

// Scratch rows, grown as needed, so scoring thousands of paths allocates nothing per path.
let best = new Float64Array(0);
let from = new Int32Array(0);

/**
 * Where `query` matches `text`, or null. An empty query (spaces ignored) matches everything
 * with score 0, so the list keeps its order.
 */
export function fuzzy(query: string, text: string): Match | null {
  const q = query.replace(/\s+/g, "").toLowerCase();
  const n = q.length;
  const m = text.length;
  if (n === 0) return { score: 0, at: [] };
  if (n > m) return null;
  // Lower case by position; a letter whose lower case is longer (İ) is compared one by one.
  let low: string | string[] = text.toLowerCase();
  if (low.length !== m) {
    low = new Array<string>(m);
    for (let j = 0; j < m; j++) low[j] = text[j].toLowerCase();
  }
  // Most names fail here, before any scoring.
  let k = 0;
  for (let j = 0; j < m && k < n; j++) if (low[j] === q[k]) k++;
  if (k < n) return null;

  const nameFrom = Math.max(text.lastIndexOf("/"), text.lastIndexOf("\\")) + 1;
  if (best.length < n * m) {
    best = new Float64Array(n * m * 2);
    from = new Int32Array(n * m * 2);
  }
  const NONE = -Infinity;
  // best[i*m + j]: the best score of q[0..i] with q[i] at text[j]; from[]: where q[i-1] was.
  for (let i = 0; i < n; i++) {
    // The best of row i-1 at or before j-1, and where it was.
    let prevBest = NONE;
    let prevAt = -1;
    for (let j = 0; j < m; j++) {
      const at = i * m + j;
      if (i > 0 && j > 0) {
        const left = best[(i - 1) * m + j - 1];
        if (left > prevBest) {
          prevBest = left;
          prevAt = j - 1;
        }
      }
      best[at] = NONE;
      from[at] = -1;
      if (low[j] !== q[i]) continue;
      if (i === 0) {
        // Earlier is a little better: "ma" at the start of a name beats one deep inside it.
        best[at] = bonus(text, j, nameFrom) - j * 0.01;
        continue;
      }
      if (j === 0) continue;
      const run = best[(i - 1) * m + j - 1];
      const jump = prevBest - GAP;
      if (run === NONE && prevBest === NONE) continue;
      const b = bonus(text, j, nameFrom);
      if (run !== NONE && run + RUN >= jump) {
        best[at] = run + RUN + b;
        from[at] = j - 1;
      } else {
        best[at] = jump + b;
        from[at] = prevAt;
      }
    }
  }
  let end = -1;
  let top = NONE;
  for (let j = 0; j < m; j++) {
    const s = best[(n - 1) * m + j];
    if (s > top) {
      top = s;
      end = j;
    }
  }
  if (end < 0) return null;
  const at: number[] = new Array(n);
  for (let i = n - 1, j = end; i >= 0; i--) {
    at[i] = j;
    j = from[i * m + j];
  }
  // Of two equal matches the shorter name wins.
  return { score: top - m * 0.001, at };
}

/** An entry of the box: what it is, the name it is found by, and what picking it does. */
export type GoItem = {
  key: string;
  kind: "repo" | "project" | "branch" | "remote" | "tag" | "file" | "commit" | "command" | "bookmark";
  label: string;
  detail?: string;
  run: () => void;
};

export type Ranked = { item: GoItem; at: number[] };

/** Most entries shown. */
export const SHOWN = 50;

/**
 * The entries `query` finds: recent picks first (most recent first), then the rest by score,
 * ties in the given order; at most `limit`. Also how many matched in all.
 */
export function rank(items: GoItem[], query: string, recent: string[], limit = SHOWN): { shown: Ranked[]; total: number } {
  const order = new Map(recent.map((k, i) => [k, i]));
  const found: { r: Ranked; score: number; recent: number; index: number }[] = [];
  items.forEach((item, index) => {
    const m = fuzzy(query, item.label);
    if (m) found.push({ r: { item, at: m.at }, score: m.score, recent: order.get(item.key) ?? Infinity, index });
  });
  found.sort((a, b) => a.recent - b.recent || b.score - a.score || a.index - b.index);
  return { shown: found.slice(0, limit).map((f) => f.r), total: found.length };
}

/** Cases checked from the console of a check build: `__refrailChecks.goto()` returns the failures. */
export function gotoCases(): string[] {
  const failures: string[] = [];
  const item = (label: string, kind: GoItem["kind"] = "file"): GoItem => ({ key: `${kind}:${label}`, kind, label, run: () => {} });
  const labels = (query: string, names: string[], recent: string[] = []) => rank(names.map((n) => item(n)), query, recent).shown.map((r) => r.item.label);
  const expect = (what: string, got: unknown, want: unknown) => {
    if (JSON.stringify(got) !== JSON.stringify(want)) failures.push(`${what}: got ${JSON.stringify(got)}, want ${JSON.stringify(want)}`);
  };

  const files = ["README.md", "docs/grammar.md", "app/marks.py", "app/interpret.py", "docs/retake.md", "docs/оцінки.md", "docs/the retake rules.md"];
  expect("mar", labels("mar", files), ["app/marks.py", "docs/grammar.md"]);
  expect("MAR, case ignored", labels("MAR", files)[0], "app/marks.py");
  expect("mar's letters", fuzzy("mar", "app/marks.py")?.at, [4, 5, 6]);
  expect("ret, a name's start before a run inside a word", labels("ret", files).slice(0, 2), ["docs/retake.md", "docs/the retake rules.md"]);
  expect("оц, Cyrillic", labels("оц", files), ["docs/оцінки.md"]);
  expect("ОЦІН, Cyrillic capitals", labels("ОЦІН", files), ["docs/оцінки.md"]);
  expect("a space is ignored", labels("retake rules", files), ["docs/the retake rules.md"]);
  expect("an empty query keeps the order", labels("", files), files);
  expect("spaces only are empty", labels("  ", files).length, files.length);
  expect("a query longer than the name", fuzzy("readme.md!", "README.md"), null);
  expect("letters out of order", fuzzy("ram", "app/marks.py"), null);
  expect("recent picks first", labels("", files, ["file:docs/retake.md", "file:app/marks.py"]).slice(0, 3), ["docs/retake.md", "app/marks.py", "README.md"]);
  expect("a recent pick that does not match stays out", labels("оц", files, ["file:docs/retake.md"]), ["docs/оцінки.md"]);
  expect("camelCase humps", labels("gt", ["src/goto/match.ts", "src/GoTo.tsx"])[0], "src/GoTo.tsx");
  expect("folder starts", labels("sgm", ["src/goto/match.ts", "src/signum.ts"])[0], "src/goto/match.ts");
  const many = Array.from({ length: 120 }, (_, i) => `f${i}.txt`);
  const r = rank(many.map((n) => item(n)), "f", []);
  expect("at most 50 shown, all counted", [r.shown.length, r.total], [SHOWN, 120]);
  return failures;
}
