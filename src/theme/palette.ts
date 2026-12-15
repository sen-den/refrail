// A theme's palette: every color refrail draws with, worked out from a preset's background,
// foreground and accent (any of which the user may change) and its hues for meanings.
// Default Dark keeps the exact colors refrail had before themes: its pins below, each kept while
// the colors it is worked out from are the preset's own and the contrast is Default.

import { alpha, chroma, contrast, deltaE, hue, isDark, mix, oklch, readableOn } from "./color.ts";
import { presetById, type Mode, type Preset, type Tones } from "./presets.ts";

export type Contrast = "default" | "strong";

/** One mode's choice: a preset, and the three colors changed from it, if any. */
export type ModeChoice = { preset: string; bg?: string; fg?: string; accent?: string };

export type Palette = {
  mode: Mode;
  /** CSS custom properties, without the leading `--`. */
  vars: Record<string, string>;
  /** The graph's lanes: OKLCH lightness and chroma, and the trunks' fixed colors. */
  lane: { l: number; c: number; dev: string; main: string };
  /** The charts' categorical series and the heat ramp (low to high), per mode. */
  series: string[];
  heat: string[];
};

type Ctx = {
  mode: Mode;
  dark: boolean;
  strong: boolean;
  bg: string;
  fg: string;
  accent: string;
  tones: Tones;
  get: (name: string) => string;
};

/** Which of the three colors a token is worked out from: b(ackground), f(oreground), a(ccent). */
type Rule = [deps: string, f: (c: Ctx) => string];

const m = (c: Ctx, t: number) => mix(c.bg, c.fg, t);
const a = (c: Ctx, t: number) => mix(c.bg, c.accent, t);
const tone = (c: Ctx, name: keyof Tones, t: number) => mix(c.bg, c.tones[name], t);
/** A hue made readable on the background: `ratio` for Default, more for Strong. */
const ink = (c: Ctx, color: string, ratio: number) => readableOn(color, c.bg, c.strong ? Math.min(7, ratio * 1.5) : ratio);
/** Lines and borders: stronger with Strong contrast. */
const line = (c: Ctx, t: number) => m(c, c.strong ? t * 1.7 : t);
const dl = (c: Ctx, dark: number, light: number) => (c.dark ? dark : light);
const amber = (c: Ctx) => mix(c.tones.yellow, c.tones.orange, 0.5);
/**
 * A tinted background, `make(t)`, at `t` or less: as much as `text` still reads on at `ratio`
 * (a bright accent or hue would otherwise wash the text out).
 */
function under(c: Ctx, make: (t: number) => string, t: number, text: string, ratio: number): string {
  const need = c.strong ? Math.min(7, ratio + 1.5) : ratio;
  for (let k = t; k > 0.01; k *= 0.85) {
    const x = make(k);
    if (contrast(c.get(text), x) >= need) return x;
  }
  return make(0.01);
}

/** How far (ΔE) a selected row stands from the background, at the least. */
export const SELECTION_APART = { dark: 14, light: 9 };

/**
 * The selected row's background: the accent tinted into the background, paler while the text
 * still needs it, but never so pale that the selection stops standing out (a preset whose own
 * text is soft, like Solarized, would otherwise get a selection hardly seen). Where the text
 * then reads poorly, `on-selected` makes it darker or lighter.
 */
function selection(c: Ctx): string {
  const need = c.strong ? 6 : 4.5;
  const far = c.dark ? SELECTION_APART.dark : SELECTION_APART.light;
  const at = (t: number) => a(c, t);
  let t = dl(c, 0.4, 0.18);
  while (t > 0.02 && contrast(c.get("text"), at(t)) < need && deltaE(at(t * 0.85), c.bg) >= far) t *= 0.85;
  while (t < dl(c, 0.7, 0.45) && deltaE(at(t), c.bg) < far) t *= 1.08;
  return at(t);
}

/** In order: a rule may read (with `get`) only the tokens above it. */
const RULES: Record<string, Rule> = {
  // Surfaces
  bg: ["b", (c) => c.bg],
  panel: ["bf", (c) => m(c, 0.027)],
  hover: ["bf", (c) => m(c, dl(c, 0.05, 0.045))],
  border: ["bf", (c) => line(c, dl(c, 0.1, 0.11))],
  head: ["bf", (c) => m(c, dl(c, 0.055, 0.045))],
  stripe: ["bf", (c) => m(c, 0.04)],
  checker: ["bf", (c) => m(c, dl(c, 0.11, 0.08))],
  popup: ["bf", (c) => (c.dark ? m(c, 0.1) : c.bg)],
  "popup-border": ["bf", (c) => line(c, dl(c, 0.23, 0.17))],
  "popup-line": ["bf", (c) => line(c, dl(c, 0.175, 0.1))],
  raised: ["bf", (c) => m(c, dl(c, 0.19, 0.09))],
  "raised-hover": ["bf", (c) => m(c, dl(c, 0.3, 0.2))],
  "on-raised": ["bf", (c) => (c.dark ? readableOn("#ffffff", c.get("raised"), 7) : readableOn(c.fg, c.get("raised"), 7))],
  "line-faint": ["bf", (c) => line(c, dl(c, 0.05, 0.07))],
  shadow: ["", (c) => alpha("#000000", dl(c, 0.45, 0.18))],
  "shadow-soft": ["", (c) => alpha("#000000", dl(c, 0.4, 0.14))],
  "shadow-strong": ["", (c) => alpha("#000000", dl(c, 0.55, 0.24))],
  backdrop: ["", (c) => alpha("#000000", dl(c, 0.45, 0.28))],
  "backdrop-soft": ["", (c) => alpha("#000000", dl(c, 0.3, 0.16))],

  // Text: the preset's own, but never below 5:1 (7:1 with Strong), so it still reads at 4.5:1 on a tint; muted text reads at 3.5:1
  // even on a popup (4.5:1 with Strong), and faint at 2.2:1 (3:1).
  text: ["bf", (c) => (c.strong ? readableOn(mix(c.fg, c.dark ? "#ffffff" : "#000000", 0.35), c.bg, 7) : readableOn(c.fg, c.bg, 5))],
  muted: ["bf", (c) => {
    const r = c.strong ? 4.5 : 3.5;
    return readableOn(readableOn(m(c, c.strong ? 0.75 : dl(c, 0.59, 0.62)), c.get("popup"), r), c.get("panel"), r);
  }],
  faint: ["bf", (c) => readableOn(m(c, c.strong ? 0.55 : dl(c, 0.38, 0.42)), c.bg, c.strong ? 3 : 2.2)],
  "icon-folder": ["bf", (c) => m(c, dl(c, 0.78, 0.6))],
  "icon-file": ["bf", (c) => m(c, dl(c, 0.71, 0.55))],
  deleted: ["bf", (c) => c.get("muted")],
  "menu-hover": ["bfa", (c) => (c.dark ? under(c, (t) => m(c, t), 0.175, "text", 4.5) : under(c, (t) => a(c, t), 0.14, "text", 4.5))],

  // The accent: selection, the current branch, links
  accent: ["a", (c) => c.accent],
  "on-accent": ["a", (c) => (contrast("#ffffff", c.accent) >= 3 ? "#ffffff" : "#111111")],
  link: ["ba", (c) => ink(c, c.dark ? mix(c.accent, "#ffffff", 0.3) : c.accent, 4.5)],
  selected: ["bfa", (c) => selection(c)],
  "on-selected": ["bfa", (c) => readableOn(c.get("text"), c.get("selected"), c.strong ? 6 : 4.5)],
  "on-selected-muted": ["bfa", (c) => readableOn(mix(c.get("on-selected"), c.get("selected"), 0.35), c.get("selected"), c.strong ? 4.5 : 3.5)],
  "sel-text": ["bfa", (c) => readableOn(c.dark ? mix("#ffffff", c.accent, 0.1) : mix(c.fg, c.accent, 0.2), c.get("selected"), 4.5)],
  "sel-text-muted": ["bfa", (c) => readableOn(mix(c.get("sel-text"), c.get("selected"), 0.2), c.get("selected"), c.strong ? 4.5 : 3.5)],
  "sel-soft": ["bfa", (c) => under(c, (t) => a(c, t), dl(c, 0.2, 0.1), "sel-text", 4.5)],
  "sel-on": ["bfa", (c) => under(c, (t) => a(c, t), dl(c, 0.38, 0.2), "sel-text", 4.5)],
  "sel-edge": ["ba", (c) => a(c, dl(c, 0.55, 0.5))],
  "sel-on-edge": ["ba", (c) => a(c, dl(c, 0.65, 0.6))],
  current: ["ba", (c) => a(c, dl(c, 0.06, 0.05))],
  "current-hover": ["ba", (c) => a(c, dl(c, 0.12, 0.09))],
  picked: ["bfa", (c) => under(c, (t) => (c.dark ? mix(m(c, 0.12), c.accent, t) : a(c, t)), 0.25, "text", 4.5)],
  "picked-row": ["a", (c) => alpha(c.accent, 0.08)],
  "fold-bg": ["ba", (c) => a(c, dl(c, 0.08, 0.06))],
  "fold-text": ["bfa", (c) => readableOn(mix(c.get("muted"), c.get("link"), 0.35), c.get("fold-bg"), 3.5)],

  // Refs and file states
  star: ["b", (c) => ink(c, c.tones.yellow, 3)],
  remote: ["b", (c) => ink(c, c.tones.purple, 3)],
  "other-ref": ["b", (c) => ink(c, c.tones.blue, 3)],
  green: ["b", (c) => ink(c, c.tones.green, 4.5)],
  added: ["b", (c) => ink(c, c.tones.green, 4.5)],
  modified: ["b", (c) => ink(c, c.tones.blue, 4.5)],
  renamed: ["b", (c) => ink(c, c.tones.cyan, 4.5)],

  // Ok, failed, waiting
  ok: ["b", (c) => ink(c, c.tones.green, 4.5)],
  "ok-bg": ["b", (c) => alpha(c.get("ok"), 0.14)],
  "ok-edge": ["b", (c) => tone(c, "green", 0.4)],
  "ci-ok": ["b", (c) => ink(c, c.tones.green, 3)],
  "cl-ok": ["b", (c) => ink(c, c.tones.green, 4.5)],
  error: ["b", (c) => ink(c, c.tones.red, 4.5)],
  "ci-fail": ["b", (c) => ink(c, c.tones.red, 3)],
  danger: ["", (c) => readableOn(c.tones.red, "#ffffff", 4)],
  "on-danger": ["", () => "#ffffff"],
  killed: ["b", (c) => ink(c, c.dark ? mix(c.tones.red, "#ffffff", 0.3) : c.tones.red, 6)],
  "killed-edge": ["b", (c) => tone(c, "red", 0.35)],
  "err-bg": ["", (c) => alpha(c.tones.red, 0.14)],
  "err-text": ["bf", (c) => ink(c, c.dark ? mix(c.tones.red, "#ffffff", 0.45) : c.tones.red, 5)],
  warn: ["b", (c) => ink(c, c.tones.orange, 4.5)],
  "ci-pending": ["b", (c) => ink(c, amber(c), 3)],
  stale: ["b", (c) => ink(c, c.tones.orange, 3)],
  notice: ["b", (c) => ink(c, c.tones.yellow, 4.5)],
  // Files git ignores, in the JetBrains olive: a yellow toward green, dimmed, receding like muted text.
  ignored: ["b", (c) => ink(c, mix(c.bg, mix(c.tones.yellow, c.tones.green, 0.3), dl(c, 0.62, 0.9)), 3.5)],
  notes: ["b", (c) => ink(c, c.tones.yellow, 4.5)],
  "blocked-bg": ["b", (c) => tone(c, "orange", 0.1)],
  "blocked-edge": ["b", (c) => tone(c, "orange", 0.4)],

  // Review notes, search hits, blame
  "rv-bg": ["b", (c) => tone(c, "yellow", 0.2)],
  "rv-hover": ["b", (c) => tone(c, "yellow", 0.3)],
  "rv-edge": ["b", (c) => tone(c, "yellow", 0.5)],
  "rv-text": ["bf", (c) => readableOn(mix(c.tones.yellow, c.fg, 0.35), c.get("rv-bg"), 4.5)],
  "rv-range": ["b", (c) => ink(c, c.tones.yellow, 3)],
  "rv-list-bg": ["b", (c) => tone(c, "yellow", 0.08)],
  "rv-list-edge": ["b", (c) => tone(c, "yellow", 0.35)],
  "pending-edge": ["b", (c) => tone(c, "yellow", 0.4)],
  hit: ["", (c) => alpha(amber(c), dl(c, 0.35, 0.3))],
  "hit-current": ["", (c) => alpha(c.dark ? mix(amber(c), "#ffffff", 0.1) : amber(c), 0.8)],
  "on-hit": ["", () => "#111111"],
  blame: ["", (c) => amber(c)],

  // Moved lines
  "moved-bg": ["b", (c) => tone(c, "purple", 0.12)],
  "moved-sign": ["b", (c) => tone(c, "purple", 0.2)],
  "moved-hover": ["b", (c) => tone(c, "purple", 0.28)],
  "moved-edge": ["b", (c) => tone(c, "purple", 0.48)],
  "moved-text": ["bf", (c) => readableOn(c.dark ? mix(c.tones.purple, c.fg, 0.3) : c.tones.purple, c.get("moved-sign"), 4.5)],
  "moved-tag-text": ["bf", (c) => mix(c.get("moved-text"), c.get("text"), 0.4)],

  // Claude's summaries kept on their commits: the AI mark, and the rows a summary covers while it is hovered or open
  ai: ["b", (c) => ink(c, mix(c.tones.orange, c.tones.red, 0.35), 4.5)],
  "ai-bg": ["b", (c) => alpha(c.get("ai"), 0.16)],
  // A deploy target's label in the Log (phase 56)
  env: ["b", (c) => ink(c, c.tones.cyan, 4.5)],
  "env-bg": ["b", (c) => alpha(c.get("env"), 0.14)],
  "ai-row": ["bf", (c) => under(c, (t) => mix(c.bg, mix(c.tones.orange, c.tones.red, 0.35), t), dl(c, 0.16, 0.12), "text", 4.5)],

  // The unified diff
  "add-bg": ["b", (c) => tone(c, "green", 0.12)],
  "add-sign-bg": ["b", (c) => tone(c, "green", 0.2)],
  "add-sign": ["bf", (c) => readableOn(c.dark ? mix(c.tones.green, c.fg, 0.2) : c.tones.green, c.get("add-sign-bg"), 4)],
  "add-word": ["bf", (c) => under(c, (t) => tone(c, "green", t), dl(c, 0.34, 0.28), "text", 4.5)],
  "add-edge": ["b", (c) => tone(c, "green", 0.55)],
  "del-bg": ["b", (c) => tone(c, "red", 0.11)],
  "del-sign-bg": ["b", (c) => tone(c, "red", 0.18)],
  "del-sign": ["bf", (c) => readableOn(c.dark ? mix(c.tones.red, c.fg, 0.35) : c.tones.red, c.get("del-sign-bg"), 4)],
  "del-word": ["bf", (c) => under(c, (t) => tone(c, "red", t), dl(c, 0.32, 0.24), "text", 4.5)],
  "del-edge": ["b", (c) => tone(c, "red", 0.5)],

  // The side-by-side diff (PyCharm's colors: blue changed, green added, grey removed)
  "sbs-modify": ["b", (c) => tone(c, "blue", dl(c, 0.14, 0.1))],
  "sbs-modify-edge": ["b", (c) => tone(c, "blue", 0.45)],
  "sbs-modify-word": ["bf", (c) => under(c, (t) => tone(c, "blue", t), dl(c, 0.32, 0.24), "text", 4.5)],
  "sbs-insert": ["b", (c) => tone(c, "green", 0.12)],
  "sbs-insert-edge": ["b", (c) => tone(c, "green", 0.55)],
  "sbs-insert-word": ["bf", (c) => under(c, (t) => tone(c, "green", t), dl(c, 0.34, 0.28), "text", 4.5)],
  "sbs-delete": ["bf", (c) => m(c, 0.08)],
  "sbs-delete-edge": ["bf", (c) => line(c, dl(c, 0.3, 0.25))],
  "sbs-fold": ["ba", (c) => c.get("fold-bg")],
  "sbs-head": ["bf", (c) => c.get("head")],
  "sbs-picked": ["bfa", (c) => c.get("picked")],

  // Syntax colors (src/syntax): the preset's hues, made readable on the background
  "syn-kw": ["b", (c) => ink(c, c.tones.orange, 4.5)],
  "syn-str": ["b", (c) => ink(c, c.tones.green, 4.5)],
  "syn-com": ["bf", (c) => c.get("muted")],
  "syn-num": ["b", (c) => ink(c, c.tones.cyan, 4.5)],
  "syn-fn": ["b", (c) => ink(c, c.tones.blue, 4.5)],
  "syn-type": ["bf", (c) => ink(c, mix(c.tones.cyan, c.fg, 0.45), 4.5)],
  "syn-const": ["b", (c) => ink(c, c.tones.purple, 4.5)],
  "syn-attr": ["bf", (c) => ink(c, mix(c.tones.purple, c.fg, 0.3), 4.5)],
  "syn-tag": ["b", (c) => ink(c, c.tones.yellow, 4.5)],
  "syn-meta": ["b", (c) => ink(c, mix(c.tones.yellow, c.tones.green, 0.5), 4.5)],
  "syn-var": ["b", (c) => ink(c, mix(c.tones.purple, c.tones.red, 0.45), 4.5)],

  // Charts and the code map (the series themselves are fixed per mode, below)
  "viz-empty": ["bf", (c) => m(c, 0.06)],
  "viz-baseline": ["bf", (c) => m(c, dl(c, 0.13, 0.22))],
  "series-other": ["bf", (c) => c.get("faint")],
  "map-tree-link": ["bf", (c) => m(c, dl(c, 0.18, 0.2))],
  "map-couple-link": ["bf", (c) => m(c, dl(c, 0.94, 0.75))],
  "map-ring": ["b", (c) => alpha(c.bg, 0.55)],
};

/** Default Dark: the colors App.css and the canvases had before themes. */
const DEFAULT_DARK_PINS: Record<string, string> = {
  bg: "#191a1c",
  panel: "#1e1f22",
  hover: "#222428",
  border: "#2b2d30",
  head: "#22252b",
  stripe: "#202226",
  checker: "#2c2f35",
  popup: "#2b2d30",
  "popup-border": "#43454a",
  "popup-line": "#393b40",
  "menu-hover": "#393b40",
  raised: "#3c3f44",
  "raised-hover": "#50535a",
  "on-raised": "#ffffff",
  "line-faint": "#222428",
  text: "#d1d3d8",
  muted: "#868a91",
  faint: "#5f6268",
  "icon-folder": "#a9acb2",
  "icon-file": "#9da0a6",
  deleted: "#868a91",
  accent: "#3574f0",
  "on-accent": "#ffffff",
  link: "#6f9ef8",
  selected: "#2b4372",
  "sel-text": "#dfe6f3",
  "sel-text-muted": "#c9d3e6",
  "sel-soft": "#253048",
  "sel-on": "#2e436e",
  "sel-edge": "#35538f",
  "sel-on-edge": "#3d5c99",
  current: "#1d2335",
  "current-hover": "#222943",
  picked: "#3b4a6b",
  "fold-bg": "#1d2433",
  "fold-text": "#7d8fb3",
  star: "#d4b84a",
  ignored: "#848504",
  remote: "#a882e0",
  "other-ref": "#5b8ad6",
  green: "#6aab73",
  added: "#73bd79",
  modified: "#70aeff",
  renamed: "#43a3b8",
  ok: "#5fb865",
  "ok-edge": "#2f5c3a",
  "ci-ok": "#0ca30c",
  "cl-ok": "#4fc04f",
  error: "#f0776c",
  "ci-fail": "#e05252",
  danger: "#c94f4f",
  killed: "#ff8a8a",
  "killed-edge": "#6b3434",
  "err-bg": "rgb(224 82 82 / 0.14)",
  "err-text": "#ffb0b0",
  warn: "#e5a03b",
  "ci-pending": "#fab219",
  stale: "#d9a343",
  notice: "#e8c46a",
  notes: "#e3c46b",
  "blocked-bg": "#2f2719",
  "blocked-edge": "#6b4a1f",
  "rv-bg": "#3d3416",
  "rv-hover": "#4d4220",
  "rv-edge": "#7a6420",
  "rv-text": "#f0d58a",
  "rv-range": "#c9a43a",
  "rv-list-bg": "#2a2414",
  "rv-list-edge": "#5a4a1e",
  "pending-edge": "#6b5420",
  hit: "rgb(214 160 90 / 0.35)",
  "hit-current": "rgb(240 170 60 / 0.8)",
  blame: "#d6a05a",
  "moved-bg": "#2a2440",
  "moved-sign": "#342b50",
  "moved-hover": "#403463",
  "moved-edge": "#5b4a8a",
  "moved-text": "#b7a3e6",
  "moved-tag-text": "#cbbaf2",
  "add-bg": "#1f3325",
  "add-sign-bg": "#24402c",
  "add-sign": "#7fb88a",
  "add-word": "#2f5c3a",
  "add-edge": "#3f7a4f",
  "del-bg": "#3a2326",
  "del-sign-bg": "#47282c",
  "del-sign": "#c98c91",
  "del-word": "#6a3138",
  "del-edge": "#8a4a4a",
  "sbs-modify": "#24324a",
  "sbs-modify-edge": "#3c5a86",
  "sbs-modify-word": "#36507c",
  "sbs-insert": "#213628",
  "sbs-insert-edge": "#3d7a4d",
  "sbs-insert-word": "#2f5c3a",
  "sbs-delete": "#2c2e33",
  "sbs-delete-edge": "#5a5e66",
  "viz-empty": "#24262a",
  "viz-baseline": "#383835",
  "map-tree-link": "#3a3c41",
  "map-couple-link": "#c9ccd2",
  "map-ring": "rgb(25 26 28 / 0.55)",
};

const PINS: Record<string, Record<string, string>> = { "default-dark": DEFAULT_DARK_PINS };

/** The dataviz reference palette: the same seven hues stepped for each mode, and its blue ramp. */
const SERIES: Record<Mode, string[]> = {
  dark: ["#3987e5", "#d95926", "#199e70", "#c98500", "#d55181", "#0ca30c", "#9085e9"],
  light: ["#2a78d6", "#eb6834", "#1baf7a", "#eda100", "#e87ba4", "#008300", "#6250d6"],
};
const HEAT: Record<Mode, string[]> = {
  dark: ["#184f95", "#256abf", "#3987e5", "#6da7ec", "#9ec5f4"],
  light: ["#b7d3f6", "#86b6ef", "#5598e7", "#2a78d6", "#1c5cab"],
};
const REMOVED: Record<Mode, string> = { dark: "#e66767", light: "#e34948" };

/** The trunks' lane colors on the dark theme; the light theme darkens them to its lanes' lightness. */
const DEV_DARK = "#a3a84a";
const MAIN_DARK = "#5b8ad6";

export function palette(slot: Mode, choice: ModeChoice, contrast: Contrast, opts: { noPins?: boolean } = {}): Palette {
  const preset: Preset = presetById(choice.preset, slot);
  const changed = { b: !!choice.bg && choice.bg !== preset.bg, f: !!choice.fg && choice.fg !== preset.fg, a: !!choice.accent && choice.accent !== preset.accent };
  const strong = contrast === "strong";
  const pins = strong || opts.noPins ? undefined : PINS[preset.id];
  const vars: Record<string, string> = {};
  // A background made light in the dark slot (or dark in the light one) is drawn as what it is.
  const mode: Mode = isDark(choice.bg ?? preset.bg) ? "dark" : "light";
  const ctx: Ctx = {
    mode,
    dark: mode === "dark",
    strong,
    bg: choice.bg ?? preset.bg,
    fg: choice.fg ?? preset.fg,
    accent: choice.accent ?? preset.accent,
    tones: preset.tones,
    get: (name) => vars[name],
  };
  for (const [name, [deps, rule]] of Object.entries(RULES)) {
    const pinned = pins?.[name];
    const kept = pinned !== undefined && ![...deps].some((d) => changed[d as "b" | "f" | "a"]);
    vars[name] = kept ? pinned : rule(ctx);
  }
  const series = SERIES[mode];
  series.forEach((s, i) => (vars[`series-${i + 1}`] = s));
  HEAT[mode].forEach((s, i) => (vars[`heat-${i + 1}`] = s));
  vars["viz-series"] = series[0];
  vars["viz-added"] = series[0];
  vars["viz-removed"] = REMOVED[mode];

  const dark = ctx.dark;
  const laneL = dark ? (strong ? 0.78 : 0.72) : strong ? 0.5 : 0.56;
  const lane = {
    l: laneL,
    c: dark ? 0.12 : 0.14,
    dev: dark ? DEV_DARK : oklch(laneL - 0.02, chroma(DEV_DARK), hue(DEV_DARK)),
    main: dark ? MAIN_DARK : oklch(laneL - 0.02, chroma(MAIN_DARK), hue(MAIN_DARK)),
  };
  vars["lane-l"] = String(lane.l);
  vars["lane-c"] = String(lane.c);
  vars["lane-dev"] = lane.dev;
  vars["lane-main"] = lane.main;
  return { mode, vars, lane, series, heat: HEAT[mode] };
}

/** Every token's name, for the checks. */
export const TOKENS = Object.keys(RULES);
