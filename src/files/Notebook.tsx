import { useMemo, useRef } from "react";
import { CodeBlock, dataUrl, MarkdownArticle, PICTURE_TYPES } from "./Markdown";

// A Jupyter notebook drawn: Markdown cells as phase 47 draws Markdown (their attachments too), code
// cells with their prompt and colors from the kernel's language, and what they printed: streams,
// text, Markdown, pictures (through <img>, from data URLs) and errors, terminal colors stripped.
// HTML output is not drawn: it would be script and markup in refrail's window; its text stands in.

type Props = {
  lines: string[];
  path: string;
  repoPath: string;
  commit: string;
  fromDisk: boolean;
  onOpenPath: (path: string, line: number | null) => void;
};

type Multiline = string | string[];
type Bundle = Record<string, Multiline>;
type Output =
  | { output_type: "stream"; name?: string; text?: Multiline }
  | { output_type: "execute_result" | "display_data" | "pyout"; data?: Bundle; execution_count?: number | null; prompt_number?: number }
  | { output_type: "error" | "pyerr"; ename?: string; evalue?: string; traceback?: string[] };
type Cell = {
  cell_type: "markdown" | "code" | "raw" | "heading";
  source?: Multiline;
  /** nbformat 3 */
  input?: Multiline;
  level?: number;
  execution_count?: number | null;
  prompt_number?: number | null;
  outputs?: Output[];
  attachments?: Record<string, Record<string, Multiline>>;
};
type Notebook = {
  cells?: Cell[];
  worksheets?: { cells?: Cell[] }[];
  metadata?: { kernelspec?: { language?: string }; language_info?: { name?: string } };
};

const text = (m: Multiline | undefined): string => (Array.isArray(m) ? m.join("") : (m ?? ""));
const ANSI = /\u001b\[[0-9;?]*[ -/]*[@-~]/g;
export const stripAnsi = (s: string): string => s.replace(ANSI, "");
const linesOf = (s: string): string[] => s.replace(/\n$/, "").split("\n");

/** The notebook's cells, or why it cannot be read. */
export function readNotebook(lines: string[]): { cells: Cell[]; lang: string } | { error: string } {
  let nb: Notebook;
  try {
    nb = JSON.parse(lines.join("\n"));
  } catch (e) {
    return { error: String(e instanceof Error ? e.message : e) };
  }
  const cells = nb.cells ?? nb.worksheets?.[0]?.cells;
  if (!Array.isArray(cells)) return { error: "it has no cells" };
  const lang = (nb.metadata?.kernelspec?.language ?? nb.metadata?.language_info?.name ?? "python").toLowerCase();
  return { cells, lang };
}

export default function NotebookView(props: Props) {
  const box = useRef<HTMLDivElement>(null);
  const read = useMemo(() => readNotebook(props.lines), [props.lines]);
  if ("error" in read)
    return (
      <p className="placeholder">
        Not a notebook refrail can read ({read.error}). Text shows the file as it is.
      </p>
    );
  const md = { path: props.path, repoPath: props.repoPath, commit: props.commit, fromDisk: props.fromDisk, onOpenPath: props.onOpenPath, box };
  return (
    <div className="md-scroll nb-scroll" ref={box} tabIndex={0}>
      <div className="nb">
        {read.cells.map((cell, i) => {
          const source = text(cell.source ?? cell.input);
          if (cell.cell_type === "markdown" || cell.cell_type === "heading") {
            const src = cell.cell_type === "heading" ? `${"#".repeat(cell.level ?? 1)} ${source}` : source;
            return (
              <div key={i} className="nb-cell nb-md">
                <MarkdownArticle {...md} lines={src.split("\n")} attachments={cell.attachments} />
              </div>
            );
          }
          if (cell.cell_type === "raw")
            return (
              <div key={i} className="nb-cell nb-raw">
                <CodeBlock lang="" lines={linesOf(source)} />
              </div>
            );
          const n = cell.execution_count ?? cell.prompt_number ?? null;
          return (
            <div key={i} className="nb-cell nb-code">
              <div className="nb-in">
                <span className="nb-prompt">In [{n ?? " "}]:</span>
                <div className="nb-src">
                  <CodeBlock lang={read.lang} lines={source === "" ? [""] : linesOf(source)} />
                </div>
              </div>
              {(cell.outputs ?? []).map((o, k) => (
                <OutputView key={k} o={o} md={md} />
              ))}
            </div>
          );
        })}
      </div>
    </div>
  );
}

function OutputView({ o, md }: { o: Output; md: Omit<Props, "lines"> & { box: React.RefObject<HTMLDivElement | null> } }) {
  if (o.output_type === "stream")
    return (
      <div className="nb-out">
        <span className="nb-prompt" />
        <pre className={o.name === "stderr" ? "nb-text nb-stderr" : "nb-text"}>{stripAnsi(text(o.text))}</pre>
      </div>
    );
  if (o.output_type === "error" || o.output_type === "pyerr") {
    const trace = (o.traceback ?? []).map(stripAnsi).join("\n");
    return (
      <div className="nb-out">
        <span className="nb-prompt" />
        <pre className="nb-text nb-error">{trace || `${o.ename ?? "Error"}: ${o.evalue ?? ""}`}</pre>
      </div>
    );
  }
  const shown = o as Extract<Output, { data?: Bundle }>;
  const data = shown.data ?? {};
  const n = shown.output_type === "execute_result" ? (shown.execution_count ?? null) : shown.output_type === "pyout" ? (shown.prompt_number ?? null) : null;
  const prompt = <span className="nb-prompt nb-out-prompt">{n !== null ? `Out [${n}]:` : ""}</span>;
  const picture = Object.keys(data).find((t) => PICTURE_TYPES.test(t));
  let body: React.ReactNode;
  if (picture) body = <img className="nb-img" src={dataUrl(picture, data[picture])} alt="" />;
  else if (data["text/markdown"] !== undefined) body = <MarkdownArticle {...md} lines={text(data["text/markdown"]).split("\n")} />;
  else if (data["text/plain"] !== undefined) body = <pre className="nb-text">{stripAnsi(text(data["text/plain"]))}</pre>;
  else if (data["application/json"] !== undefined) body = <pre className="nb-text">{JSON.stringify(data["application/json"], null, 2)}</pre>;
  else if (data["text/html"] !== undefined) body = <p className="nb-note">HTML output, not drawn in refrail.</p>;
  else body = <p className="nb-note">Output of a kind refrail does not draw ({Object.keys(data).join(", ") || "empty"}).</p>;
  return (
    <div className="nb-out">
      {prompt}
      <div className="nb-body">{body}</div>
    </div>
  );
}

/** Cases checked from the console of a check build: `__refrailChecks.notebook()` returns the failures. */
export function notebookCases(): string[] {
  const failures: string[] = [];
  const eq = (name: string, got: unknown, want: unknown) => {
    const g = JSON.stringify(got);
    const w = JSON.stringify(want);
    if (g !== w) failures.push(`${name}: got ${g}, want ${w}`);
  };
  const nb = readNotebook(['{"cells":[{"cell_type":"code","source":["x = 1\\n","x"],"outputs":[]}],', '"metadata":{"kernelspec":{"language":"python"}}}']);
  eq("cells", "cells" in nb ? [nb.cells.length, nb.lang] : nb, [1, "python"]);
  eq("broken", "error" in readNotebook(["{"]), true);
  eq("no cells", readNotebook(["{}"]), { error: "it has no cells" });
  eq("v3", "cells" in readNotebook(['{"worksheets":[{"cells":[{"cell_type":"code","input":"1"}]}]}']), true);
  eq("ansi", stripAnsi("\u001b[0;31mValueError\u001b[0m: bad"), "ValueError: bad");
  eq("svg", dataUrl("image/svg+xml", ["<svg>", "</svg>"]), "data:image/svg+xml;charset=utf-8,%3Csvg%3E%3C%2Fsvg%3E");
  eq("png", dataUrl("image/png", "iVBO\nRw=="), "data:image/png;base64,iVBORw==");
  return failures;
}
