import { useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { invoke } from "@tauri-apps/api/core";
import { open } from "../github";
import { Painted } from "../paint";
import { langOf, tokenize } from "../syntax";
import { isPicture, pictureType } from "../diff/PictureDiff";
import { parseMarkdown, type Block, type Inline } from "./mdparse";

// A Markdown file drawn: the blocks of markdown.ts as React elements (never an HTML string). Links
// into the repo open the file at the same revision in the Files tab, `#anchors` scroll, web and
// mail links open in the browser; pictures from the repo are read at the same revision, and
// pictures from the web are not loaded (a link stands in).

type Props = {
  lines: string[];
  /** The file's path in the repo, which relative links start from. */
  path: string;
  repoPath: string;
  /** The revision pictures are read at. */
  commit: string;
  /** The file is read from disk (git ignores it): so are its pictures, when git ignores them too. */
  fromDisk: boolean;
  /** A file of the repo, at a line, or a folder. */
  onOpenPath: (path: string, line: number | null) => void;
};

type Ctx = {
  follow: (href: string) => void;
  picture: (src: string) => Target;
  repoPath: string;
  commit: string;
  fromDisk: boolean;
};

type Target = { kind: "repo"; path: string } | { kind: "data"; url: string } | { kind: "web"; url: string } | { kind: "none" };

/** Fence names to the file extensions phase 38's colors know. */
const FENCE_EXT: Record<string, string> = {
  python: "py", py: "py", javascript: "js", js: "js", jsx: "jsx", typescript: "ts", ts: "ts", tsx: "tsx", json: "json", jsonc: "json",
  bash: "sh", sh: "sh", shell: "sh", zsh: "sh", console: "sh", powershell: "ps1", ps1: "ps1", pwsh: "ps1", yaml: "yml", yml: "yml",
  toml: "toml", rust: "rs", rs: "rs", go: "go", sql: "sql", html: "html", xml: "xml", css: "css", scss: "scss", diff: "diff",
  dockerfile: "Dockerfile", docker: "Dockerfile", java: "java", kotlin: "kt", c: "c", cpp: "cpp", "c++": "cpp", csharp: "cs", cs: "cs",
  md: "md", markdown: "md", ini: "ini", makefile: "Makefile", php: "php", ruby: "rb", rb: "rb", vue: "vue",
};

/** `href` from the file at `base`, as a path in the repo: `..` above the top is no path. */
export function resolvePath(base: string, href: string): string | null {
  let p = href;
  try {
    p = decodeURIComponent(p);
  } catch {
    // Kept as written.
  }
  const parts = p.startsWith("/") ? [] : base.split("/").slice(0, -1);
  for (const seg of p.replace(/^\/+/, "").split("/")) {
    if (seg === "" || seg === ".") continue;
    if (seg === "..") {
      if (parts.length === 0) return null;
      parts.pop();
    } else parts.push(seg);
  }
  return parts.join("/");
}

export default function Markdown(props: Props) {
  const box = useRef<HTMLDivElement>(null);
  return (
    <div className="md-scroll" ref={box} tabIndex={0}>
      <MarkdownArticle {...props} box={box} />
    </div>
  );
}

/**
 * Markdown drawn without a scroller of its own (a notebook's cells each have one): `box` is the
 * scroller an `#anchor` scrolls, `attachments` a notebook cell's pictures by name.
 */
export function MarkdownArticle(props: Props & { box: React.RefObject<HTMLDivElement | null>; attachments?: Record<string, Record<string, string | string[]>> }) {
  const { lines, path, repoPath, commit, fromDisk, onOpenPath, box, attachments } = props;
  const blocks = useMemo(() => parseMarkdown(lines), [lines]);

  const ctx: Ctx = {
    repoPath,
    commit,
    fromDisk,
    follow: (href) => {
      if (href.startsWith("#")) {
        const id = decodeURIComponent(href.slice(1)).toLowerCase();
        box.current?.querySelector(`[id="md-${CSS.escape(id)}"]`)?.scrollIntoView({ block: "start" });
        return;
      }
      if (/^(https?:|mailto:)/i.test(href)) return open(href);
      if (href.startsWith("//")) return open(`https:${href}`);
      // Any other scheme (javascript:, file:, data:) leads nowhere.
      if (/^[a-z][a-z0-9+.-]*:/i.test(href)) return;
      const [where, hash = ""] = href.split("#");
      const to = where === "" ? path : resolvePath(path, where.split("?")[0]);
      if (to === null || to === "") return;
      const line = /^L(\d+)/.exec(hash)?.[1];
      onOpenPath(to, line ? Number(line) : null);
    },
    picture: (src) => {
      if (src.startsWith("attachment:")) {
        const bundle = attachments?.[decodeURIComponent(src.slice("attachment:".length))];
        const type = bundle && Object.keys(bundle).find((t) => PICTURE_TYPES.test(t));
        return bundle && type ? { kind: "data", url: dataUrl(type, bundle[type]) } : { kind: "none" };
      }
      if (/^data:image\/(png|jpe?g|gif|webp|bmp|svg\+xml)[;,]/i.test(src)) return { kind: "data", url: src };
      if (/^(https?:)?\/\//i.test(src)) return { kind: "web", url: src.startsWith("//") ? `https:${src}` : src };
      if (/^[a-z][a-z0-9+.-]*:/i.test(src)) return { kind: "none" };
      const to = resolvePath(path, src.split(/[?#]/)[0]);
      return to ? { kind: "repo", path: to } : { kind: "none" };
    },
  };

  return (
    <article className="md">
      <Blocks blocks={blocks} ctx={ctx} tight={false} />
    </article>
  );
}

/** The picture types a notebook's outputs and attachments are drawn from. */
export const PICTURE_TYPES = /^image\/(png|jpeg|gif|webp|bmp|svg\+xml)$/;

/** A data URL of a notebook's picture: base64, but an svg is its text. */
export function dataUrl(type: string, body: string | string[]): string {
  const text = Array.isArray(body) ? body.join("") : body;
  return type === "image/svg+xml" ? `data:${type};charset=utf-8,${encodeURIComponent(text)}` : `data:${type};base64,${text.replace(/\s+/g, "")}`;
}

function Blocks({ blocks, ctx, tight }: { blocks: Block[]; ctx: Ctx; tight: boolean }) {
  return (
    <>
      {blocks.map((b, i) => (
        <BlockView key={i} b={b} ctx={ctx} tight={tight} />
      ))}
    </>
  );
}

function BlockView({ b, ctx, tight }: { b: Block; ctx: Ctx; tight: boolean }): ReactNode {
  switch (b.t) {
    case "heading": {
      const H = `h${b.level}` as "h1";
      return (
        <H id={`md-${b.id}`}>
          <Inlines c={b.c} ctx={ctx} />
        </H>
      );
    }
    case "para":
      return (
        <p className={tight ? "md-tight" : undefined}>
          <Inlines c={b.c} ctx={ctx} />
        </p>
      );
    case "code":
      return <CodeBlock lang={b.lang} lines={b.lines} />;
    case "quote":
      return (
        <blockquote>
          <Blocks blocks={b.blocks} ctx={ctx} tight={false} />
        </blockquote>
      );
    case "list": {
      const items = b.items.map((it, i) => (
        <li key={i} className={it.task === null ? undefined : "md-task"}>
          {it.task !== null && <input type="checkbox" checked={it.task} disabled />}
          <Blocks blocks={it.blocks} ctx={ctx} tight={!b.loose} />
        </li>
      ));
      return b.ordered ? <ol start={b.start}>{items}</ol> : <ul>{items}</ul>;
    }
    case "rule":
      return <hr />;
    case "table":
      return (
        <div className="md-table-wrap">
          <table className="md-table">
            <thead>
              <tr>
                {b.head.map((h, k) => (
                  <th key={k} style={{ textAlign: b.align[k] ?? undefined }}>
                    <Inlines c={h} ctx={ctx} />
                  </th>
                ))}
              </tr>
            </thead>
            <tbody>
              {b.rows.map((r, i) => (
                <tr key={i}>
                  {r.map((c, k) => (
                    <td key={k} style={{ textAlign: b.align[k] ?? undefined }}>
                      <Inlines c={c} ctx={ctx} />
                    </td>
                  ))}
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      );
    case "html": {
      const style = b.align ? { textAlign: b.align as "center" } : undefined;
      if (b.tag && /^h[1-6]$/.test(b.tag)) {
        const H = b.tag as "h1";
        return (
          <H style={style}>
            <Inlines c={b.c} ctx={ctx} />
          </H>
        );
      }
      return (
        <div className="md-html" style={style}>
          <Inlines c={b.c} ctx={ctx} />
        </div>
      );
    }
    case "details":
      return (
        <details open={b.open}>
          <summary>
            <Inlines c={b.summary} ctx={ctx} />
          </summary>
          <Blocks blocks={b.blocks} ctx={ctx} tight={false} />
        </details>
      );
    case "front":
      return (
        <div className="md-front" title="The front matter: settings for a site generator, not shown on the page">
          <CodeBlock lang="yaml" lines={b.lines} />
        </div>
      );
  }
}

export function CodeBlock({ lang, lines }: { lang: string; lines: string[] }) {
  const syntax = useMemo(() => {
    const ext = FENCE_EXT[lang] ?? lang;
    const l = ext ? langOf(ext.includes(".") || /^[A-Z]/.test(ext) ? ext : `x.${ext}`) : null;
    return l ? tokenize(lines, l) : null;
  }, [lang, lines]);
  return (
    <div className="md-code-wrap">
      {lang && <span className="md-lang">{lang === "mermaid" ? "mermaid diagram, shown as its text" : lang}</span>}
      <pre className="md-code">
        {lines.map((l, i) => (
          <div key={i}>
            <Painted text={l} layers={[syntax?.[i]]} />
            {l === "" ? "​" : null}
          </div>
        ))}
      </pre>
    </div>
  );
}

function Inlines({ c, ctx }: { c: Inline[]; ctx: Ctx }) {
  return (
    <>
      {c.map((x, i) => (
        <InlineView key={i} x={x} ctx={ctx} />
      ))}
    </>
  );
}

function InlineView({ x, ctx }: { x: Inline; ctx: Ctx }): ReactNode {
  switch (x.t) {
    case "text":
      return x.v;
    case "code":
      return <code className="md-ic">{x.v}</code>;
    case "br":
      return <br />;
    case "img":
      return <MdImage src={x.src} alt={x.alt} title={x.title} width={x.width} ctx={ctx} />;
    case "link":
      return (
        <a
          className="md-a"
          role="link"
          tabIndex={0}
          title={x.title ?? x.href}
          onClick={(e) => {
            e.preventDefault();
            ctx.follow(x.href);
          }}
          onKeyDown={(e) => {
            if (e.key === "Enter") ctx.follow(x.href);
          }}
        >
          <Inlines c={x.c} ctx={ctx} />
        </a>
      );
    default: {
      const Tag = (x.t === "strong" ? "strong" : x.t) as "em";
      return (
        <Tag>
          <Inlines c={x.c} ctx={ctx} />
        </Tag>
      );
    }
  }
}

/** A picture of the Markdown: from the repo at the same revision, a data URL, or a link for one on the web. */
function MdImage({ src, alt, title, width, ctx }: { src: string; alt: string; title?: string; width?: string; ctx: Ctx }) {
  const target = ctx.picture(src);
  const [url, setUrl] = useState<string | null>(target.kind === "data" ? target.url : null);
  const [failed, setFailed] = useState<string | null>(null);
  const repoPath = target.kind === "repo" ? target.path : null;

  useEffect(() => {
    if (repoPath === null || !isPicture(repoPath)) return;
    let cancelled = false;
    let made: string | null = null;
    const fromCommit = () => invoke<ArrayBuffer | number[]>("file_picture", { path: ctx.repoPath, commit: ctx.commit, file: repoPath });
    // Beside a file git ignores, a picture is read from disk too, unless git keeps it.
    const read = ctx.fromDisk ? invoke<ArrayBuffer | number[]>("ignored_picture", { path: ctx.repoPath, file: repoPath }).catch(fromCommit) : fromCommit();
    read
      .then((body) => {
        if (cancelled) return;
        const bytes = body instanceof ArrayBuffer ? body : new Uint8Array(body).buffer;
        if (bytes.byteLength === 0) return setFailed(`${repoPath} is not at this revision`);
        made = URL.createObjectURL(new Blob([bytes], { type: pictureType(repoPath) }));
        setUrl(made);
      })
      .catch((e) => !cancelled && setFailed(String(e)));
    return () => {
      cancelled = true;
      if (made) URL.revokeObjectURL(made);
    };
  }, [repoPath, ctx.repoPath, ctx.commit, ctx.fromDisk]);

  const size = width ? { width: /^\d+$/.test(width) ? Number(width) : width } : undefined;
  if (target.kind === "web")
    return (
      <a className="md-a md-web-img" role="link" tabIndex={0} title={`A picture on the web, not loaded: ${target.url}`} onClick={() => ctx.follow(target.url)}>
        {alt || "picture"}
      </a>
    );
  if (target.kind === "repo" && !isPicture(target.path))
    return (
      <a className="md-a" role="link" tabIndex={0} title={target.path} onClick={() => ctx.follow(src)}>
        {alt || target.path}
      </a>
    );
  if (failed || target.kind === "none") return <span className="md-img-missing" title={failed ?? src}>{alt || src}</span>;
  if (!url) return <span className="md-img-wait">{alt}</span>;
  return <img className="md-img" src={url} alt={alt} title={title ?? alt} style={size} onError={() => setFailed(`${src} is not a picture the viewer can draw`)} />;
}
