// Markdown read into blocks and inlines, as CommonMark and GitHub's tables, task lists,
// strikethrough and bare links have them, simplified where files in repos never go. The result is
// data: Markdown.tsx draws it as React elements, never as an HTML string, so nothing in a file can
// run script in refrail's window. Raw HTML keeps only a few harmless tags (see `HTML_PAIRS`); any
// other tag is dropped and its text kept, and a script's or style's text is dropped too.

export type Inline =
  | { t: "text"; v: string }
  | { t: "code"; v: string }
  | { t: "em" | "strong" | "del" | "sub" | "sup" | "kbd" | "u" | "mark" | "small"; c: Inline[] }
  | { t: "link"; href: string; title?: string; c: Inline[] }
  | { t: "img"; src: string; alt: string; title?: string; width?: string }
  | { t: "br" };

export type Align = "left" | "right" | "center" | null;

export type Block =
  | { t: "heading"; level: number; c: Inline[]; id: string }
  | { t: "para"; c: Inline[] }
  | { t: "code"; lang: string; lines: string[] }
  | { t: "quote"; blocks: Block[] }
  | { t: "list"; ordered: boolean; start: number; loose: boolean; items: { task: boolean | null; blocks: Block[] }[] }
  | { t: "rule" }
  | { t: "table"; align: Align[]; head: Inline[][]; rows: Inline[][][] }
  | { t: "html"; tag: "div" | "p" | "center" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | null; align: string | null; c: Inline[] }
  | { t: "details"; open: boolean; summary: Inline[]; blocks: Block[] }
  | { t: "front"; lines: string[] };

type Ref = { href: string; title?: string };
type Ctx = { refs: Map<string, Ref>; ids: Map<string, number> };

/** A block before its inlines are read (they wait for every reference definition). */
type Raw =
  | { t: "heading"; level: number; text: string }
  | { t: "para"; text: string }
  | { t: "code"; lang: string; lines: string[] }
  | { t: "quote"; blocks: Raw[] }
  | { t: "list"; ordered: boolean; start: number; loose: boolean; items: { task: boolean | null; blocks: Raw[] }[] }
  | { t: "rule" }
  | { t: "table"; align: Align[]; head: string[]; rows: string[][] }
  | { t: "html"; text: string }
  | { t: "details"; open: boolean; summary: string; blocks: Raw[] }
  | { t: "front"; lines: string[] };

export function parseMarkdown(lines: readonly string[]): Block[] {
  const ctx: Ctx = { refs: new Map(), ids: new Map() };
  let body = lines.map((l) => l.replace(/\r$/, ""));
  const raws: Raw[] = [];
  // Front matter: a `---` first line and its closing `---` or `...`.
  if (body[0]?.trim() === "---") {
    const end = body.findIndex((l, i) => i > 0 && (l.trim() === "---" || l.trim() === "..."));
    if (end > 0) {
      raws.push({ t: "front", lines: body.slice(1, end) });
      body = body.slice(end + 1);
    }
  }
  raws.push(...blocks(body, ctx));
  return raws.map((r) => inlineBlock(r, ctx));
}

// Blocks

const BLANK = /^[ \t]*$/;
const FENCE = /^( {0,3})(`{3,}|~{3,})[ \t]*([^\s`]*)[^`]*$|^( {0,3})(~{3,})[ \t]*(\S*).*$/;
const ATX = /^ {0,3}(#{1,6})(?:[ \t]+(.*?))?(?:[ \t]+#+)?[ \t]*$/;
const RULE = /^ {0,3}([-*_])(?:[ \t]*\1){2,}[ \t]*$/;
const QUOTE = /^ {0,3}> ?/;
const ITEM = /^( {0,3})([-+*]|(\d{1,9})([.)]))([ \t]+|$)/;
const HTML_START = /^ {0,3}<(?:!--|\/?[a-zA-Z][a-zA-Z0-9-]*(?:[\s/>]|$))/;
const DETAILS = /^\s*<details(\s+open)?\s*>/i;
const DELIM_ROW = /^ {0,3}\|?[ \t]*:?-+:?[ \t]*(\|[ \t]*:?-+:?[ \t]*)*\|?[ \t]*$/;
const REF_DEF = /^ {0,3}\[([^\]]+)\]:[ \t]*<?([^\s>]+)>?(?:[ \t]+(?:"([^"]*)"|'([^']*)'|\(([^)]*)\)))?[ \t]*$/;

function startsBlock(line: string): boolean {
  return FENCE.test(line) || ATX.test(line) || RULE.test(line) || QUOTE.test(line) || HTML_START.test(line) || ITEM.test(line);
}

function indentOf(line: string): number {
  let n = 0;
  for (const ch of line) {
    if (ch === " ") n++;
    else if (ch === "\t") n += 4 - (n % 4);
    else break;
  }
  return n;
}

/** `line` with `n` columns of its indent taken off (tabs counted to the next stop of 4). */
function unindent(line: string, n: number): string {
  let col = 0;
  let i = 0;
  while (i < line.length && col < n) {
    if (line[i] === " ") col++;
    else if (line[i] === "\t") col += 4 - (col % 4);
    else break;
    i++;
  }
  return " ".repeat(Math.max(0, col - n)) + line.slice(i);
}

function blocks(lines: string[], ctx: Ctx): Raw[] {
  const out: Raw[] = [];
  let para: string[] | null = null;
  const flush = () => {
    if (!para) return;
    // Reference definitions start a paragraph and are taken out of it.
    let k = 0;
    while (k < para.length) {
      const m = REF_DEF.exec(para[k]);
      if (!m) break;
      const label = normal(m[1]);
      if (!ctx.refs.has(label)) ctx.refs.set(label, { href: m[2], title: m[3] ?? m[4] ?? m[5] });
      k++;
    }
    const rest = para.slice(k);
    if (rest.length) out.push({ t: "para", text: rest.map((l) => l.replace(/^[ \t]+/, "")).join("\n") });
    para = null;
  };
  let i = 0;
  while (i < lines.length) {
    const line = lines[i];
    if (BLANK.test(line)) {
      flush();
      i++;
      continue;
    }
    // A setext underline turns the paragraph above into a heading.
    if (para && /^ {0,3}(=+|-+)[ \t]*$/.test(line)) {
      const text = para.map((l) => l.trim()).join("\n");
      para = null;
      out.push({ t: "heading", level: line.trim()[0] === "=" ? 1 : 2, text });
      i++;
      continue;
    }
    if (!para && indentOf(line) >= 4) {
      const code: string[] = [];
      while (i < lines.length && (indentOf(lines[i]) >= 4 || BLANK.test(lines[i]))) code.push(unindent(lines[i++], 4));
      while (code.length && BLANK.test(code[code.length - 1])) code.pop();
      out.push({ t: "code", lang: "", lines: code });
      continue;
    }
    const fence = /^( {0,3})(`{3,}|~{3,})(.*)$/.exec(line);
    if (fence && !(fence[2][0] === "`" && fence[3].includes("`"))) {
      flush();
      const [, pad, marker, info] = fence;
      const code: string[] = [];
      i++;
      while (i < lines.length) {
        const close = /^ {0,3}(`{3,}|~{3,})[ \t]*$/.exec(lines[i]);
        if (close && close[1][0] === marker[0] && close[1].length >= marker.length) {
          i++;
          break;
        }
        code.push(unindent(lines[i], pad.length));
        i++;
      }
      out.push({ t: "code", lang: info.trim().split(/\s+/)[0].replace(/^\{\.?|\}$/g, "").toLowerCase(), lines: code });
      continue;
    }
    const atx = ATX.exec(line);
    if (atx) {
      flush();
      out.push({ t: "heading", level: atx[1].length, text: (atx[2] ?? "").replace(/(^|[ \t])#+$/, "").trim() });
      i++;
      continue;
    }
    if (RULE.test(line)) {
      flush();
      out.push({ t: "rule" });
      i++;
      continue;
    }
    if (QUOTE.test(line)) {
      flush();
      const inner: string[] = [];
      while (i < lines.length) {
        const l = lines[i];
        if (QUOTE.test(l)) inner.push(l.replace(QUOTE, ""));
        // A lazy line goes on the quote's paragraph.
        else if (!BLANK.test(l) && inner.length && !BLANK.test(inner[inner.length - 1]) && !startsBlock(l)) inner.push(l);
        else break;
        i++;
      }
      out.push({ t: "quote", blocks: blocks(inner, ctx) });
      continue;
    }
    const item = ITEM.exec(line);
    // An empty item or a number other than 1 does not break a paragraph.
    if (item && !(para && (BLANK.test(line.slice(item[0].length)) || (item[3] && item[3] !== "1")))) {
      flush();
      const [list, next] = parseList(lines, i, ctx);
      out.push(list);
      i = next;
      continue;
    }
    if (DETAILS.test(line)) {
      flush();
      const [details, next] = parseDetails(lines, i, ctx);
      out.push(details);
      i = next;
      continue;
    }
    if (HTML_START.test(line) && !para) {
      const html: string[] = [];
      if (/^ {0,3}<!--/.test(line)) {
        // A comment, to its end: hidden.
        while (i < lines.length && !lines[i].includes("-->")) i++;
        i++;
        continue;
      }
      while (i < lines.length && !BLANK.test(lines[i])) html.push(lines[i++]);
      out.push({ t: "html", text: html.join("\n") });
      continue;
    }
    if (line.includes("|") && i + 1 < lines.length && DELIM_ROW.test(lines[i + 1]) && lines[i + 1].includes("-")) {
      const head = cells(line);
      const delim = cells(lines[i + 1]);
      if (head.length === delim.length) {
        flush();
        const align: Align[] = delim.map((d) => {
          const l = d.startsWith(":");
          const r = d.endsWith(":");
          return l && r ? "center" : r ? "right" : l ? "left" : null;
        });
        const rows: string[][] = [];
        i += 2;
        while (i < lines.length && !BLANK.test(lines[i]) && !startsBlock(lines[i])) {
          const row = cells(lines[i++]);
          rows.push(head.map((_, k) => row[k] ?? ""));
        }
        out.push({ t: "table", align, head, rows });
        continue;
      }
    }
    (para ??= []).push(line);
    i++;
  }
  flush();
  return out;
}

/** A table row's cells: split on pipes that are not escaped, the outer pipes dropped. */
function cells(line: string): string[] {
  let s = line.trim();
  if (s.startsWith("|")) s = s.slice(1);
  if (s.endsWith("|") && !s.endsWith("\\|")) s = s.slice(0, -1);
  const out: string[] = [];
  let cell = "";
  for (let i = 0; i < s.length; i++) {
    if (s[i] === "\\" && s[i + 1] === "|") {
      cell += "|";
      i++;
    } else if (s[i] === "|") {
      out.push(cell.trim());
      cell = "";
    } else cell += s[i];
  }
  out.push(cell.trim());
  return out;
}

function parseList(lines: string[], from: number, ctx: Ctx): [Raw, number] {
  const first = ITEM.exec(lines[from])!;
  const ordered = first[3] !== undefined;
  const kind = ordered ? first[4] : first[2];
  const items: { task: boolean | null; blocks: Raw[] }[] = [];
  let loose = false;
  let i = from;
  while (i < lines.length) {
    const m = ITEM.exec(lines[i]);
    if (!m || (m[3] !== undefined) !== ordered || (ordered ? m[4] : m[2]) !== kind) break;
    const spaces = m[5].length;
    const empty = BLANK.test(lines[i].slice(m[0].length));
    // The item's content starts after the marker and its spaces (one when there are over four).
    const indent = m[1].length + m[2].length + (empty || spaces > 4 ? 1 : spaces);
    // Past four spaces the content is indented code, one space after the marker.
    const content = lines[i].slice(m[0].length);
    const own: string[] = [empty ? "" : spaces > 4 ? " ".repeat(spaces - 1) + content : content];
    i++;
    let blank = false;
    while (i < lines.length) {
      const l = lines[i];
      if (BLANK.test(l)) {
        own.push("");
        blank = true;
        i++;
        continue;
      }
      if (indentOf(l) >= indent) {
        own.push(unindent(l, indent));
        blank = false;
        i++;
        continue;
      }
      // A lazy line goes on the item's paragraph; anything else after a blank ends the item.
      if (blank || startsBlock(l)) break;
      own.push(l.trim());
      i++;
    }
    let trailing = 0;
    while (own.length > 1 && own[own.length - 1] === "") {
      own.pop();
      trailing++;
    }
    if (own.includes("")) loose = true;
    const after = i < lines.length ? ITEM.exec(lines[i]) : null;
    // Only an item of the same list continues it.
    const nextItem = after && (after[3] !== undefined) === ordered && (ordered ? after[4] : after[2]) === kind;
    if (trailing && nextItem) loose = true;
    let task: boolean | null = null;
    const t = /^\[([ xX])\](?:[ \t]+|$)/.exec(own[0]);
    if (t) {
      task = t[1] !== " ";
      own[0] = own[0].slice(t[0].length);
    }
    items.push({ task, blocks: blocks(own, ctx) });
    if (trailing && !nextItem) break;
  }
  return [{ t: "list", ordered, start: ordered ? parseInt(first[3], 10) : 1, loose, items }, i];
}

/** `<details>` to its matching `</details>`: its summary, and Markdown inside as GitHub draws it. */
function parseDetails(lines: string[], from: number, ctx: Ctx): [Raw, number] {
  const open = !!DETAILS.exec(lines[from])![1];
  let depth = 0;
  const inner: string[] = [];
  let i = from;
  for (; i < lines.length; i++) {
    let l = lines[i];
    if (i === from) l = l.replace(DETAILS, "");
    depth += (l.match(/<details[\s>]/gi) ?? []).length;
    const closes = (l.match(/<\/details\s*>/gi) ?? []).length;
    if (closes > depth) {
      inner.push(l.replace(/<\/details\s*>(?![\s\S]*<\/details)/i, ""));
      i++;
      break;
    }
    depth -= closes;
    inner.push(l);
  }
  let text = inner.join("\n");
  let summary = "Details";
  const s = /<summary[^>]*>([\s\S]*?)<\/summary\s*>/i.exec(text);
  if (s) {
    summary = s[1].trim();
    text = text.slice(0, s.index) + text.slice(s.index + s[0].length);
  }
  return [{ t: "details", open, summary, blocks: blocks(text.split("\n"), ctx) }, i];
}

function normal(label: string): string {
  return label.trim().replace(/\s+/g, " ").toLowerCase();
}

// Inlines

function inlineBlock(r: Raw, ctx: Ctx): Block {
  switch (r.t) {
    case "heading": {
      const c = inline(r.text, ctx);
      return { t: "heading", level: r.level, c, id: anchorId(plain(c), ctx) };
    }
    case "para":
      return { t: "para", c: inline(r.text, ctx) };
    case "quote":
      return { t: "quote", blocks: r.blocks.map((b) => inlineBlock(b, ctx)) };
    case "list":
      return { ...r, items: r.items.map((it) => ({ task: it.task, blocks: it.blocks.map((b) => inlineBlock(b, ctx)) })) };
    case "table":
      return { t: "table", align: r.align, head: r.head.map((h) => inline(h, ctx)), rows: r.rows.map((row) => row.map((c) => inline(c, ctx))) };
    case "details":
      return { t: "details", open: r.open, summary: inline(r.summary, ctx), blocks: r.blocks.map((b) => inlineBlock(b, ctx)) };
    case "html":
      return htmlBlock(r.text, ctx);
    default:
      return r;
  }
}

/** A heading's anchor as GitHub makes it: lower case, punctuation dropped, spaces as dashes, a repeat numbered. */
export function slug(text: string): string {
  return text
    .toLowerCase()
    .trim()
    .replace(/[^\p{L}\p{N}\s_-]/gu, "")
    .replace(/\s/g, "-");
}

function anchorId(text: string, ctx: Ctx): string {
  const base = slug(text);
  const n = ctx.ids.get(base) ?? 0;
  ctx.ids.set(base, n + 1);
  return n ? `${base}-${n}` : base;
}

/** The text of inlines, as a heading's anchor and an image's alt take it. */
export function plain(c: Inline[]): string {
  return c
    .map((x) => {
      if (x.t === "text" || x.t === "code") return x.v;
      if (x.t === "img") return x.alt;
      if (x.t === "br") return " ";
      return plain(x.c);
    })
    .join("");
}

const BLOCK_TAGS = new Set(["div", "p", "center", "h1", "h2", "h3", "h4", "h5", "h6"]);

/** A block of raw HTML: one wrapping block tag kept (with its alignment), its content read inline. */
function htmlBlock(text: string, ctx: Ctx): Block {
  const m = /^\s*<([a-zA-Z][a-zA-Z0-9]*)((?:\s[^>]*)?)>([\s\S]*?)<\/\1\s*>\s*$/.exec(text);
  if (m && BLOCK_TAGS.has(m[1].toLowerCase())) {
    const tag = m[1].toLowerCase() as "div";
    const align = /\balign\s*=\s*["']?(left|right|center)/i.exec(m[2])?.[1].toLowerCase() ?? (tag === ("center" as string) ? "center" : null);
    return { t: "html", tag, align, c: inline(m[3].trim(), ctx) };
  }
  return { t: "html", tag: null, align: null, c: inline(text, ctx) };
}

const PUNCT = "!\"#$%&'()*+,-./:;<=>?@[\\]^_`{|}~";
/** Raw HTML tags drawn as themselves, with their content read as Markdown. */
const HTML_PAIRS = new Set(["b", "strong", "i", "em", "s", "del", "strike", "kbd", "sub", "sup", "code", "a", "span", "u", "mark", "small", "p", "div", "center", "h1", "h2", "h3", "h4", "h5", "h6", "picture"]);
/** Raw HTML tags dropped together with their content. */
const HTML_HIDDEN = new Set(["script", "style", "iframe", "object", "embed", "template", "textarea", "noscript", "svg", "math", "select", "button", "form"]);
const TAG = /^<(\/?)([a-zA-Z][a-zA-Z0-9-]*)((?:\s+[a-zA-Z_:][\w:.-]*(?:\s*=\s*(?:"[^"]*"|'[^']*'|[^\s"'=<>`]+))?)*)\s*(\/?)>/;

export function inline(s: string, ctx: Ctx = { refs: new Map(), ids: new Map() }, inLink = false): Inline[] {
  const out: Inline[] = [];
  let buf = "";
  const text = () => {
    if (buf) out.push({ t: "text", v: entities(buf) });
    buf = "";
  };
  let i = 0;
  while (i < s.length) {
    const c = s[i];
    if (c === "\\") {
      if (s[i + 1] === "\n") {
        text();
        out.push({ t: "br" });
        i += 2;
        continue;
      }
      if (s[i + 1] !== undefined && PUNCT.includes(s[i + 1])) {
        text();
        out.push({ t: "text", v: s[i + 1] });
        i += 2;
        continue;
      }
    }
    if (c === "`") {
      const run = /^`+/.exec(s.slice(i))![0];
      const close = findRun(s, i + run.length, run);
      if (close >= 0) {
        text();
        let v = s.slice(i + run.length, close).replace(/\n/g, " ");
        if (v.length > 2 && v.startsWith(" ") && v.endsWith(" ") && v.trim()) v = v.slice(1, -1);
        out.push({ t: "code", v });
        i = close + run.length;
      } else {
        buf += run;
        i += run.length;
      }
      continue;
    }
    if (c === "\n") {
      if (/ {2,}$/.test(buf)) {
        buf = buf.replace(/ +$/, "");
        text();
        out.push({ t: "br" });
      } else buf = buf.replace(/ +$/, "") + "\n";
      i++;
      continue;
    }
    if (c === "<") {
      const rest = s.slice(i);
      const auto = /^<([a-zA-Z][a-zA-Z0-9+.-]{1,31}:[^\s<>]*)>/.exec(rest);
      if (auto && !inLink) {
        text();
        out.push({ t: "link", href: auto[1], c: [{ t: "text", v: auto[1] }] });
        i += auto[0].length;
        continue;
      }
      const mail = /^<([^\s<>@]+@[^\s<>]+\.[^\s<>]+)>/.exec(rest);
      if (mail && !inLink) {
        text();
        out.push({ t: "link", href: `mailto:${mail[1]}`, c: [{ t: "text", v: mail[1] }] });
        i += mail[0].length;
        continue;
      }
      const comment = /^<!--[\s\S]*?-->/.exec(rest);
      if (comment) {
        i += comment[0].length;
        continue;
      }
      const tag = TAG.exec(rest);
      if (tag) {
        text();
        i += tag[0].length + htmlTag(tag, s.slice(i + tag[0].length), out, ctx, inLink);
        continue;
      }
    }
    if (c === "!" && s[i + 1] === "[") {
      const got = bracket(s, i + 1, ctx);
      if (got) {
        text();
        const alt = plain(inline(got.label, ctx));
        if (got.ref) out.push({ t: "img", src: got.ref.href, alt, title: got.ref.title });
        i = got.end;
        continue;
      }
    }
    if (c === "[" && !inLink) {
      const got = bracket(s, i, ctx);
      if (got?.ref) {
        text();
        out.push({ t: "link", href: got.ref.href, title: got.ref.title, c: inline(got.label, ctx, true) });
        i = got.end;
        continue;
      }
    }
    if (c === "~" && s[i + 1] === "~") {
      const close = findClose(s, i + 2, "~~");
      if (close > i + 2) {
        text();
        out.push({ t: "del", c: inline(s.slice(i + 2, close), ctx, inLink) });
        i = close + 2;
        continue;
      }
    }
    if (c === "*" || c === "_") {
      const double = s[i + 1] === c;
      const marker = double ? c + c : c;
      const before = s[i - 1] ?? " ";
      const after = s[i + marker.length] ?? " ";
      // `_` inside a word is no emphasis (snake_case); the opener is followed by a character.
      const opens = !/\s/.test(after) && !(c === "_" && /[\p{L}\p{N}]/u.test(before));
      if (opens) {
        const close = findClose(s, i + marker.length, marker);
        if (close > i + marker.length) {
          text();
          out.push({ t: double ? "strong" : "em", c: inline(s.slice(i + marker.length, close), ctx, inLink) });
          i = close + marker.length;
          continue;
        }
      }
      // An unmatched run is text.
      buf += marker;
      i += marker.length;
      continue;
    }
    if ((c === "h" || c === "w") && !inLink && !/[\p{L}\p{N}]/u.test(s[i - 1] ?? " ")) {
      const url = /^(?:https?:\/\/|www\.)[^\s<]*[^\s<?!.,:;*_~'")\]]/.exec(s.slice(i));
      if (url) {
        let v = url[0];
        // A closing parenthesis is the URL's only while it has an opening one.
        while (v.endsWith(")") && (v.match(/\(/g) ?? []).length < (v.match(/\)/g) ?? []).length) v = v.slice(0, -1);
        text();
        out.push({ t: "link", href: v.startsWith("www.") ? `https://${v}` : v, c: [{ t: "text", v }] });
        i += v.length;
        continue;
      }
    }
    buf += c;
    i++;
  }
  text();
  return out;
}

/** A tag of raw HTML met inline: what it adds to `out`, and how much of `rest` it took. */
function htmlTag(tag: RegExpExecArray, rest: string, out: Inline[], ctx: Ctx, inLink: boolean): number {
  const [, closing, rawName, attrText, selfClosing] = tag;
  const name = rawName.toLowerCase();
  const attrs = attributes(attrText);
  if (closing) return 0;
  if (name === "br") {
    out.push({ t: "br" });
    return 0;
  }
  if (name === "img") {
    if (attrs.src) out.push({ t: "img", src: attrs.src, alt: attrs.alt ?? "", title: attrs.title, width: attrs.width });
    return 0;
  }
  if (selfClosing) return 0;
  const hidden = HTML_HIDDEN.has(name);
  if (!hidden && !HTML_PAIRS.has(name)) return 0;
  // The matching close, counting the same tag opened inside.
  const open = new RegExp(`<${name}(?:\\s[^>]*)?>`, "gi");
  const close = new RegExp(`</${name}\\s*>`, "gi");
  let depth = 1;
  let at = 0;
  for (;;) {
    close.lastIndex = at;
    const c = close.exec(rest);
    if (!c) return hidden ? rest.length : 0;
    open.lastIndex = at;
    const o = open.exec(rest);
    if (o && o.index < c.index) {
      depth++;
      at = o.index + o[0].length;
      continue;
    }
    depth--;
    at = c.index + c[0].length;
    if (depth > 0) continue;
    if (hidden) return at;
    const inner = rest.slice(0, c.index);
    const kids = inline(inner.trim(), ctx, inLink || name === "a");
    const wrap: Record<string, Inline["t"]> = { b: "strong", strong: "strong", i: "em", em: "em", s: "del", del: "del", strike: "del", kbd: "kbd", sub: "sub", sup: "sup", u: "u", mark: "mark", small: "small" };
    if (name === "code") out.push({ t: "code", v: entities(inner) });
    else if (name === "a" && attrs.href && !inLink) out.push({ t: "link", href: attrs.href, title: attrs.title, c: kids });
    else if (wrap[name]) out.push({ t: wrap[name], c: kids } as Inline);
    else out.push(...kids);
    return at;
  }
}

function attributes(text: string): Record<string, string> {
  const out: Record<string, string> = {};
  const re = /([a-zA-Z_:][\w:.-]*)(?:\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s"'=<>`]+)))?/g;
  let m: RegExpExecArray | null;
  while ((m = re.exec(text))) out[m[1].toLowerCase()] = entities(m[2] ?? m[3] ?? m[4] ?? "");
  return out;
}

/** A `[label]` at `at` and what follows it: an inline destination, a reference, or the label as one. */
function bracket(s: string, at: number, ctx: Ctx): { label: string; ref: Ref | null; end: number } | null {
  let depth = 0;
  let j = at;
  for (; j < s.length; j++) {
    const ch = s[j];
    if (ch === "\\") j++;
    else if (ch === "`") {
      const run = /^`+/.exec(s.slice(j))![0];
      const close = findRun(s, j + run.length, run);
      if (close >= 0) j = close + run.length - 1;
    } else if (ch === "[") depth++;
    else if (ch === "]" && --depth === 0) break;
  }
  if (j >= s.length) return null;
  const label = s.slice(at + 1, j);
  let end = j + 1;
  if (s[end] === "(") {
    const dest = destination(s, end + 1);
    if (dest) return { label, ref: { href: dest.href, title: dest.title }, end: dest.end };
  }
  if (s[end] === "[") {
    const close = s.indexOf("]", end);
    if (close > 0) {
      const key = normal(s.slice(end + 1, close) || label);
      const ref = ctx.refs.get(key);
      if (ref) return { label, ref, end: close + 1 };
    }
  }
  const ref = ctx.refs.get(normal(label));
  end = j + 1;
  return ref ? { label, ref, end } : { label, ref: null, end };
}

/** A link's `(destination "title")`, from just past its opening parenthesis. */
function destination(s: string, at: number): { href: string; title?: string; end: number } | null {
  let i = at;
  while (s[i] === " " || s[i] === "\n") i++;
  let href = "";
  if (s[i] === "<") {
    const close = s.indexOf(">", i);
    if (close < 0) return null;
    href = s.slice(i + 1, close);
    i = close + 1;
  } else {
    let depth = 0;
    while (i < s.length && !/\s/.test(s[i])) {
      if (s[i] === "\\" && i + 1 < s.length) {
        href += s[i + 1];
        i += 2;
        continue;
      }
      if (s[i] === "(") depth++;
      else if (s[i] === ")") {
        if (depth === 0) break;
        depth--;
      }
      href += s[i++];
    }
  }
  while (s[i] === " " || s[i] === "\n") i++;
  let title: string | undefined;
  const q = s[i];
  if (q === '"' || q === "'" || q === "(") {
    const end = s.indexOf(q === "(" ? ")" : q, i + 1);
    if (end < 0) return null;
    title = s.slice(i + 1, end);
    i = end + 1;
    while (s[i] === " " || s[i] === "\n") i++;
  }
  if (s[i] !== ")") return null;
  return { href: entities(href), title, end: i + 1 };
}

/** The next backtick run exactly as long as `run`, from `from`. */
function findRun(s: string, from: number, run: string): number {
  let i = from;
  while (i < s.length) {
    const at = s.indexOf(run, i);
    if (at < 0) return -1;
    const longer = s[at + run.length] === "`" || s[at - 1] === "`";
    if (!longer) return at;
    i = at + 1;
    while (s[i] === "`") i++;
  }
  return -1;
}

/** The closing `marker` of emphasis opened before `from`: not after a space, not inside code. */
function findClose(s: string, from: number, marker: string): number {
  const single = marker.length === 1;
  for (let j = from; j < s.length; j++) {
    const ch = s[j];
    if (ch === "\\") {
      j++;
      continue;
    }
    if (ch === "`") {
      const run = /^`+/.exec(s.slice(j))![0];
      const close = findRun(s, j + run.length, run);
      if (close >= 0) j = close + run.length - 1;
      continue;
    }
    if (!s.startsWith(marker, j) || /\s/.test(s[j - 1] ?? " ")) continue;
    if (single) {
      // A double run inside single emphasis is skipped whole.
      if (s[j + 1] === marker) {
        const inner = findClose(s, j + 2, marker + marker);
        if (inner > 0) {
          j = inner + 1;
          continue;
        }
      }
    }
    if (marker[0] === "_" && /[\p{L}\p{N}]/u.test(s[j + marker.length] ?? " ")) continue;
    return j;
  }
  return -1;
}

const NAMED: Record<string, string> = { amp: "&", lt: "<", gt: ">", quot: '"', apos: "'", nbsp: " ", copy: "©", reg: "®", trade: "™", hellip: "…", mdash: "—", ndash: "–", laquo: "«", raquo: "»", middot: "·", times: "×", rarr: "→", larr: "←", check: "✓" };

export function entities(s: string): string {
  if (!s.includes("&")) return s;
  return s.replace(/&(#\d{1,7}|#[xX][0-9a-fA-F]{1,6}|[a-zA-Z]{2,8});/g, (all, e: string) => {
    if (e[0] === "#") {
      const n = e[1] === "x" || e[1] === "X" ? parseInt(e.slice(2), 16) : parseInt(e.slice(1), 10);
      return n > 0 && n <= 0x10ffff ? String.fromCodePoint(n) : all;
    }
    return NAMED[e] ?? all;
  });
}

// Cases

/** A compact form of blocks for the cases. */
function show(bs: Block[]): string {
  const il = (c: Inline[]): string =>
    c
      .map((x) => {
        switch (x.t) {
          case "text":
            return x.v;
          case "code":
            return `\`${x.v}\``;
          case "br":
            return "⏎";
          case "img":
            return `img(${x.src}|${x.alt})`;
          case "link":
            return `link(${x.href}|${il(x.c)})`;
          default:
            return `${x.t}(${il(x.c)})`;
        }
      })
      .join("");
  return bs
    .map((b): string => {
      switch (b.t) {
        case "heading":
          return `h${b.level}#${b.id}(${il(b.c)})`;
        case "para":
          return `p(${il(b.c)})`;
        case "code":
          return `code:${b.lang}(${b.lines.join("|")})`;
        case "quote":
          return `quote(${show(b.blocks)})`;
        case "list":
          return `${b.ordered ? `ol${b.start}` : "ul"}${b.loose ? "!" : ""}(${b.items.map((it) => `${it.task === null ? "" : it.task ? "[x]" : "[ ]"}${show(it.blocks)}`).join(";")})`;
        case "rule":
          return "hr";
        case "table":
          return `table:${b.align.map((a) => a ?? "-").join(",")}(${b.head.map(il).join("|")}/${b.rows.map((r) => r.map(il).join("|")).join("/")})`;
        case "html":
          return `html:${b.tag ?? ""}${b.align ? `@${b.align}` : ""}(${il(b.c)})`;
        case "details":
          return `details${b.open ? "!" : ""}(${il(b.summary)}:${show(b.blocks)})`;
        case "front":
          return `front(${b.lines.join("|")})`;
      }
    })
    .join(" ");
}

/** Cases checked from the console of a check build: `__refrailChecks.markdown()` returns the failures. */
export function markdownCases(): string[] {
  const failures: string[] = [];
  const eq = (src: string, want: string) => {
    const got = show(parseMarkdown(src.split("\n")));
    if (got !== want) failures.push(`${JSON.stringify(src)}: got ${got}, want ${want}`);
  };
  eq("# Title\n\nSome *em* and **strong** and `code`.", "h1#title(Title) p(Some em(em) and strong(strong) and `code`.)");
  eq("Title\n=====\nSub\n---", "h1#title(Title) h2#sub(Sub)");
  eq("## Same\n## Same", "h2#same(Same) h2#same-1(Same)");
  eq("## Що нового?", "h2#що-нового(Що нового?)");
  eq("```py\nx = 1\n  y\n```", "code:py(x = 1|  y)");
  eq("~~~\nraw\n~~~", "code:(raw)");
  eq("    indented\n    code", "code:(indented|code)");
  eq("- a\n- b\n  - c\n\n1. one\n2. two", "ul(p(a);p(b) ul(p(c))) ol1(p(one);p(two))");
  eq("- a\n\n- b", "ul!(p(a);p(b))");
  eq("3) x\n4) y", "ol3(p(x);p(y))");
  eq("- [ ] todo\n- [x] done", "ul([ ]p(todo);[x]p(done))");
  eq("> quoted\nlazy\n> > deeper", "quote(p(quoted\nlazy) quote(p(deeper)))");
  eq("***\n- - -", "hr hr");
  eq("| a | b:c |\n|:--|--:|\n| 1 | 2 \\| 3 |\n| x |", "table:left,right(a|b:c/1|2 | 3/x|)");
  eq("[a](http://x.org \"T\") and [b][r] and [r]\n\n[r]: /docs/x.md", "p(link(http://x.org|a) and link(/docs/x.md|b) and link(/docs/x.md|r))");
  eq("![logo](img/logo.png) <https://a.b/c> see https://example.org/x).", "p(img(img/logo.png|logo) link(https://a.b/c|https://a.b/c) see link(https://example.org/x|https://example.org/x)).)");
  eq("snake_case_name and _em_ and __strong__", "p(snake_case_name and em(em) and strong(strong))");
  eq("~~gone~~ \\*not em\\*", "p(del(gone) *not em*)");
  eq("line one  \nline two\\\nthree", "p(line one⏎line two⏎three)");
  eq("a <kbd>Ctrl</kbd>+<kbd>K</kbd> <br> <b>bold</b> <span>s</span>", "p(a kbd(Ctrl)+kbd(K) ⏎ strong(bold) s)");
  eq("x <script>alert(1)</script> y <img src=\"a.png\" alt=\"A\">", "p(x  y img(a.png|A))");
  eq("<!-- hidden -->\ntext", "p(text)");
  eq('<p align="center">\n  <img src="logo.png" width="90">\n</p>', "html:p@center(img(logo.png|))");
  eq("<details>\n<summary>More</summary>\n\nInside **md**\n</details>\nafter", "details(More:p(Inside strong(md))) p(after)");
  eq("---\ntitle: x\n---\n# H", "front(title: x) h1#h(H)");
  eq("&copy; &amp; &#x41; &unknown;", "p(© & A &unknown;)");
  eq("`a ` b` c", "p(`a ` b` c)");
  eq("``a `b` c``", "p(`a `b` c`)");
  eq("[not a link] and [x](<a b.md>)", "p([not a link] and link(a b.md|x))");
  return failures;
}
