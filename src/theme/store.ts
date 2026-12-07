// The theme in use: the settings (kept in the webview's storage, like the other display
// choices), the palette worked out from them, written as CSS variables on the root element,
// and the window's title bar and zoom kept in step. Canvases read the palette when they draw and
// redraw when it changes (useTheme); everything else follows the variables by itself.

import { useSyncExternalStore } from "react";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { alpha } from "./color.ts";
import { palette, type Contrast, type ModeChoice, type Palette } from "./palette.ts";
import { DEFAULT_PRESET, type Mode } from "./presets.ts";

export type ThemeMode = "system" | Mode;

export type ThemeSettings = {
  mode: ThemeMode;
  dark: ModeChoice;
  light: ModeChoice;
  contrast: Contrast;
  /** Font families as CSS (one name or a stack); "" is the default. */
  uiFont: string;
  codeFont: string;
  /** The interface's text size in px, 12 to 16; the whole interface scales with it. */
  uiSize: number;
};

export const UI_FONT_DEFAULT = 'Inter, "Segoe UI", system-ui, -apple-system, sans-serif';
export const CODE_FONT_DEFAULT = '"JetBrains Mono", Consolas, "Cascadia Mono", monospace';
export const SIZE_DEFAULT = 13;
export const SIZE_MIN = 12;
export const SIZE_MAX = 16;

/** Dark at first, as refrail looked before themes; System is one click away. */
export const DEFAULT_SETTINGS: ThemeSettings = {
  mode: "dark",
  dark: { preset: DEFAULT_PRESET.dark },
  light: { preset: DEFAULT_PRESET.light },
  contrast: "default",
  uiFont: "",
  codeFont: "",
  uiSize: SIZE_DEFAULT,
};

const KEY = "refrail.theme";
const HEX = /^#[0-9a-f]{6}$/i;

function cleanChoice(c: unknown, mode: Mode): ModeChoice {
  const o = (c ?? {}) as Record<string, unknown>;
  const color = (v: unknown) => (typeof v === "string" && HEX.test(v) ? v.toLowerCase() : undefined);
  return {
    preset: typeof o.preset === "string" ? o.preset : DEFAULT_PRESET[mode],
    bg: color(o.bg),
    fg: color(o.fg),
    accent: color(o.accent),
  };
}

function load(): ThemeSettings {
  try {
    const o = JSON.parse(localStorage.getItem(KEY) ?? "{}") as Partial<ThemeSettings>;
    return {
      mode: o.mode === "system" || o.mode === "light" ? o.mode : "dark",
      dark: cleanChoice(o.dark, "dark"),
      light: cleanChoice(o.light, "light"),
      contrast: o.contrast === "strong" ? "strong" : "default",
      uiFont: typeof o.uiFont === "string" ? o.uiFont : "",
      codeFont: typeof o.codeFont === "string" ? o.codeFont : "",
      uiSize: typeof o.uiSize === "number" ? Math.min(SIZE_MAX, Math.max(SIZE_MIN, Math.round(o.uiSize))) : SIZE_DEFAULT,
    };
  } catch {
    return DEFAULT_SETTINGS;
  }
}

const media = window.matchMedia("(prefers-color-scheme: dark)");
let systemDark = media.matches;
let settings = load();
let current: Palette = compute(settings);
let zoom = 1;
const listeners = new Set<() => void>();

/** The mode the settings choose now: System follows the operating system. */
export function activeMode(s: ThemeSettings = settings): Mode {
  return s.mode === "system" ? (systemDark ? "dark" : "light") : s.mode;
}

function compute(s: ThemeSettings): Palette {
  const mode = activeMode(s);
  return palette(mode, s[mode], s.contrast);
}

/** A family as typed (`Fira Code`) or as a stack (`"Fira Code", monospace`), with its fallback. */
export function fontStack(family: string, fallback: string): string {
  const f = family.trim();
  if (!f) return fallback;
  if (/[",]/.test(f)) return `${f}, ${fallback}`;
  // The fallback without the chosen family itself (Consolas is in the code font's own).
  const rest = fallback.split(",").filter((x) => x.trim().replace(/"/g, "").toLowerCase() !== f.toLowerCase());
  return [`"${f}"`, ...rest.map((x) => x.trim())].join(", ");
}

/** The interface and code font stacks in use, for a canvas. */
export const uiFontStack = () => fontStack(settings.uiFont, UI_FONT_DEFAULT);
export const codeFontStack = () => fontStack(settings.codeFont, CODE_FONT_DEFAULT);

/** Writes a palette's colors as CSS variables on an element (the root, or a preview). */
export function writeVars(el: HTMLElement, p: Palette) {
  for (const [k, v] of Object.entries(p.vars)) el.style.setProperty(`--${k}`, v);
  el.style.colorScheme = p.mode;
}

function apply() {
  current = compute(settings);
  const root = document.documentElement;
  writeVars(root, current);
  root.dataset.theme = current.mode;
  root.style.setProperty("--ui-font", fontStack(settings.uiFont, UI_FONT_DEFAULT));
  root.style.setProperty("--mono", fontStack(settings.codeFont, CODE_FONT_DEFAULT));
  // The title bar: System leaves it to the operating system; otherwise it follows the palette
  // (a background made light in the dark slot gets a light title bar).
  const follow = settings.mode === "system" && current.mode === activeMode();
  getCurrentWindow()
    .setTheme(follow ? null : current.mode)
    .catch(() => {});
  const z = settings.uiSize / SIZE_DEFAULT;
  if (z !== zoom) {
    zoom = z;
    getCurrentWebview()
      .setZoom(z)
      .catch(() => {});
  }
  for (const f of listeners) f();
}

let started = false;

/** Applies the saved theme; main.tsx calls it before the first render. */
export function startTheme() {
  if (started) return;
  started = true;
  apply();
  media.addEventListener("change", (e) => {
    systemDark = e.matches;
    if (settings.mode === "system") apply();
  });
}

export function getPalette(): Palette {
  return current;
}

export function getSettings(): ThemeSettings {
  return settings;
}

export function setSettings(next: ThemeSettings) {
  settings = next;
  localStorage.setItem(KEY, JSON.stringify(next));
  apply();
}

const subscribe = (f: () => void) => {
  listeners.add(f);
  return () => {
    listeners.delete(f);
  };
};

/** The palette in use; the component renders again when it changes. */
export function useTheme(): Palette {
  return useSyncExternalStore(subscribe, getPalette);
}

/** The settings; the component renders again when they change. */
export function useThemeSettings(): ThemeSettings {
  return useSyncExternalStore(subscribe, getSettings);
}

/** The palette's blame tint at a line's age (0 oldest, 1 newest), for a canvas. */
export function blameFill(p: Palette, age: number): string {
  return alpha(p.vars.blame, 0.05 + 0.27 * age);
}
