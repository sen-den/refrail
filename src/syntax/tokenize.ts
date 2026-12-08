import type { Paint } from "../paint";
import type { Lang } from "./langs";

// A small hand-written tokenizer, enough to color code that is read rather than edited: keywords,
// strings, comments, numbers, types, calls, constants, decorators, and per language the keys,
// tags and variables that make it readable. It never builds a tree; a line is scanned from the
// state the line before left (inside a block comment or a string that runs on), so a fragment
// (a hunk) is colored from its own first line.

/** Where the line before ended: inside a block comment (its closing text) or a string (its quote). */
export type State = { close: string | null; kind: "com" | "str" | null };

export const START: State = { close: null, kind: null };

const IDENT = /[A-Za-z_$][\w$]*/y;
const NUMBER = /(?:0[xX][\da-fA-F_]+|0[bB][01_]+|0[oO][0-7_]+|(?:\d[\d_]*)?\.?\d[\d_]*(?:[eE][+-]?\d+)?)[a-zA-Z]*/y;

/** Where `close` ends a string or comment from `from` on, honouring backslash escapes in strings; -1 if not on this line. */
function closing(text: string, from: number, close: string, escapes: boolean): number {
  for (let i = from; i < text.length; i++) {
    if (escapes && text[i] === "\\") {
      i++;
      continue;
    }
    if (text.startsWith(close, i)) return i + close.length;
  }
  return -1;
}

/** The next character that is not a space, from `i` on. */
function nextChar(text: string, i: number): string {
  while (i < text.length && (text[i] === " " || text[i] === "\t")) i++;
  return text[i] ?? "";
}

/** A longer line (a minified file's) stays plain and leaves the state as it found it. */
export const MAX_COLORED_LINE = 2_000;

export function tokenizeLine(text: string, lang: Lang, state: State): [Paint[], State] {
  if (text.length > MAX_COLORED_LINE) return [[], state];
  const out: Paint[] = [];
  const n = text.length;
  let i = 0;
  // Carried over from the line before.
  if (state.close !== null) {
    const end = closing(text, 0, state.close, state.kind === "str" && lang.escapes !== false);
    const cls = state.kind === "com" ? "t-com" : "t-str";
    if (end < 0) {
      if (n > 0) out.push([0, n, cls]);
      return [out, state];
    }
    out.push([0, end, cls]);
    i = end;
    state = START;
  }
  if (lang.lineStart) {
    const done = lang.lineStart(text, out);
    if (done === n) return [out, state];
    i = Math.max(i, done);
  }
  while (i < n) {
    const ch = text[i];
    if (ch === " " || ch === "\t") {
      i++;
      continue;
    }
    if (lang.special) {
      const to = lang.special(text, i, out);
      if (to > i) {
        i = to;
        continue;
      }
    }
    // Comments.
    if (lang.line?.some((c) => text.startsWith(c, i) && (c !== "#" || lang.hashAnywhere !== false || i === 0 || /\s/.test(text[i - 1])))) {
      out.push([i, n, "t-com"]);
      break;
    }
    const block = lang.blocks?.find(([open]) => text.startsWith(open, i));
    if (block) {
      const end = closing(text, i + block[0].length, block[1], false);
      if (end < 0) {
        out.push([i, n, "t-com"]);
        return [out, { close: block[1], kind: "com" }];
      }
      out.push([i, end, "t-com"]);
      i = end;
      continue;
    }
    // Strings.
    const quote = lang.quotes?.find((q) => text.startsWith(q, i));
    if (quote) {
      const close = lang.closeOf?.[quote] ?? quote;
      const end = closing(text, i + quote.length, close, lang.escapes !== false && !lang.raw?.has(quote));
      if (end < 0) {
        out.push([i, n, "t-str"]);
        if (lang.multiline?.has(quote)) return [out, { close, kind: "str" }];
        break;
      }
      const key = lang.keyStrings && nextChar(text, end) === ":";
      out.push([i, end, key ? "t-attr" : "t-str"]);
      i = end;
      continue;
    }
    // Numbers, where an identifier does not go on.
    if ((ch >= "0" && ch <= "9") || (ch === "." && text[i + 1] >= "0" && text[i + 1] <= "9")) {
      const before = text[i - 1];
      if (!before || !/[\w$]/.test(before)) {
        NUMBER.lastIndex = i;
        const m = NUMBER.exec(text);
        if (m && m[0].length > 0) {
          out.push([i, i + m[0].length, "t-num"]);
          i += m[0].length;
          continue;
        }
      }
    }
    // Decorators and attributes: @name, #[...].
    if (lang.decorator && text.startsWith(lang.decorator, i)) {
      IDENT.lastIndex = i + lang.decorator.length;
      const m = lang.decorator === "#[" ? null : IDENT.exec(text);
      if (lang.decorator === "#[") {
        const end = text.indexOf("]", i);
        const to = end < 0 ? n : end + 1;
        out.push([i, to, "t-meta"]);
        i = to;
        continue;
      }
      if (m) {
        const to = i + lang.decorator.length + m[0].length;
        out.push([i, to, "t-meta"]);
        i = to;
        continue;
      }
    }
    // Words.
    IDENT.lastIndex = i;
    const m = /[A-Za-z_$]/.test(ch) ? IDENT.exec(text) : null;
    if (m) {
      const word = m[0];
      const end = i + word.length;
      const key = lang.ci ? word.toLowerCase() : word;
      let cls: string | null = null;
      if (lang.keywords.has(key)) cls = "t-kw";
      else if (lang.consts?.has(key)) cls = "t-const";
      else if (lang.types?.has(key)) cls = "t-type";
      else if (lang.calls !== false && nextChar(text, end) === "(") cls = "t-fn";
      else if (lang.capsTypes !== false && /^[A-Z][a-z]/.test(word)) cls = "t-type";
      if (cls) out.push([i, end, cls]);
      i = end;
      continue;
    }
    i++;
  }
  return [out, state];
}

/** Each line's colors, the lines read in order from the start. */
export function tokenize(lines: readonly string[], lang: Lang, from: State = START): Paint[][] {
  const out: Paint[][] = [];
  let state = from;
  for (const line of lines) {
    const [paints, next] = tokenizeLine(line, lang, state);
    out.push(paints);
    state = next;
  }
  return out;
}
