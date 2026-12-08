import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { colorId, laneColor } from "../branches";
import FileIcon from "../FileIcon";
import RefLabels from "../log/RefLabels";
import { ROW_H, graphWidth, paintGraph } from "../log/paint";
import type { GraphRow, Line, RefLabel } from "../types";
import { setCodePrefs, useCodePrefs, type CodePrefs } from "../codePrefs";
import { paint, Painted } from "../paint";
import { langOf, tokenize, wsPaint } from "../syntax";
import { palette, type Palette } from "./palette";
import { PRESETS, presetById, type Mode } from "./presets";
import {
  DEFAULT_SETTINGS,
  SIZE_DEFAULT,
  SIZE_MAX,
  SIZE_MIN,
  activeMode,
  getSettings,
  setSettings,
  useThemeSettings,
  writeVars,
  type ThemeSettings,
} from "./store";

// Appearance: the mode, a preset per mode with its three colors, the contrast, and the fonts.
// Every change shows at once in the whole window; Cancel puts back what was there when the
// dialog opened. The preview draws the theme being edited, which is not always the one in use
// (the light theme can be edited while the window is dark).

const UI_FONTS = ["Segoe UI", "Inter", "Roboto", "Noto Sans", "Ubuntu", "Cantarell", "SF Pro Text", "Helvetica Neue", "Arial", "Verdana", "Tahoma", "Calibri"];
const CODE_FONTS = [
  "JetBrains Mono",
  "Cascadia Code",
  "Cascadia Mono",
  "Consolas",
  "Fira Code",
  "Source Code Pro",
  "IBM Plex Mono",
  "Hack",
  "Iosevka",
  "Menlo",
  "SF Mono",
  "Monaco",
  "DejaVu Sans Mono",
  "Ubuntu Mono",
  "Courier New",
];
const OTHER = "\u0000other";
const HEX = /^#[0-9a-f]{6}$/i;

/** Whether a font is installed: text set in it measures differently from the fallbacks. */
function installed(family: string): boolean {
  const g = document.createElement("canvas").getContext("2d");
  if (!g) return true;
  const sample = "mmmmmmmmmmlli1WQ@#ЖщЇ";
  return ["monospace", "serif", "sans-serif"].some((base) => {
    g.font = `40px ${base}`;
    const plain = g.measureText(sample).width;
    g.font = `40px "${family}", ${base}`;
    return g.measureText(sample).width !== plain;
  });
}

export default function ThemeDialog({ onClose }: { onClose: () => void }) {
  const settings = useThemeSettings();
  const initial = useRef(getSettings());
  const code = useCodePrefs();
  const initialCode = useRef<CodePrefs>(code);
  const [slot, setSlot] = useState<Mode>(activeMode());
  // Color pickers send a value per mouse move; the window takes at most one per frame.
  const pending = useRef<ThemeSettings | null>(null);
  const update = (next: ThemeSettings) => {
    const queued = pending.current !== null;
    pending.current = next;
    if (queued) return;
    requestAnimationFrame(() => {
      if (pending.current) setSettings(pending.current);
      pending.current = null;
    });
  };
  const change = (patch: Partial<ThemeSettings>) => update({ ...(pending.current ?? settings), ...patch });

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") onClose();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [onClose]);

  const choice = settings[slot];
  const preset = presetById(choice.preset, slot);
  const setChoice = (patch: Partial<typeof choice>) => change({ [slot]: { ...(pending.current ?? settings)[slot], ...patch } });
  const setColor = (key: "bg" | "fg" | "accent", v: string) => setChoice({ [key]: v === preset[key] ? undefined : v });
  const edited = useMemo(() => palette(slot, choice, settings.contrast), [slot, choice, settings.contrast]);
  const now = activeMode(settings);

  return (
    <div className="modal-backdrop" onMouseDown={onClose}>
      <div className="modal op-dialog theme-dialog" role="dialog" aria-label="Appearance" onMouseDown={(e) => e.stopPropagation()}>
        <header className="op-title">Appearance</header>
        <div className="op-body theme-body">
          <div className="theme-controls">
            <div className="theme-row">
              <span>Mode</span>
              <span className="segmented">
                {(["system", "light", "dark"] as const).map((m) => (
                  <button
                    key={m}
                    className={settings.mode === m ? "on" : ""}
                    onClick={() => {
                      change({ mode: m });
                      setSlot(m === "system" ? activeMode({ ...settings, mode: m }) : m);
                    }}
                  >
                    {m === "system" ? "System" : m === "light" ? "Light" : "Dark"}
                  </button>
                ))}
              </span>
            </div>
            {settings.mode === "system" && <p className="theme-note">Follows the system, now {now}.</p>}
            <div className="theme-row">
              <span>Contrast</span>
              <span className="segmented">
                {(["default", "strong"] as const).map((c) => (
                  <button key={c} className={settings.contrast === c ? "on" : ""} onClick={() => change({ contrast: c })}>
                    {c === "default" ? "Default" : "Strong"}
                  </button>
                ))}
              </span>
            </div>

            <div className="theme-slots segmented" role="tablist" aria-label="Which theme to edit">
              {(["dark", "light"] as const).map((m) => (
                <button key={m} role="tab" aria-selected={slot === m} className={slot === m ? "on" : ""} onClick={() => setSlot(m)}>
                  {m === "dark" ? "Dark theme" : "Light theme"}
                  {now === m && <span className="theme-in-use" title="In use now"> ●</span>}
                </button>
              ))}
            </div>
            <label className="theme-row">
              <span>Preset</span>
              <select className="theme-select" value={preset.id} onChange={(e) => change({ [slot]: { preset: e.target.value } })}>
                {PRESETS.filter((p) => p.mode === slot).map((p) => (
                  <option key={p.id} value={p.id}>
                    {p.name}
                  </option>
                ))}
              </select>
            </label>
            <ColorRow label="Background" value={choice.bg ?? preset.bg} preset={preset.bg} onChange={(v) => setColor("bg", v)} />
            <ColorRow label="Foreground" value={choice.fg ?? preset.fg} preset={preset.fg} onChange={(v) => setColor("fg", v)} />
            <ColorRow label="Accent" value={choice.accent ?? preset.accent} preset={preset.accent} onChange={(v) => setColor("accent", v)} />
            <p className="theme-note">Every other color is worked out from these three and the preset's own hues.</p>

            <label className="theme-row">
              <span>Interface font</span>
              <FontPick value={settings.uiFont} options={UI_FONTS} fallback="Inter, Segoe UI" onChange={(v) => change({ uiFont: v })} />
            </label>
            <label className="theme-row">
              <span>Size</span>
              <span className="theme-size">
                <input
                  type="range"
                  min={SIZE_MIN}
                  max={SIZE_MAX}
                  step={1}
                  value={settings.uiSize}
                  onChange={(e) => change({ uiSize: Number(e.target.value) })}
                />
                <span className="muted">
                  {settings.uiSize} px{settings.uiSize === SIZE_DEFAULT ? " (default)" : ""}
                </span>
              </span>
            </label>
            <label className="theme-row">
              <span>Code font</span>
              <FontPick value={settings.codeFont} options={CODE_FONTS} fallback="JetBrains Mono, Consolas" mono onChange={(v) => change({ codeFont: v })} />
            </label>
            <div className="theme-row">
              <span>Code</span>
              <span className="theme-checks">
                <label title="Keywords, strings, comments and the rest in the preset's hues, in the diffs and the Files tab">
                  <input type="checkbox" checked={code.syntax} onChange={(e) => setCodePrefs({ syntax: e.target.checked })} />
                  Syntax colors
                </label>
                <label title="A dot for each space and an arrow for each tab, in the diffs and the Files tab">
                  <input type="checkbox" checked={code.whitespace} onChange={(e) => setCodePrefs({ whitespace: e.target.checked })} />
                  Show spaces and tabs
                </label>
              </span>
            </div>
          </div>
          <Preview pal={edited} />
        </div>
        <footer className="op-buttons">
          <button
            className="apply secondary"
            title="Dark mode, Default Dark and Default Light, Default contrast, the default fonts at 13 px, syntax colors on, spaces and tabs not shown"
            onClick={() => {
              update(DEFAULT_SETTINGS);
              setCodePrefs({ syntax: true, whitespace: false });
            }}
          >
            Reset all
          </button>
          <span className="toolbar-gap" />
          <button
            className="apply secondary"
            onClick={() => {
              setSettings(initial.current);
              setCodePrefs(initialCode.current);
              onClose();
            }}
          >
            Cancel
          </button>
          <button className="apply" onClick={onClose}>
            Done
          </button>
        </footer>
      </div>
    </div>
  );
}

function ColorRow({ label, value, preset, onChange }: { label: string; value: string; preset: string; onChange: (v: string) => void }) {
  const [text, setText] = useState(value);
  useEffect(() => setText(value), [value]);
  return (
    <div className="theme-row">
      <span>{label}</span>
      <span className="theme-color">
        <input type="color" value={value} onChange={(e) => onChange(e.target.value.toLowerCase())} />
        <input
          className="theme-hex"
          value={text}
          spellCheck={false}
          maxLength={7}
          onChange={(e) => {
            setText(e.target.value);
            if (HEX.test(e.target.value)) onChange(e.target.value.toLowerCase());
          }}
          onBlur={() => setText(value)}
        />
        {value !== preset && (
          <button className="link" title={`Back to the preset's ${preset}`} onClick={() => onChange(preset)}>
            Reset
          </button>
        )}
      </span>
    </div>
  );
}

function FontPick({ value, options, fallback, mono, onChange }: { value: string; options: string[]; fallback: string; mono?: boolean; onChange: (v: string) => void }) {
  const found = useMemo(() => options.filter(installed), [options]);
  const [typing, setTyping] = useState(value !== "" && !found.includes(value));
  return (
    <span className="theme-font">
      <select
        className="theme-select"
        value={typing ? OTHER : value}
        onChange={(e) => {
          if (e.target.value === OTHER) {
            setTyping(true);
            return;
          }
          setTyping(false);
          onChange(e.target.value);
        }}
      >
        <option value="">Default ({fallback})</option>
        {found.map((f) => (
          <option key={f} value={f} style={{ fontFamily: `"${f}", ${mono ? "monospace" : "sans-serif"}` }}>
            {f}
          </option>
        ))}
        <option value={OTHER}>Other…</option>
      </select>
      {typing && <input className="theme-hex theme-font-name" value={value} placeholder="Its name, as installed" spellCheck={false} onChange={(e) => onChange(e.target.value)} />}
    </span>
  );
}

// The preview: a few log rows with their lanes and labels, the files of a commit and a diff, in
// the edited theme's colors (written on the preview's own element).

const FEATURE = colorId("feature/files", "local");
const DEV = colorId("dev", "local");
const ref = (name: string, kind: RefLabel["kind"], current = false): RefLabel => ({ name, kind, current });

/** Commits on lanes, and the edges between them (from row and lane to row and lane, with a color). */
const COMMITS: { subject: string; author: string; lane: number; color: number; refs: RefLabel[]; inHead: boolean; unseen?: boolean; mine?: boolean }[] = [
  { subject: "feat(files): read a revision's tree", author: "Olga Koval", lane: 0, color: FEATURE, refs: [ref("feature/files", "local", true), ref("origin/feature/files", "remote")], inHead: true, mine: true },
  { subject: "fix(log): keep the selection on reload", author: "Petro Melnyk", lane: 1, color: DEV, refs: [ref("dev", "local"), ref("origin/dev", "remote")], inHead: false, unseen: true },
  { subject: "feat(files): the tree, folders first", author: "Olga Koval", lane: 0, color: FEATURE, refs: [], inHead: true, mine: true },
  { subject: "docs: the release notes", author: "Maria Bondar", lane: 1, color: DEV, refs: [], inHead: true },
  { subject: "chore: release 0.1.4", author: "Maria Bondar", lane: 1, color: DEV, refs: [ref("v0.1.4", "tag")], inHead: true },
];
const EDGES: [number, number, number, number, number][] = [
  [0, 0, 2, 0, FEATURE],
  [1, 1, 3, 1, DEV],
  [2, 0, 3, 1, FEATURE],
  [3, 1, 4, 1, DEV],
];

const ROWS: GraphRow[] = COMMITS.map((c, i) => {
  const lines: Line[] = [];
  for (const [r1, l1, r2, l2, color] of EDGES) {
    const at = (r: number) => (r === r1 ? l1 : l2);
    for (let r = r1; r < r2; r++) {
      if (r === i) lines.push({ from: at(r), to: at(r + 1), up: false, color });
      if (r + 1 === i) lines.push({ from: at(r + 1), to: at(r), up: true, color });
    }
  }
  return {
    row: i,
    oid: `${i}`.repeat(8),
    subject: c.subject,
    author: c.author,
    email: "",
    time: 1_733_500_000 - i * 9_000,
    parents: 1,
    refs: c.refs,
    inHead: c.inHead,
    isHead: i === 0,
    unseen: c.unseen,
    lane: c.lane,
    color: c.color,
    width: 2,
    lines,
    arrows: [],
  };
});
const SELECTED = 1;

function Preview({ pal }: { pal: Palette }) {
  const box = useRef<HTMLDivElement>(null);
  const canvas = useRef<HTMLCanvasElement>(null);
  useLayoutEffect(() => {
    if (box.current) writeVars(box.current, pal);
    const c = canvas.current;
    const g = c?.getContext("2d");
    if (!c || !g) return;
    const dpr = window.devicePixelRatio || 1;
    const w = 60;
    const h = ROWS.length * ROW_H;
    c.width = Math.round(w * dpr);
    c.height = Math.round(h * dpr);
    c.style.width = `${w}px`;
    c.style.height = `${h}px`;
    g.setTransform(dpr, 0, 0, dpr, 0, 0);
    g.clearRect(0, 0, w, h);
    const { bg, current, selected } = pal.vars;
    paintGraph(g, ROWS, 0, (row) => (row.row === SELECTED ? selected : row.inHead ? current : bg), null, (id) => laneColor(id, pal.lane));
  }, [pal]);
  return (
    <div className="theme-preview" ref={box} aria-label="Preview">
      <div className="tp-log" style={{ height: ROWS.length * ROW_H }}>
        <canvas ref={canvas} className="log-canvas" />
        {ROWS.map((row, i) => (
          <div
            key={i}
            className={i === SELECTED ? "lrow selected" : row.inHead ? "lrow current" : "lrow"}
            style={{ top: i * ROW_H, gridTemplateColumns: "minmax(0, 1fr) 104px 68px" }}
          >
            <div className="c-subject" style={{ paddingLeft: graphWidth(row) }}>
              {row.unseen && <span className="unseen-tag">new</span>}
              <span className="subject-text">{row.subject}</span>
              <RefLabels refs={row.refs} />
            </div>
            <div className={COMMITS[i].mine ? "c-author mine" : "c-author"}>{row.author}</div>
            <div className="c-date">{i === 0 ? "10:42" : `${i * 3} h ago`}</div>
          </div>
        ))}
      </div>
      <ul className="tp-files">
        <li className="ft-row ft-file s-A">
          <FileIcon name="tree.ts" />
          tree.ts
        </li>
        <li className="ft-row ft-file s-M selected">
          <FileIcon name="FilesView.tsx" />
          FilesView.tsx
        </li>
        <li className="ft-row ft-file s-R">
          <FileIcon name="marks.py" />
          marks.py <span className="ft-count">← grades.py</span>
        </li>
        <li className="ft-row ft-file s-D">
          <FileIcon name="legacy.css" />
          legacy.css
        </li>
      </ul>
      <div className="diff-body tp-diff">
        <div className="dhunk">
          <div className="dhunk-head">@@ -12,5 +12,6 @@ def total(student):</div>
          <DiffLine kind=" " old={12} now={12} code="    total = 0" />
          <DiffLine kind="-" old={13} code={["    for m in student.", "marks", ":"]} />
          <DiffLine kind="+" now={13} code={["    for m in student.", "graded_marks()", ":"]} />
          <DiffLine kind=" " old={14} now={14} code="        total += m.value" />
          <DiffLine kind="+" now={15} code="        count += 1" />
          <DiffLine kind=" " old={15} now={16} code="    return total" />
        </div>
      </div>
    </div>
  );
}

const PYTHON = langOf("marks.py")!;

/** A diff line in the unified viewer's markup, colored as the viewers do; a three-part `code` marks its middle word. */
function DiffLine({ kind, old, now, code }: { kind: " " | "+" | "-"; old?: number; now?: number; code: string | [string, string, string] }) {
  const prefs = useCodePrefs();
  const text = typeof code === "string" ? code : code.join("");
  const word: [number, number][] | null = typeof code === "string" ? null : [[code[0].length, code[0].length + code[1].length]];
  return (
    <div className={kind === "+" ? "dl add" : kind === "-" ? "dl del" : "dl"}>
      <span className="ln">{old ?? ""}</span>
      <span className="ln">{now ?? ""}</span>
      <span className="sign">{kind}</span>
      <span className="code">
        <Painted text={text} layers={[paint(word, "w"), prefs.syntax ? tokenize([text], PYTHON)[0] : null, prefs.whitespace ? wsPaint(text) : null]} />
      </span>
    </div>
  );
}
