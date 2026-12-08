// A CSV or TSV file as records: the separator guessed from the first records, quotes as RFC 4180
// has them (a quoted field may hold separators, doubled quotes and line breaks).

export type Csv = {
  sep: string;
  /** The records, the header first. */
  rows: string[][];
  /** The line (from 1) each record starts on. */
  lines: number[];
  /** The most fields any record has. */
  width: number;
};

const SEPARATORS = [",", ";", "\t", "|"];
/** Records read to guess the separator. */
const SAMPLE = 50;

/** A table file by its extension. */
export function isTable(path: string): boolean {
  return /\.(csv|tsv|psv)$/i.test(path);
}

/** What a separator is called in the viewer's facts. */
export function sepName(sep: string): string {
  return sep === "\t" ? "tab" : sep;
}

/**
 * The separator that splits the first records most evenly: the share of records with the most
 * common field count, then that count. A `.tsv` tries the tab first and a `.psv` the bar, so a
 * tie goes to them.
 */
export function guessSep(text: string, path = ""): string {
  const ext = path.slice(path.lastIndexOf(".") + 1).toLowerCase();
  const order = ext === "tsv" ? ["\t", ...SEPARATORS.filter((s) => s !== "\t")] : ext === "psv" ? ["|", ...SEPARATORS.filter((s) => s !== "|")] : SEPARATORS;
  let best = order[0];
  let bestScore = -1;
  for (const sep of order) {
    const { rows } = parseCsv(text, sep, SAMPLE + 1);
    // The last record of the sample may be cut short.
    const counts = rows.slice(0, Math.max(1, Math.min(rows.length - 1, SAMPLE))).map((r) => r.length);
    const tally = new Map<number, number>();
    for (const c of counts) tally.set(c, (tally.get(c) ?? 0) + 1);
    let mode = 1;
    let modeCount = 0;
    for (const [c, n] of tally) if (n > modeCount || (n === modeCount && c > mode)) [mode, modeCount] = [c, n];
    if (mode < 2) continue;
    const score = (modeCount / counts.length) * 1000 + Math.min(mode, 999);
    if (score > bestScore) [best, bestScore] = [sep, score];
  }
  return best;
}

/** At most `max` records of `text` split by `sep`. */
export function parseCsv(text: string, sep: string, max = Infinity): Csv {
  const rows: string[][] = [];
  const lines: number[] = [];
  let width = 0;
  let line = 1;
  let i = 0;
  const n = text.length;
  while (i < n && rows.length < max) {
    const row: string[] = [];
    lines.push(line);
    for (;;) {
      let field = "";
      if (text[i] === '"') {
        i++;
        for (;;) {
          const q = text.indexOf('"', i);
          if (q < 0) {
            // An unclosed quote runs to the end of the text.
            field += text.slice(i);
            line += count(text, i, n);
            i = n;
            break;
          }
          field += text.slice(i, q);
          line += count(text, i, q);
          if (text[q + 1] === '"') {
            field += '"';
            i = q + 2;
          } else {
            i = q + 1;
            break;
          }
        }
        // Anything after the closing quote, up to the separator, is kept as it is.
        while (i < n && text[i] !== sep && text[i] !== "\n") field += text[i++];
      } else {
        let end = i;
        while (end < n && text[end] !== sep && text[end] !== "\n") end++;
        field = text.slice(i, end);
        i = end;
      }
      row.push(field);
      if (i < n && text[i] === sep) {
        i++;
        continue;
      }
      if (i < n && text[i] === "\n") {
        i++;
        line++;
      }
      break;
    }
    rows.push(row);
    if (row.length > width) width = row.length;
  }
  return { sep, rows, lines, width };
}

function count(text: string, from: number, to: number): number {
  let k = 0;
  for (let i = from; i < to; i++) if (text.charCodeAt(i) === 10) k++;
  return k;
}

const NUMBER = /^[-+−]?(?:\d{1,3}(?:[   ]\d{3})+|\d+)(?:[.,]\d+)?(?:[eE][-+]?\d+)?%?$/;

/** A number as the viewer right-aligns it: `12`, `-3.5`, `180,5`, `1 234,56`, `7%`. */
export function isNumber(cell: string): boolean {
  return NUMBER.test(cell.trim());
}

/** The columns whose cells (past the header, up to 1,000 rows) are mostly numbers. */
export function numericColumns(rows: string[][], width: number): boolean[] {
  const out: boolean[] = [];
  const sample = rows.slice(1, 1001);
  for (let c = 0; c < width; c++) {
    let filled = 0;
    let numbers = 0;
    for (const r of sample) {
      const v = r[c];
      if (v === undefined || v.trim() === "") continue;
      filled++;
      if (isNumber(v)) numbers++;
    }
    out.push(filled > 0 && numbers / filled >= 0.8);
  }
  return out;
}

/** Cases checked from the console of a check build: `__refrailChecks.csv()` returns the failures. */
export function csvCases(): string[] {
  const failures: string[] = [];
  const eq = (name: string, got: unknown, want: unknown) => {
    const g = JSON.stringify(got);
    const w = JSON.stringify(want);
    if (g !== w) failures.push(`${name}: got ${g}, want ${w}`);
  };
  eq("comma", parseCsv("a,b\n1,2", ",").rows, [["a", "b"], ["1", "2"]]);
  eq("final newline", parseCsv("a,b\n1,2\n", ",").rows, [["a", "b"], ["1", "2"]]);
  eq("quotes", parseCsv('name,note\n"Doe, J.","said ""hi""\nthen left"\nx,y', ",").rows, [
    ["name", "note"],
    ["Doe, J.", 'said "hi"\nthen left'],
    ["x", "y"],
  ]);
  eq("lines", parseCsv('a\n"1\n2"\nb', ",").lines, [1, 2, 4]);
  eq("empty fields", parseCsv(",,\n", ",").rows, [["", "", ""]]);
  eq("unclosed quote", parseCsv('a,"b\nc', ",").rows, [["a", "b\nc"]]);
  eq("text after quote", parseCsv('"a"b,c', ",").rows, [["ab", "c"]]);
  eq("width", parseCsv("a,b,c\n1\n", ",").width, 3);
  // EDBO: semicolons with decimal commas; a bar; tabs.
  eq("semicolon", guessSep("ПІБ;Бал;Пільга\nІваненко;180,5;\nПетренко;175,25;так\n"), ";");
  eq("comma", guessSep("id,name\n1,a\n2,b\n"), ",");
  eq("bar", guessSep("id|name|score\n1|Коваль, О.|170\n2|b|3\n"), "|");
  eq("tab", guessSep("a\tb\n1\t2\n"), "\t");
  eq("tsv first", guessSep("a\tb,c\n1\t2,3\n", "x.tsv"), "\t");
  eq("quoted separators", guessSep('a;b\n"x;y";2\n"p;q";3\n'), ";");
  eq("one column", guessSep("only\none\n"), ",");
  eq("numbers", ["12", "-3.5", "180,5", "1 234,56", "7%", "1e5", "12a", "", "1,2,3"].map(isNumber), [true, true, true, true, true, true, false, false, false]);
  eq("numeric columns", numericColumns(parseCsv("n,v\na,1\nb,2\nc,\n", ",").rows, 2), [false, true]);
  return failures;
}
