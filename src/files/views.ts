import { isTable } from "./csv";

// The files the viewer draws as more than lines, with Text beside, and which of the two each kind
// opens with (remembered per kind).

export type RenderedKind = "table" | "markdown" | "notebook";

export function renderedKind(path: string): RenderedKind | null {
  if (isTable(path)) return "table";
  if (/\.(md|markdown|mdx)$/i.test(path)) return "markdown";
  if (/\.ipynb$/i.test(path)) return "notebook";
  return null;
}

/** The button that shows a kind drawn. */
export const RENDERED_LABEL: Record<RenderedKind, string> = { table: "Table", markdown: "Rendered", notebook: "Rendered" };

const key = (kind: RenderedKind) => `files.view.${kind}`;

/** A kind opens drawn unless Text was picked for it last. */
export function opensRendered(kind: RenderedKind): boolean {
  return localStorage.getItem(key(kind)) !== "text";
}

export function rememberRendered(kind: RenderedKind, rendered: boolean) {
  localStorage.setItem(key(kind), rendered ? "rendered" : "text");
}

/** The encodings a text file can be read as again, by the core's names. */
export const ENCODINGS: [string, string][] = [
  ["utf-8", "UTF-8"],
  ["windows-1251", "Windows-1251"],
  ["windows-1252", "Windows-1252"],
  ["utf-16le", "UTF-16 LE"],
  ["utf-16be", "UTF-16 BE"],
];

export function encodingLabel(name: string): string {
  if (name === "utf-8-bom") return "UTF-8 BOM";
  return ENCODINGS.find(([n]) => n === name)?.[1] ?? name;
}

export const isPdf = (path: string) => /\.pdf$/i.test(path);

/** What Open hands to the system, as `open.rs` lists it (the core refuses anything else): documents
 *  without macros, text and data, pictures, media, notebooks and databases; never code or a script. */
const OPENABLE = new Set(
  "pdf doc docx xls xlsx ppt pptx odt ods odp rtf epub txt md markdown csv tsv json yaml yml toml xml log png jpg jpeg gif webp bmp ico tif tiff mp3 wav ogg flac m4a mp4 webm mkv mov avi ipynb sqlite sqlite3 db db3".split(" "),
);

export function openable(path: string): boolean {
  const name = path.slice(path.lastIndexOf("/") + 1);
  const dot = name.lastIndexOf(".");
  return dot > 0 && OPENABLE.has(name.slice(dot + 1).toLowerCase());
}
