import type { Paint } from "../paint";

// The languages refrail colors, by file name. Each is a handful of word lists and the shapes of
// its comments and strings; a few have a hook for what makes them readable (a YAML key, an HTML
// tag, a shell variable, a Markdown heading).

export type Lang = {
  name: string;
  keywords: Set<string>;
  types?: Set<string>;
  consts?: Set<string>;
  /** Line comments. */
  line?: string[];
  /** `#` starts a comment only after a space or at the start (shell); default anywhere. */
  hashAnywhere?: boolean;
  /** Block comments: opening and closing text. */
  blocks?: [string, string][];
  /** String openings, longest first; a string closes with the same text unless `closeOf` says. */
  quotes?: string[];
  closeOf?: Record<string, string>;
  /** Strings that may run over lines. */
  multiline?: Set<string>;
  /** Strings with no escapes (raw). */
  raw?: Set<string>;
  escapes?: boolean;
  /** Keywords in any case (SQL, Dockerfile). */
  ci?: boolean;
  /** "@" for decorators and annotations, "#[" for Rust's attributes. */
  decorator?: string;
  /** A capitalized word is a type (default yes); a word before "(" is a call (default yes). */
  capsTypes?: boolean;
  calls?: boolean;
  /** A string followed by ":" is a key (JSON). */
  keyStrings?: boolean;
  /** Paints what a line starts with (a YAML key, a Dockerfile instruction); returns where scanning goes on. */
  lineStart?: (text: string, out: Paint[]) => number;
  /** Paints a token at `i` the general rules do not know; returns where it ends, or `i` when it is not one. */
  special?: (text: string, i: number, out: Paint[]) => number;
};

const words = (s: string) => new Set(s.split(/\s+/).filter(Boolean));

const C_QUOTES = ['"', "'"];

const python: Lang = {
  name: "Python",
  keywords: words("and as assert async await break class continue def del elif else except finally for from global if import in is lambda nonlocal not or pass raise return try while with yield match case type"),
  consts: words("True False None self cls"),
  types: words("int float str bool bytes list dict set tuple object Exception"),
  line: ["#"],
  quotes: ['"""', "'''", 'f"""', "f'''", 'r"""', "r'''", 'f"', "f'", 'r"', "r'", 'b"', "b'", '"', "'"],
  closeOf: { 'f"""': '"""', "f'''": "'''", 'r"""': '"""', "r'''": "'''", 'f"': '"', "f'": "'", 'r"': '"', "r'": "'", 'b"': '"', "b'": "'" },
  multiline: new Set(['"""', "'''", 'f"""', "f'''", 'r"""', "r'''"]),
  raw: new Set(['r"""', "r'''", 'r"', "r'"]),
  decorator: "@",
};

const JS_KEYWORDS =
  "break case catch class const continue debugger default delete do else export extends finally for function if import in instanceof let new return super switch this throw try typeof var void while with yield async await of static get set as from";
const ts: Lang = {
  name: "TypeScript",
  keywords: words(`${JS_KEYWORDS} type interface enum implements private protected public readonly declare namespace abstract keyof infer is satisfies`),
  consts: words("true false null undefined NaN Infinity"),
  types: words("string number boolean any unknown never void object bigint symbol"),
  line: ["//"],
  blocks: [["/*", "*/"]],
  quotes: ['"', "'", "`"],
  multiline: new Set(["`"]),
  decorator: "@",
  special: (text, i, out) => {
    // JSX and HTML-ish tags: <Name or </name, coloured as tags.
    if (text[i] !== "<") return i;
    const m = /<\/?([A-Za-z][\w.-]*)/y;
    m.lastIndex = i;
    const r = m.exec(text);
    if (!r || (i > 0 && /[\w)\]]/.test(text[i - 1] ?? "")) || !/[\s>/]/.test(text[i + r[0].length] ?? ">")) return i;
    out.push([i + r[0].indexOf(r[1]), i + r[0].length, "t-tag"]);
    return i + r[0].length;
  },
};

const rust: Lang = {
  name: "Rust",
  keywords: words("as async await break const continue crate dyn else enum extern fn for if impl in let loop match mod move mut pub ref return static struct super trait type unsafe use where while"),
  consts: words("true false self Self None Some Ok Err"),
  types: words("i8 i16 i32 i64 i128 isize u8 u16 u32 u64 u128 usize f32 f64 bool char str String Vec Option Result Box"),
  line: ["//"],
  blocks: [["/*", "*/"]],
  quotes: ['r#"', 'b"', '"'],
  closeOf: { 'r#"': '"#', 'b"': '"' },
  multiline: new Set(['r#"', '"']),
  raw: new Set(['r#"']),
  decorator: "#[",
  special: (text, i, out) => {
    // A char literal ('a', '\n') but not a lifetime ('a).
    if (text[i] !== "'") return i;
    const m = /'(?:\\.|[^\\'])'/y;
    m.lastIndex = i;
    const r = m.exec(text);
    if (r) {
      out.push([i, i + r[0].length, "t-str"]);
      return i + r[0].length;
    }
    const l = /'[A-Za-z_]\w*/y;
    l.lastIndex = i;
    const life = l.exec(text);
    if (!life) return i;
    out.push([i, i + life[0].length, "t-meta"]);
    return i + life[0].length;
  },
};

const go: Lang = {
  name: "Go",
  keywords: words("break case chan const continue default defer else fallthrough for func go goto if import interface map package range return select struct switch type var"),
  consts: words("true false nil iota"),
  types: words("bool byte complex64 complex128 error float32 float64 int int8 int16 int32 int64 rune string uint uint8 uint16 uint32 uint64 uintptr any"),
  line: ["//"],
  blocks: [["/*", "*/"]],
  quotes: ['"', "'", "`"],
  multiline: new Set(["`"]),
  raw: new Set(["`"]),
};

const cLike = (name: string, keywords: string, types: string, consts: string, extra: Partial<Lang> = {}): Lang => ({
  name,
  keywords: words(keywords),
  types: words(types),
  consts: words(consts),
  line: ["//"],
  blocks: [["/*", "*/"]],
  quotes: C_QUOTES,
  ...extra,
});

const java = cLike(
  "Java",
  "abstract assert break case catch class continue default do else enum extends final finally for if implements import instanceof interface native new package private protected public return static super switch synchronized this throw throws transient try volatile while var record sealed permits yield",
  "boolean byte char double float int long short void String Object",
  "true false null",
  { decorator: "@", quotes: ['"""', '"', "'"], multiline: new Set(['"""']) },
);
const kotlin = cLike(
  "Kotlin",
  "as break class continue do else for fun if in interface is object package return super this throw try typealias typeof val var when while by catch constructor init companion data enum sealed override open private protected public internal abstract final suspend inline import lateinit",
  "Int Long Short Byte Double Float Boolean Char String Unit Any Nothing List Map Set",
  "true false null",
  { decorator: "@", quotes: ['"""', '"', "'"], multiline: new Set(['"""']) },
);
const csharp = cLike(
  "C#",
  "abstract as base break case catch checked class const continue default delegate do else enum event explicit extern finally fixed for foreach goto if implicit in interface internal is lock namespace new operator out override params private protected public readonly record ref return sealed sizeof stackalloc static struct switch this throw try typeof unchecked unsafe using virtual volatile while async await var get set init where yield",
  "bool byte char decimal double float int long object sbyte short string uint ulong ushort void dynamic",
  "true false null",
  { quotes: ['@"', '$"', '"', "'"], closeOf: { '@"': '"', '$"': '"' }, raw: new Set(['@"']) },
);
const c = cLike(
  "C",
  "auto break case const continue default do else enum extern for goto if inline register restrict return sizeof static struct switch typedef union volatile while class namespace template typename public private protected virtual override using new delete operator friend constexpr noexcept nullptr_t this throw try catch explicit mutable",
  "char double float int long short signed unsigned void bool size_t int8_t int16_t int32_t int64_t uint8_t uint16_t uint32_t uint64_t auto std string vector",
  "true false NULL nullptr",
  {
    lineStart: (text, out) => {
      const m = /^\s*#\s*\w+/.exec(text);
      if (m) out.push([text.indexOf("#"), m[0].length, "t-meta"]);
      return m ? m[0].length : 0;
    },
  },
);
const swift = cLike(
  "Swift",
  "associatedtype class deinit enum extension fileprivate func import init inout internal let open operator private protocol public rethrows static struct subscript typealias var break case continue default defer do else fallthrough for guard if in repeat return switch where while as catch is throw throws try async await some any self Self",
  "Int Double Float Bool String Character Array Dictionary Set Optional",
  "true false nil",
  { decorator: "@", quotes: ['"""', '"'], multiline: new Set(['"""']) },
);
const php = cLike(
  "PHP",
  "abstract and array as break callable case catch class clone const continue declare default do echo else elseif empty enddeclare endfor endforeach endif endswitch endwhile extends final finally fn for foreach function global goto if implements include include_once instanceof insteadof interface isset list match namespace new or print private protected public readonly require require_once return static switch throw trait try unset use var while xor yield",
  "int float string bool array object mixed void null",
  "true false null TRUE FALSE NULL",
  {
    line: ["//", "#"],
    special: (text, i, out) => {
      if (text[i] !== "$") return i;
      const m = /\$[A-Za-z_]\w*/y;
      m.lastIndex = i;
      const r = m.exec(text);
      if (!r) return i;
      out.push([i, i + r[0].length, "t-var"]);
      return i + r[0].length;
    },
  },
);

const ruby: Lang = {
  name: "Ruby",
  keywords: words("alias and begin break case class def defined? do else elsif end ensure for if in module next not or redo rescue retry return self super then undef unless until when while yield require require_relative attr_reader attr_accessor attr_writer private protected public lambda proc"),
  consts: words("true false nil"),
  line: ["#"],
  quotes: ['"', "'"],
  multiline: new Set(['"', "'"]),
  special: (text, i, out) => {
    const m = /(?::[A-Za-z_]\w*[?!]?|@{1,2}[A-Za-z_]\w*)/y;
    if (text[i] !== ":" && text[i] !== "@") return i;
    m.lastIndex = i;
    const r = m.exec(text);
    if (!r || (text[i] === ":" && i > 0 && /[\w:]/.test(text[i - 1]))) return i;
    out.push([i, i + r[0].length, text[i] === ":" ? "t-const" : "t-var"]);
    return i + r[0].length;
  },
};

/** `$NAME`, `${...}` and `$1` in a shell line. */
function shellVar(text: string, i: number, out: Paint[]): number {
  if (text[i] !== "$") return i;
  const m = /\$(?:\{[^}]*\}|[A-Za-z_]\w*|[0-9#?@*$!-])/y;
  m.lastIndex = i;
  const r = m.exec(text);
  if (!r) return i;
  out.push([i, i + r[0].length, "t-var"]);
  return i + r[0].length;
}

const shell: Lang = {
  name: "Shell",
  keywords: words("if then else elif fi case esac for select while until do done in function time return exit export local readonly declare unset set shift source alias break continue eval exec trap"),
  consts: words("true false"),
  line: ["#"],
  hashAnywhere: false,
  quotes: ['"', "'"],
  multiline: new Set(['"', "'"]),
  raw: new Set(["'"]),
  capsTypes: false,
  calls: false,
  special: (text, i, out) => {
    if (text.startsWith("#!", i) && i === 0) {
      out.push([0, text.length, "t-meta"]);
      return text.length;
    }
    return shellVar(text, i, out);
  },
};

const powershell: Lang = {
  name: "PowerShell",
  keywords: words("begin break catch class continue data define do dynamicparam else elseif end enum exit filter finally for foreach from function hidden if in param process return static switch throw trap try until using var while"),
  consts: words("$true $false $null true false"),
  ci: true,
  line: ["#"],
  blocks: [["<#", "#>"]],
  quotes: ['"', "'"],
  multiline: new Set(['"', "'"]),
  raw: new Set(["'"]),
  capsTypes: false,
  special: (text, i, out) => {
    if (text[i] === "$") {
      const m = /\$(?:\{[^}]*\}|[\w:]+)/y;
      m.lastIndex = i;
      const r = m.exec(text);
      if (!r) return i;
      out.push([i, i + r[0].length, /^\$(true|false|null)$/i.test(r[0]) ? "t-const" : "t-var"]);
      return i + r[0].length;
    }
    // Verb-Noun commands and -Parameters.
    const m = /(?:[A-Z][a-z]+-[A-Z]\w*|-[A-Za-z]\w*)/y;
    m.lastIndex = i;
    const r = m.exec(text);
    if (!r || (i > 0 && /\w/.test(text[i - 1]))) return i;
    out.push([i, i + r[0].length, text[i] === "-" ? "t-attr" : "t-fn"]);
    return i + r[0].length;
  },
};

const sql: Lang = {
  name: "SQL",
  keywords: words(
    "select from where and or not in is null as join left right inner outer full cross on group by order having limit offset union all distinct insert into values update set delete create table view index drop alter add column primary key foreign references constraint unique default check case when then else end exists between like ilike with recursive returning begin commit rollback transaction grant revoke if replace function returns language trigger asc desc over partition window filter using natural lateral",
  ),
  types: words("int integer bigint smallint serial bigserial text varchar char boolean bool date time timestamp timestamptz interval numeric decimal real double precision json jsonb uuid bytea"),
  consts: words("true false null"),
  ci: true,
  line: ["--"],
  blocks: [["/*", "*/"]],
  quotes: ["'", '"'],
  multiline: new Set(["'"]),
  escapes: false,
  capsTypes: false,
};

/** An HTML or XML tag at `i`: the name a tag, its attributes, their values strings. */
function tag(text: string, i: number, out: Paint[]): number {
  if (text[i] !== "<") return i;
  const m = /<\/?([A-Za-z][\w:.-]*)|<[!?][A-Za-z]+/y;
  m.lastIndex = i;
  const r = m.exec(text);
  if (!r) return i;
  out.push([i, i + r[0].length, "t-tag"]);
  let k = i + r[0].length;
  const attr = /\s*([A-Za-z_:@#.[\]()-][\w:.@#[\]()-]*)(\s*=\s*)?/y;
  for (;;) {
    while (k < text.length && /\s/.test(text[k])) k++;
    if (k >= text.length) return k;
    if (text[k] === ">" || text.startsWith("/>", k) || text.startsWith("?>", k)) {
      const end = text[k] === ">" ? k + 1 : k + 2;
      out.push([k, end, "t-tag"]);
      return end;
    }
    if (text[k] === '"' || text[k] === "'") {
      const close = text.indexOf(text[k], k + 1);
      const end = close < 0 ? text.length : close + 1;
      out.push([k, end, "t-str"]);
      k = end;
      continue;
    }
    attr.lastIndex = k;
    const a = attr.exec(text);
    if (!a || a[0].length === 0) {
      k++;
      continue;
    }
    out.push([k, k + a[1].length, "t-attr"]);
    k += a[0].length;
  }
}

const html: Lang = {
  name: "HTML",
  keywords: new Set(),
  blocks: [["<!--", "-->"]],
  capsTypes: false,
  calls: false,
  escapes: false,
  special: (text, i, out) => {
    if (text[i] === "&") {
      const m = /&#?\w+;/y;
      m.lastIndex = i;
      const r = m.exec(text);
      if (r) {
        out.push([i, i + r[0].length, "t-const"]);
        return i + r[0].length;
      }
    }
    if (text[i] !== "<") return text[i] === " " ? i : skipText(text, i);
    return tag(text, i, out);
  },
};

/** Plain text between tags: nothing to color up to the next tag or entity. */
function skipText(text: string, i: number): number {
  let k = i;
  while (k < text.length && text[k] !== "<" && text[k] !== "&") k++;
  return k > i ? k : i;
}

const css: Lang = {
  name: "CSS",
  keywords: words("important from to and not only"),
  line: [],
  blocks: [["/*", "*/"]],
  quotes: C_QUOTES,
  capsTypes: false,
  special: (text, i, out) => {
    const ch = text[i];
    // A property: a word before ":" with no "{" after it on the line (a selector's `a:hover {` has one).
    const prop = /-{0,2}[A-Za-z][\w-]*(?=\s*:(?!:))/y;
    prop.lastIndex = i;
    const p = /[A-Za-z-]/.test(ch) ? prop.exec(text) : null;
    if (p && !text.includes("{", i)) {
      out.push([i, i + p[0].length, "t-attr"]);
      return i + p[0].length;
    }
    // At-rules, colors, units, selectors' classes and ids.
    const m = /@[\w-]+|#[\da-fA-F]{3,8}\b|\d*\.?\d+(?:px|em|rem|%|vh|vw|s|ms|deg|fr|ch|ex|pt)?\b|var(?=\()/y;
    m.lastIndex = i;
    const r = m.exec(text);
    if (r && r[0].length > 0) {
      out.push([i, i + r[0].length, ch === "@" ? "t-kw" : r[0] === "var" ? "t-fn" : "t-num"]);
      return i + r[0].length;
    }
    if (ch === "." || ch === "#") {
      const s = /[.#][A-Za-z_-][\w-]*/y;
      s.lastIndex = i;
      const sel = s.exec(text);
      if (sel) {
        out.push([i, i + sel[0].length, "t-type"]);
        return i + sel[0].length;
      }
    }
    return i;
  },
};

const json: Lang = {
  name: "JSON",
  keywords: new Set(),
  consts: words("true false null"),
  line: ["//"],
  blocks: [["/*", "*/"]],
  quotes: ['"'],
  keyStrings: true,
  capsTypes: false,
  calls: false,
};

/** A key at the start of a YAML or TOML line: `key:` / `- key:` / `key =`, and `[section]`. */
function keyStart(sep: ":" | "="): (text: string, out: Paint[]) => number {
  const re = sep === ":" ? /^(\s*(?:-\s+)?)((?:"[^"]*"|'[^']*'|[^\s#:'"][^:#]*?))(\s*:)(?=\s|$)/ : /^(\s*)([\w.-]+|"[^"]*")(\s*=)/;
  return (text, out) => {
    if (sep === "=") {
      const s = /^\s*\[\[?[^\]]*\]\]?/.exec(text);
      if (s) {
        out.push([text.indexOf("["), s[0].length, "t-tag"]);
        return s[0].length;
      }
    } else {
      const doc = /^(---|\.\.\.)\s*$/.exec(text);
      if (doc) {
        out.push([0, doc[0].length, "t-meta"]);
        return text.length;
      }
    }
    const m = re.exec(text);
    if (!m) return 0;
    const at = m[1].length;
    out.push([at, at + m[2].length, "t-attr"]);
    return at + m[2].length + m[3].length;
  };
}

const yaml: Lang = {
  name: "YAML",
  keywords: new Set(),
  consts: words("true false null yes no on off True False Null ~"),
  line: ["#"],
  hashAnywhere: false,
  quotes: ['"', "'"],
  capsTypes: false,
  calls: false,
  lineStart: keyStart(":"),
  special: (text, i, out) => {
    // Anchors, aliases and tags.
    const m = /[&*][\w-]+|![\w!/.-]*/y;
    if (!"&*!".includes(text[i])) return i;
    m.lastIndex = i;
    const r = m.exec(text);
    if (!r || r[0].length < 2) return i;
    out.push([i, i + r[0].length, "t-meta"]);
    return i + r[0].length;
  },
};

const toml: Lang = {
  name: "TOML",
  keywords: new Set(),
  consts: words("true false"),
  line: ["#", ";"],
  quotes: ['"""', "'''", '"', "'"],
  multiline: new Set(['"""', "'''"]),
  raw: new Set(["'''", "'"]),
  capsTypes: false,
  calls: false,
  lineStart: keyStart("="),
};

const markdown: Lang = {
  name: "Markdown",
  keywords: new Set(),
  capsTypes: false,
  calls: false,
  escapes: false,
  blocks: [["<!--", "-->"]],
  lineStart: (text, out) => {
    const h = /^\s{0,3}#{1,6}\s.*$/.exec(text);
    if (h) {
      out.push([0, text.length, "t-kw"]);
      return text.length;
    }
    const fence = /^\s*(```|~~~).*$/.exec(text);
    if (fence) {
      out.push([0, text.length, "t-meta"]);
      return text.length;
    }
    const list = /^\s*(?:[-*+]|\d+[.)])\s/.exec(text);
    const quote = /^\s*>/.exec(text);
    if (list) out.push([0, list[0].length, "t-meta"]);
    else if (quote) out.push([0, quote[0].length, "t-meta"]);
    return list ? list[0].length : quote ? quote[0].length : 0;
  },
  special: (text, i, out) => {
    const ch = text[i];
    if (text.startsWith("<!--", i)) return i;
    if (ch === "`") {
      const end = text.indexOf("`", i + 1);
      if (end < 0) return i;
      out.push([i, end + 1, "t-str"]);
      return end + 1;
    }
    if (ch === "[" || ch === "!") {
      const m = /!?\[[^\]]*\]\(([^)\s]*)[^)]*\)/y;
      m.lastIndex = i;
      const r = m.exec(text);
      if (r) {
        const url = i + r[0].indexOf("](") + 2;
        out.push([i, url - 1, "t-fn"], [url, url + r[1].length, "t-str"]);
        return i + r[0].length;
      }
    }
    if (ch === "*" || ch === "_") {
      const m = /(\*\*|__)(?=\S)(.+?\S)\1/y;
      m.lastIndex = i;
      const r = m.exec(text);
      if (r) {
        out.push([i, i + r[0].length, "t-type"]);
        return i + r[0].length;
      }
    }
    // Plain prose: nothing to color up to the next mark.
    let k = i;
    while (k < text.length && !"`[!*_<".includes(text[k])) k++;
    return k > i ? k : i + 1;
  },
};

const dockerfile: Lang = {
  name: "Dockerfile",
  keywords: words("from as run cmd label maintainer expose env add copy entrypoint volume user workdir arg onbuild stopsignal healthcheck shell"),
  ci: true,
  line: ["#"],
  hashAnywhere: false,
  quotes: ['"', "'"],
  capsTypes: false,
  calls: false,
  special: shellVar,
  lineStart: (text, out) => {
    const m = /^\s*([A-Za-z]+)\b/.exec(text);
    if (!m || !dockerfile.keywords.has(m[1].toLowerCase())) return 0;
    out.push([m[0].length - m[1].length, m[0].length, "t-kw"]);
    return m[0].length;
  },
};

const makefile: Lang = {
  name: "Makefile",
  keywords: words("ifeq ifneq ifdef ifndef else endif include define endef export override"),
  line: ["#"],
  quotes: ['"', "'"],
  capsTypes: false,
  calls: false,
  lineStart: (text, out) => {
    const m = /^([\w.%/$() -]+?)(\s*::?)(?!=)/.exec(text);
    if (!m || text.startsWith("\t")) return 0;
    out.push([0, m[1].length, "t-fn"]);
    return m[0].length;
  },
  special: (text, i, out) => {
    if (text[i] !== "$") return i;
    const m = /\$(?:\([^)]*\)|\{[^}]*\}|.)/y;
    m.lastIndex = i;
    const r = m.exec(text);
    if (!r) return i;
    out.push([i, i + r[0].length, "t-var"]);
    return i + r[0].length;
  },
};

const BY_EXT: Record<string, Lang> = {
  py: python, pyi: python, pyw: python,
  ts: ts, tsx: ts, mts: ts, cts: ts, js: ts, jsx: ts, mjs: ts, cjs: ts,
  rs: rust,
  go: go,
  java: java, kt: kotlin, kts: kotlin, cs: csharp, swift: swift, scala: java, groovy: java, gradle: java, dart: java,
  c: c, h: c, cc: c, cpp: c, cxx: c, hpp: c, hh: c, hxx: c, m: c, mm: c,
  php: php,
  rb: ruby, rake: ruby, gemspec: ruby,
  sh: shell, bash: shell, zsh: shell, fish: shell, ksh: shell,
  ps1: powershell, psm1: powershell, psd1: powershell,
  sql: sql,
  html: html, htm: html, xhtml: html, xml: html, svg: html, vue: html, svelte: html, xaml: html, csproj: html, props: html, targets: html, plist: html, resx: html,
  css: css, scss: css, sass: css, less: css,
  json: json, jsonc: json, json5: json, ipynb: json, webmanifest: json,
  yaml: yaml, yml: yaml,
  toml: toml, ini: toml, cfg: toml, conf: toml, properties: toml, editorconfig: toml,
  md: markdown, markdown: markdown, mdx: markdown,
  mk: makefile, mak: makefile,
};

const BY_NAME: Record<string, Lang> = {
  dockerfile: dockerfile,
  containerfile: dockerfile,
  makefile: makefile,
  gnumakefile: makefile,
  ".bashrc": shell,
  ".zshrc": shell,
  ".profile": shell,
  ".gitconfig": toml,
  ".gitmodules": toml,
  ".env": shell,
  "cargo.lock": toml,
  "package-lock.json": json,
};

/** The language of a file by its name, or null for one refrail does not color. */
export function langOf(path: string | null | undefined): Lang | null {
  if (!path) return null;
  const name = path.slice(path.lastIndexOf("/") + 1).toLowerCase();
  if (BY_NAME[name]) return BY_NAME[name];
  if (name.startsWith("dockerfile") || name.endsWith(".dockerfile")) return dockerfile;
  const dot = name.lastIndexOf(".");
  if (dot < 0) return null;
  return BY_EXT[name.slice(dot + 1)] ?? null;
}
