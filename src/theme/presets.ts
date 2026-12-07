// The theme presets: each a background, a foreground and an accent (the three a user can
// change), and the preset's own hues for what has a meaning: added and removed, ok and failed,
// warnings, tags, moved lines. Every other color is worked out from these in palette.ts.

export type Mode = "dark" | "light";

export type Tones = {
  green: string;
  red: string;
  yellow: string;
  orange: string;
  blue: string;
  purple: string;
  cyan: string;
};

export type Preset = {
  id: string;
  name: string;
  mode: Mode;
  bg: string;
  fg: string;
  accent: string;
  tones: Tones;
};

/** The JetBrains New UI hues, as refrail has used them since phase 2. */
const JETBRAINS_DARK: Tones = {
  green: "#6aab73",
  red: "#f0776c",
  yellow: "#d4b84a",
  orange: "#e5a03b",
  blue: "#70aeff",
  purple: "#a882e0",
  cyan: "#43a3b8",
};

const SOLARIZED: Tones = {
  green: "#859900",
  red: "#dc322f",
  yellow: "#b58900",
  orange: "#cb4b16",
  blue: "#268bd2",
  purple: "#6c71c4",
  cyan: "#2aa198",
};

export const PRESETS: Preset[] = [
  // Dark
  { id: "default-dark", name: "Default Dark", mode: "dark", bg: "#191a1c", fg: "#d1d3d8", accent: "#3574f0", tones: JETBRAINS_DARK },
  {
    id: "catppuccin",
    name: "Catppuccin",
    mode: "dark",
    bg: "#1e1e2e",
    fg: "#cdd6f4",
    accent: "#cba6f7",
    tones: { green: "#a6e3a1", red: "#f38ba8", yellow: "#f9e2af", orange: "#fab387", blue: "#89b4fa", purple: "#cba6f7", cyan: "#94e2d5" },
  },
  {
    id: "dracula",
    name: "Dracula",
    mode: "dark",
    bg: "#282a36",
    fg: "#f8f8f2",
    accent: "#bd93f9",
    tones: { green: "#50fa7b", red: "#ff5555", yellow: "#f1fa8c", orange: "#ffb86c", blue: "#8aa9ff", purple: "#ff79c6", cyan: "#8be9fd" },
  },
  {
    id: "everforest",
    name: "Everforest",
    mode: "dark",
    bg: "#2d353b",
    fg: "#d3c6aa",
    accent: "#a7c080",
    tones: { green: "#a7c080", red: "#e67e80", yellow: "#dbbc7f", orange: "#e69875", blue: "#7fbbb3", purple: "#d699b6", cyan: "#83c092" },
  },
  {
    id: "gruvbox-material",
    name: "Gruvbox Material",
    mode: "dark",
    bg: "#282828",
    fg: "#d4be98",
    accent: "#7daea3",
    tones: { green: "#a9b665", red: "#ea6962", yellow: "#d8a657", orange: "#e78a4e", blue: "#7daea3", purple: "#d3869b", cyan: "#89b482" },
  },
  {
    id: "monokai",
    name: "Monokai",
    mode: "dark",
    bg: "#272822",
    fg: "#f8f8f2",
    accent: "#66d9ef",
    tones: { green: "#a6e22e", red: "#f92672", yellow: "#e6db74", orange: "#fd971f", blue: "#66d9ef", purple: "#ae81ff", cyan: "#a1efe4" },
  },
  {
    id: "nord",
    name: "Nord",
    mode: "dark",
    bg: "#2e3440",
    fg: "#d8dee9",
    accent: "#88c0d0",
    tones: { green: "#a3be8c", red: "#bf616a", yellow: "#ebcb8b", orange: "#d08770", blue: "#81a1c1", purple: "#b48ead", cyan: "#8fbcbb" },
  },
  {
    id: "one-dark-pro",
    name: "One Dark Pro",
    mode: "dark",
    bg: "#282c34",
    fg: "#abb2bf",
    accent: "#61afef",
    tones: { green: "#98c379", red: "#e06c75", yellow: "#e5c07b", orange: "#d19a66", blue: "#61afef", purple: "#c678dd", cyan: "#56b6c2" },
  },
  {
    id: "tokyo-night",
    name: "Tokyo Night",
    mode: "dark",
    bg: "#1a1b26",
    fg: "#c0caf5",
    accent: "#7aa2f7",
    tones: { green: "#9ece6a", red: "#f7768e", yellow: "#e0af68", orange: "#ff9e64", blue: "#7aa2f7", purple: "#bb9af7", cyan: "#7dcfff" },
  },
  { id: "solarized-dark", name: "Solarized Dark", mode: "dark", bg: "#002b36", fg: "#93a1a1", accent: "#268bd2", tones: SOLARIZED },
  {
    id: "vesper",
    name: "Vesper",
    mode: "dark",
    bg: "#101010",
    fg: "#e8e8e8",
    accent: "#ffc799",
    tones: { green: "#99ffe4", red: "#ff8080", yellow: "#ffc799", orange: "#ffb070", blue: "#a8c8ff", purple: "#c8a8ff", cyan: "#99ffe4" },
  },
  // Light
  {
    id: "default-light",
    name: "Default Light",
    mode: "light",
    bg: "#ffffff",
    fg: "#1e1f22",
    accent: "#3574f0",
    tones: { green: "#208a3c", red: "#d83b3b", yellow: "#a87b00", orange: "#c46a12", blue: "#2f6fe4", purple: "#8250df", cyan: "#0e8296" },
  },
  {
    id: "catppuccin-latte",
    name: "Catppuccin Latte",
    mode: "light",
    bg: "#eff1f5",
    fg: "#4c4f69",
    accent: "#8839ef",
    tones: { green: "#40a02b", red: "#d20f39", yellow: "#df8e1d", orange: "#fe640b", blue: "#1e66f5", purple: "#8839ef", cyan: "#179299" },
  },
  { id: "solarized-light", name: "Solarized Light", mode: "light", bg: "#fdf6e3", fg: "#586e75", accent: "#268bd2", tones: SOLARIZED },
  {
    id: "everforest-light",
    name: "Everforest Light",
    mode: "light",
    bg: "#fdf6e3",
    fg: "#5c6a72",
    accent: "#8da101",
    tones: { green: "#8da101", red: "#f85552", yellow: "#dfa000", orange: "#f57d26", blue: "#3a94c5", purple: "#df69ba", cyan: "#35a77c" },
  },
  {
    id: "gruvbox-light",
    name: "Gruvbox Light",
    mode: "light",
    bg: "#fbf1c7",
    fg: "#3c3836",
    accent: "#076678",
    tones: { green: "#79740e", red: "#9d0006", yellow: "#b57614", orange: "#af3a03", blue: "#076678", purple: "#8f3f71", cyan: "#427b58" },
  },
  {
    id: "one-light",
    name: "One Light",
    mode: "light",
    bg: "#fafafa",
    fg: "#383a42",
    accent: "#4078f2",
    tones: { green: "#50a14f", red: "#e45649", yellow: "#c18401", orange: "#986801", blue: "#4078f2", purple: "#a626a4", cyan: "#0184bc" },
  },
];

export const DEFAULT_PRESET: Record<Mode, string> = { dark: "default-dark", light: "default-light" };

export function presetById(id: string, mode: Mode): Preset {
  return PRESETS.find((p) => p.id === id && p.mode === mode) ?? PRESETS.find((p) => p.id === DEFAULT_PRESET[mode])!;
}
