/**
 * Which words of a changed block changed, as PyCharm's "Highlight words" marks them: the block's
 * removed lines and its added lines are split into words, spaces and single signs, the longest
 * common sequence of those is kept, and what is left on each side is marked, line by line.
 */

/** [start, end) of a line's text. */
export type Range = [number, number];

/** Words, runs of spaces, a line break, or one other sign. */
const TOKEN = /[\p{L}\p{N}_]+|[^\S\n]+|\n|[^\p{L}\p{N}_\s]/gu;

/** Cells of the comparison table at most; a bigger block is marked line by line. */
const CELLS_MAX = 250_000;
/** A block whose sides keep less than this share of their text is a rewrite, left unmarked. */
const KEPT_MIN = 0.3;

type Token = { text: string; line: number; start: number };

function tokens(lines: string[]): Token[] {
  const out: Token[] = [];
  lines.forEach((line, i) => {
    if (i > 0) out.push({ text: "\n", line: i - 1, start: lines[i - 1].length });
    for (const m of line.matchAll(TOKEN)) out.push({ text: m[0], line: i, start: m.index });
  });
  return out;
}

/** Which tokens of each side are in a longest common sequence. */
function common(a: Token[], b: Token[]): [boolean[], boolean[]] {
  const n = a.length;
  const m = b.length;
  const w = m + 1;
  const table = new Uint32Array((n + 1) * w);
  for (let i = n - 1; i >= 0; i--)
    for (let j = m - 1; j >= 0; j--)
      table[i * w + j] = a[i].text === b[j].text ? table[(i + 1) * w + j + 1] + 1 : Math.max(table[(i + 1) * w + j], table[i * w + j + 1]);
  const keptA = new Array<boolean>(n).fill(false);
  const keptB = new Array<boolean>(m).fill(false);
  let i = 0;
  let j = 0;
  while (i < n && j < m) {
    if (a[i].text === b[j].text) {
      keptA[i++] = true;
      keptB[j++] = true;
    } else if (table[(i + 1) * w + j] >= table[i * w + j + 1]) i++;
    else j++;
  }
  return [keptA, keptB];
}

const blank = (t: Token) => t.text.trim() === "";

/** The changed ranges of each line: tokens not kept, with the spaces between two of them. */
function ranges(lines: string[], toks: Token[], kept: boolean[]): Range[][] {
  const out: Range[][] = lines.map(() => []);
  for (let k = 0; k < toks.length; k++) {
    const t = toks[k];
    if (kept[k] || t.text === "\n") continue;
    const list = out[t.line];
    const last = list[list.length - 1];
    const end = t.start + t.text.length;
    // Joined to the previous range when only kept spaces lie between them on the line.
    if (last) {
      const between = lines[t.line].slice(last[1], t.start);
      if (between.trim() === "") {
        last[1] = end;
        continue;
      }
    }
    list.push([t.start, end]);
  }
  return out;
}

/** Characters other than spaces among the tokens, and among those kept. */
function share(toks: Token[], kept: boolean[]): number {
  let all = 0;
  let same = 0;
  toks.forEach((t, k) => {
    if (blank(t)) return;
    all += t.text.length;
    if (kept[k]) same += t.text.length;
  });
  return all === 0 ? 1 : same / all;
}

/** The differing middle of two lines: its start, and its end in each. */
function middle(a: string, b: string): [number, number, number] {
  let pre = 0;
  while (pre < a.length && pre < b.length && a[pre] === b[pre]) pre++;
  let post = 0;
  while (post < a.length - pre && post < b.length - pre && a[a.length - 1 - post] === b[b.length - 1 - post]) post++;
  return [pre, a.length - post, b.length - post];
}

/** A block too big to compare word by word: pairs its lines in order and marks each pair's middle. */
function byLines(removed: string[], added: string[]): { removed: Range[][]; added: Range[][] } {
  const r: Range[][] = removed.map(() => []);
  const a: Range[][] = added.map(() => []);
  for (let k = 0; k < Math.min(removed.length, added.length); k++) {
    const [start, endR, endA] = middle(removed[k], added[k]);
    const kept = start + (removed[k].length - endR);
    if (kept < Math.min(removed[k].length, added[k].length) * 0.2 && kept < 4) continue;
    if (start < endR) r[k].push([start, endR]);
    if (start < endA) a[k].push([start, endA]);
  }
  return { removed: r, added: a };
}

/**
 * The changed words of each removed and added line of a block, or null when there is nothing to
 * mark: one side is empty (a whole insertion or removal), or the block was rewritten.
 */
export function blockWords(removed: string[], added: string[]): { removed: Range[][]; added: Range[][] } | null {
  if (removed.length === 0 || added.length === 0) return null;
  const a = tokens(removed);
  const b = tokens(added);
  if ((a.length + 1) * (b.length + 1) > CELLS_MAX) return byLines(removed, added);
  const [keptA, keptB] = common(a, b);
  if (share(a, keptA) < KEPT_MIN && share(b, keptB) < KEPT_MIN) return null;
  return { removed: ranges(removed, a, keptA), added: ranges(added, b, keptB) };
}
