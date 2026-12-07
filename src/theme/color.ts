// Color arithmetic for the themes: sRGB mixes for the surfaces, OKLCH for moving a color's
// lightness until it reads on a background, and WCAG contrast to say when it does.
// No DOM here, so `node` can run the palette checks on it directly.

export type Rgb = { r: number; g: number; b: number; a: number };

export function parse(color: string): Rgb {
  const c = color.trim();
  if (c.startsWith("#")) {
    let h = c.slice(1);
    if (h.length === 3 || h.length === 4) h = [...h].map((x) => x + x).join("");
    const n = (i: number) => parseInt(h.slice(i, i + 2), 16);
    return { r: n(0), g: n(2), b: n(4), a: h.length === 8 ? n(6) / 255 : 1 };
  }
  const m = c.match(/^rgba?\(([^)]*)\)$/);
  if (m) {
    const parts = m[1].split(/[\s,/]+/).filter(Boolean).map(Number);
    return { r: parts[0], g: parts[1], b: parts[2], a: parts.length > 3 ? parts[3] : 1 };
  }
  throw new Error(`not a color: ${color}`);
}

const hex2 = (v: number) => Math.round(Math.min(255, Math.max(0, v))).toString(16).padStart(2, "0");

/** `#rrggbb`, or `rgb(r g b / a)` when it is see-through. */
export function format(c: Rgb): string {
  if (c.a < 1) return `rgb(${Math.round(c.r)} ${Math.round(c.g)} ${Math.round(c.b)} / ${+c.a.toFixed(3)})`;
  return `#${hex2(c.r)}${hex2(c.g)}${hex2(c.b)}`;
}

/** `a` moved toward `b` by `t` (0 is `a`, 1 is `b`), in sRGB as CSS `color-mix(in srgb)` does. */
export function mix(a: string, b: string, t: number): string {
  const x = parse(a);
  const y = parse(b);
  const k = Math.min(1, Math.max(0, t));
  return format({ r: x.r + (y.r - x.r) * k, g: x.g + (y.g - x.g) * k, b: x.b + (y.b - x.b) * k, a: 1 });
}

/** The color at `alpha` opacity. */
export function alpha(color: string, a: number): string {
  return format({ ...parse(color), a });
}

const lin = (v: number) => {
  const s = v / 255;
  return s <= 0.04045 ? s / 12.92 : ((s + 0.055) / 1.055) ** 2.4;
};
const gam = (v: number) => 255 * (v <= 0.0031308 ? 12.92 * v : 1.055 * v ** (1 / 2.4) - 0.055);

/** WCAG relative luminance. */
export function luminance(color: string): number {
  const c = parse(color);
  return 0.2126 * lin(c.r) + 0.7152 * lin(c.g) + 0.0722 * lin(c.b);
}

/** WCAG contrast ratio, 1 to 21. */
export function contrast(a: string, b: string): number {
  const x = luminance(a);
  const y = luminance(b);
  return (Math.max(x, y) + 0.05) / (Math.min(x, y) + 0.05);
}

export const isDark = (bg: string) => luminance(bg) < 0.18;

// OKLab (Björn Ottosson), for changing lightness without shifting the hue.
type Lch = { l: number; c: number; h: number };

function toOklch(color: string): Lch {
  const { r, g, b } = parse(color);
  const R = lin(r);
  const G = lin(g);
  const B = lin(b);
  const l = Math.cbrt(0.4122214708 * R + 0.5363325363 * G + 0.0514459929 * B);
  const m = Math.cbrt(0.2119034982 * R + 0.6806995451 * G + 0.1073969566 * B);
  const s = Math.cbrt(0.0883024619 * R + 0.2817188376 * G + 0.6299787005 * B);
  const L = 0.2104542553 * l + 0.793617785 * m - 0.0040720468 * s;
  const A = 1.9779984951 * l - 2.428592205 * m + 0.4505937099 * s;
  const Bb = 0.0259040371 * l + 0.7827717662 * m - 0.808675766 * s;
  return { l: L, c: Math.hypot(A, Bb), h: (Math.atan2(Bb, A) * 180) / Math.PI };
}

function lchToRgb({ l: L, c, h }: Lch): [number, number, number] {
  const A = c * Math.cos((h * Math.PI) / 180);
  const B = c * Math.sin((h * Math.PI) / 180);
  const l = (L + 0.3963377774 * A + 0.2158037573 * B) ** 3;
  const m = (L - 0.1055613458 * A - 0.0638541728 * B) ** 3;
  const s = (L - 0.0894841775 * A - 1.291485548 * B) ** 3;
  return [
    4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s,
    -1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s,
    -0.0041960863 * l - 0.7034186147 * m + 1.707608702 * s,
  ];
}

/** An OKLCH color as hex, its chroma lowered until it fits in sRGB. */
export function oklch(l: number, c: number, h: number): string {
  let chroma = c;
  for (let i = 0; i < 24; i++) {
    const rgb = lchToRgb({ l, c: chroma, h });
    if (rgb.every((v) => v >= -0.0005 && v <= 1.0005)) {
      return format({ r: gam(Math.max(0, rgb[0])), g: gam(Math.max(0, rgb[1])), b: gam(Math.max(0, rgb[2])), a: 1 });
    }
    chroma *= 0.88;
  }
  return format({ r: gam(Math.max(0, Math.min(1, l))), g: gam(Math.max(0, Math.min(1, l))), b: gam(Math.max(0, Math.min(1, l))), a: 1 });
}

export const lightness = (color: string) => toOklch(color).l;
export const hue = (color: string) => toOklch(color).h;
export const chroma = (color: string) => toOklch(color).c;

/**
 * The color with its OKLCH lightness moved away from `bg` just far enough to reach `ratio`
 * against it, hue and chroma kept (chroma only as far as sRGB allows). A color that already
 * reaches it is returned as it is.
 */
export function readableOn(color: string, bg: string, ratio: number): string {
  if (contrast(color, bg) >= ratio) return format({ ...parse(color), a: 1 });
  const { l, c, h } = toOklch(color);
  const up = isDark(bg);
  let lo = l;
  let hi = up ? 1 : 0;
  if (contrast(oklch(hi, c, h), bg) < ratio) return oklch(hi, c, h);
  for (let i = 0; i < 20; i++) {
    const mid = (lo + hi) / 2;
    if (contrast(oklch(mid, c, h), bg) >= ratio) hi = mid;
    else lo = mid;
  }
  return oklch(hi, c, h);
}

/** White or near-black, whichever reads better on `bg`. */
export function inkOn(bg: string): string {
  return contrast("#ffffff", bg) >= contrast("#111111", bg) ? "#ffffff" : "#111111";
}

/** A distance between two colors in OKLab × 100 (about 2 is the smallest difference seen). */
export function deltaE(a: string, b: string): number {
  const x = toOklch(a);
  const y = toOklch(b);
  const ax = x.c * Math.cos((x.h * Math.PI) / 180);
  const bx = x.c * Math.sin((x.h * Math.PI) / 180);
  const ay = y.c * Math.cos((y.h * Math.PI) / 180);
  const by = y.c * Math.sin((y.h * Math.PI) / 180);
  return 100 * Math.hypot(x.l - y.l, ax - ay, bx - by);
}
