// The themes' own cases: every preset, at Default and Strong contrast, keeps its text readable
// on what it sits on. Run from a check build's console (__refrailChecks.theme) or with node.

import { contrast, deltaE } from "./color.ts";
import { palette, SELECTION_APART, TOKENS, type Contrast } from "./palette.ts";
import { PRESETS } from "./presets.ts";

/** [text, what it sits on, Default minimum, Strong minimum] */
const PAIRS: [string, string, number, number][] = [
  ["text", "bg", 4.5, 7],
  ["text", "panel", 4.3, 6.5],
  ["text", "popup", 4.3, 6.5],
  ["muted", "bg", 3.5, 4.5],
  ["muted", "panel", 3.5, 4.5],
  ["muted", "popup", 3.5, 4.5],
  ["faint", "bg", 2.2, 3],
  ["link", "bg", 4.5, 6.5],
  ["sel-text", "selected", 4.5, 4.5],
  ["on-selected", "selected", 4.5, 6],
  ["sel-text-muted", "selected", 3.5, 4.5],
  ["on-selected-muted", "selected", 3.5, 4.5],
  ["sel-text", "sel-soft", 4.5, 4.5],
  ["sel-text", "sel-on", 4.5, 4.5],
  ["on-accent", "accent", 3, 3],
  ["on-danger", "danger", 4, 4],
  ["on-raised", "raised", 4.5, 4.5],
  ["added", "bg", 4.5, 6.5],
  ["modified", "bg", 4.5, 6.5],
  ["renamed", "bg", 4.5, 6.5],
  ["error", "bg", 4.5, 6.5],
  ["warn", "bg", 4.5, 6.5],
  ["ok", "bg", 4.5, 6.5],
  ["rv-text", "rv-bg", 4.5, 4.5],
  ["fold-text", "fold-bg", 3.5, 3.5],
  ["add-sign", "add-sign-bg", 3.5, 3.5],
  ["del-sign", "del-sign-bg", 3.5, 3.5],
  ["moved-text", "moved-sign", 3.5, 3.5],
  ["text", "add-word", 4.5, 6],
  ["text", "del-word", 4.5, 6],
  ["text", "sbs-modify-word", 4.5, 6],
  ["text", "sbs-insert-word", 4.5, 6],
  ["text", "menu-hover", 4.5, 6],
  ["text", "picked", 4.5, 6],
  ["err-text", "bg", 4.5, 6.5],
  ["killed", "bg", 4.5, 6.5],
  ["notice", "bg", 4.5, 6.5],
  ["ai", "bg", 4.5, 6.5],
  ["env", "bg", 4.5, 6.5],
  ["text", "ai-row", 4.5, 6],
  ["ignored", "bg", 3.5, 4.5],
  ["star", "bg", 3, 4.5],
  ["remote", "bg", 3, 4.5],
  ["other-ref", "bg", 3, 4.5],
  ["ci-ok", "bg", 3, 4.5],
  ["ci-fail", "bg", 3, 4.5],
  ["ci-pending", "bg", 3, 4.5],
  ["syn-kw", "bg", 4.5, 6.5],
  ["syn-str", "bg", 4.5, 6.5],
  ["syn-com", "bg", 3.5, 4.5],
  ["syn-num", "bg", 4.5, 6.5],
  ["syn-fn", "bg", 4.5, 6.5],
  ["syn-type", "bg", 4.5, 6.5],
  ["syn-const", "bg", 4.5, 6.5],
  ["syn-attr", "bg", 4.5, 6.5],
  ["syn-tag", "bg", 4.5, 6.5],
  ["syn-meta", "bg", 4.5, 6.5],
  ["syn-var", "bg", 4.5, 6.5],
];

/** Each failure as a line; none when every preset passes. */
export function themeCases(): string[] {
  const out: string[] = [];
  for (const level of ["default", "strong"] as Contrast[]) {
    for (const p of PRESETS) {
      const v = palette(p.mode, { preset: p.id }, level).vars;
      for (const t of TOKENS) if (!v[t]) out.push(`${p.name}: no ${t}`);
      for (const [f, b, def, str] of PAIRS) {
        const min = level === "strong" ? str : def;
        const r = contrast(v[f], v[b]);
        if (r < min) out.push(`${p.name} (${level}): ${f} on ${b} is ${r.toFixed(2)}:1, under ${min}`);
      }
      const far = p.mode === "dark" ? SELECTION_APART.dark : SELECTION_APART.light;
      const apart = deltaE(v.selected, v.bg);
      if (apart < far - 0.5) out.push(`${p.name} (${level}): the selection stands ${apart.toFixed(1)} from the background, under ${far}`);
    }
  }
  // Changed colors: a light background in the dark slot, a dark one in the light slot, a bright accent.
  const odd = [
    palette("dark", { preset: "default-dark", bg: "#f4f1ea" }, "default"),
    palette("light", { preset: "default-light", bg: "#202020", fg: "#e0e0e0" }, "default"),
    palette("dark", { preset: "nord", accent: "#ffee00" }, "default"),
    palette("light", { preset: "one-light", accent: "#00ff88" }, "strong"),
  ];
  odd.forEach((pal, i) => {
    for (const [f, b, def, str] of PAIRS) {
      const min = i === 3 ? str : def;
      const r = contrast(pal.vars[f], pal.vars[b]);
      if (r < min) out.push(`changed colors ${i + 1}: ${f} on ${b} is ${r.toFixed(2)}:1, under ${min}`);
    }
  });
  return out;
}
