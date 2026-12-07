// A file's type at a glance, as the JetBrains changes view shows it: a page with a short colored
// tag for the kinds this team's repos hold (Python, TypeScript, styles, data, docs, config).

type Kind = { label: string; color: string };

const BY_EXT: Record<string, Kind> = {
  py: { label: "py", color: "#4b8bbe" },
  pyi: { label: "py", color: "#4b8bbe" },
  ipynb: { label: "nb", color: "#e98a3b" },
  ts: { label: "ts", color: "#3d7cc9" },
  tsx: { label: "tsx", color: "#3d7cc9" },
  mts: { label: "ts", color: "#3d7cc9" },
  js: { label: "js", color: "#c9b03d" },
  jsx: { label: "jsx", color: "#c9b03d" },
  mjs: { label: "js", color: "#c9b03d" },
  cjs: { label: "js", color: "#c9b03d" },
  vue: { label: "vue", color: "#41a86b" },
  rs: { label: "rs", color: "#c87b4f" },
  go: { label: "go", color: "#3fa7c4" },
  java: { label: "jv", color: "#c46a3f" },
  kt: { label: "kt", color: "#9065d6" },
  cs: { label: "c#", color: "#7d5ec4" },
  c: { label: "c", color: "#5b8ad6" },
  h: { label: "h", color: "#8a8f98" },
  cpp: { label: "c++", color: "#5b8ad6" },
  css: { label: "css", color: "#4f7fd1" },
  scss: { label: "scss", color: "#c45f93" },
  sass: { label: "sass", color: "#c45f93" },
  less: { label: "less", color: "#4f6fa8" },
  html: { label: "<>", color: "#d0703f" },
  htm: { label: "<>", color: "#d0703f" },
  svg: { label: "svg", color: "#d09a3f" },
  json: { label: "{}", color: "#b0a03d" },
  yml: { label: "yml", color: "#c04f4f" },
  yaml: { label: "yml", color: "#c04f4f" },
  toml: { label: "tml", color: "#9c7a5a" },
  ini: { label: "ini", color: "#8a8f98" },
  cfg: { label: "cfg", color: "#8a8f98" },
  env: { label: "env", color: "#8a8f98" },
  xml: { label: "xml", color: "#d0703f" },
  md: { label: "md", color: "#7a9bc4" },
  mdx: { label: "md", color: "#7a9bc4" },
  rst: { label: "rst", color: "#7a9bc4" },
  txt: { label: "txt", color: "#8a8f98" },
  sql: { label: "sql", color: "#d0a23f" },
  sh: { label: "sh", color: "#6aab73" },
  bash: { label: "sh", color: "#6aab73" },
  ps1: { label: "ps", color: "#4f7fd1" },
  bat: { label: "bat", color: "#6aab73" },
  png: { label: "img", color: "#a87cc4" },
  jpg: { label: "img", color: "#a87cc4" },
  jpeg: { label: "img", color: "#a87cc4" },
  gif: { label: "img", color: "#a87cc4" },
  webp: { label: "img", color: "#a87cc4" },
  ico: { label: "img", color: "#a87cc4" },
  pdf: { label: "pdf", color: "#c04f4f" },
  lock: { label: "lck", color: "#7f838a" },
  csv: { label: "csv", color: "#6aab73" },
  po: { label: "po", color: "#8a8f98" },
  puml: { label: "uml", color: "#b0a03d" },
};

const BY_NAME: Record<string, Kind> = {
  dockerfile: { label: "dkr", color: "#3fa7c4" },
  makefile: { label: "mk", color: "#8a8f98" },
  "package-lock.json": { label: "lck", color: "#7f838a" },
  ".gitignore": { label: "git", color: "#d0703f" },
  ".gitattributes": { label: "git", color: "#d0703f" },
  ".mailmap": { label: "git", color: "#d0703f" },
};

export function fileKind(name: string): Kind | null {
  const lower = name.toLowerCase();
  if (BY_NAME[lower]) return BY_NAME[lower];
  if (lower.startsWith("dockerfile") || lower.endsWith(".dockerfile")) return BY_NAME.dockerfile;
  if (lower.startsWith(".env")) return BY_EXT.env;
  const dot = lower.lastIndexOf(".");
  return dot > 0 ? (BY_EXT[lower.slice(dot + 1)] ?? null) : null;
}

export default function FileIcon({ name }: { name: string }) {
  const kind = fileKind(name);
  return (
    <svg className="file-icon" width="16" height="14" viewBox="0 0 16 14" aria-hidden>
      <path d="M2.5 0.6h6l3 3v9.8h-9Z" fill="none" style={{ stroke: "var(--icon-file)" }} strokeWidth="1" strokeLinejoin="round" />
      <path d="M8.5 0.6v3h3" fill="none" style={{ stroke: "var(--icon-file)" }} strokeWidth="1" strokeLinejoin="round" />
      {kind && (
        <>
          <rect x="0.5" y="6.2" width={kind.label.length > 2 ? 15 : 11} height="7" rx="1.5" fill={kind.color} />
          <text
            x={kind.label.length > 2 ? 8 : 6}
            y="11.6"
            textAnchor="middle"
            fontSize={kind.label.length > 2 ? 5.6 : 6.2}
            fontWeight="700"
            fontFamily="Segoe UI, system-ui, sans-serif"
            fill="#fff"
          >
            {kind.label}
          </text>
        </>
      )}
    </svg>
  );
}
