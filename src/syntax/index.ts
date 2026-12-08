import type { Paint } from "../paint";
import type { DiffLine } from "../types";
import type { Lang } from "./langs";
import { START, tokenizeLine } from "./tokenize";

export { langOf, type Lang } from "./langs";
export { START, tokenize, tokenizeLine, type State } from "./tokenize";

/** A file longer than this is drawn without colors: reading it whole first would hold up the view. */
export const MAX_SYNTAX_LINES = 50_000;

/**
 * The colors of a hunk's lines: its old side (unchanged and removed lines) and its new side
 * (unchanged and added lines) each read in order, so a string or comment that runs over lines
 * is followed on each side; an unchanged line takes the new side's colors.
 */
export function hunkSyntax(lines: readonly DiffLine[], lang: Lang): (Paint[] | null)[] {
  const out: (Paint[] | null)[] = new Array(lines.length).fill(null);
  let before = START;
  let after = START;
  lines.forEach((l, i) => {
    if (l.kind === "\\") return;
    if (l.kind !== "+") {
      const [p, s] = tokenizeLine(l.text, lang, before);
      before = s;
      out[i] = p;
    }
    if (l.kind !== "-") {
      const [p, s] = tokenizeLine(l.text, lang, after);
      after = s;
      out[i] = p;
    }
  });
  return out;
}

/** Spaces and tabs, for "Show spaces and tabs": a run of spaces is dotted, a tab has an arrow. */
export function wsPaint(text: string): Paint[] | null {
  let out: Paint[] | null = null;
  for (let i = 0; i < text.length; i++) {
    const ch = text[i];
    if (ch === "\t") (out ??= []).push([i, i + 1, "ws-tab"]);
    else if (ch === " ") {
      let k = i;
      while (k < text.length && text[k] === " ") k++;
      (out ??= []).push([i, k, "ws-sp"]);
      i = k - 1;
    }
  }
  return out;
}
