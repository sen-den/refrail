// Finding text in a viewer: the file viewer, the diffs and the CI log share one matcher, with
// the two switches every editor has, Match case (Alt+C) and Regular expression (Alt+R).

export type FindQuery = { query: string; matchCase: boolean; regex: boolean };

/** A match: the start and end of its characters in a line. */
export type Range = [number, number];

/** At most this many matches are kept for one line, and for a whole viewer. */
export const MAX_LINE_HITS = 200;
export const MAX_HITS = 20_000;

export type Matcher = {
  /** The matches in a line, at most MAX_LINE_HITS. */
  find: (text: string) => Range[];
  /** Why the regular expression is not one, or null. */
  error: string | null;
};

const NOTHING: Matcher = { find: () => [], error: null };

export function matcher(q: FindQuery): Matcher {
  if (!q.query) return NOTHING;
  if (q.regex) {
    let re: RegExp;
    try {
      re = new RegExp(q.query, q.matchCase ? "g" : "gi");
    } catch (e) {
      return { find: () => [], error: e instanceof Error ? e.message.replace(/^Invalid regular expression: \/.*\/[a-z]*: /, "") : String(e) };
    }
    return {
      error: null,
      find: (text) => {
        const out: Range[] = [];
        re.lastIndex = 0;
        let m: RegExpExecArray | null;
        while ((m = re.exec(text)) !== null && out.length < MAX_LINE_HITS) {
          // An empty match marks nothing; step past it so the loop ends.
          if (m[0].length === 0) {
            re.lastIndex++;
            continue;
          }
          out.push([m.index, m.index + m[0].length]);
        }
        return out;
      },
    };
  }
  const needle = q.matchCase ? q.query : q.query.toLowerCase();
  return {
    error: null,
    find: (text) => {
      const hay = q.matchCase ? text : text.toLowerCase();
      const out: Range[] = [];
      let at = hay.indexOf(needle);
      while (at >= 0 && out.length < MAX_LINE_HITS) {
        out.push([at, at + needle.length]);
        at = hay.indexOf(needle, at + needle.length);
      }
      return out;
    },
  };
}

/** "3 of 12", "no match", or the regular expression's error. */
export function countText(q: FindQuery, m: Matcher, at: number, total: number): string {
  if (!q.query) return "";
  if (m.error) return m.error;
  if (total === 0) return "no match";
  return `${Math.min(at, total - 1) + 1} of ${total.toLocaleString("en-US")}${total >= MAX_HITS ? "+" : ""}`;
}
