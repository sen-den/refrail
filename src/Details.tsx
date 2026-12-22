import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import FileTree, { LineDelta } from "./FileTree";
import { detailDate } from "./format";
import { compareBranches, loadFavorites, refColor } from "./branches";
import { open } from "./github";
import { RowSplitter, usePane } from "./panes";
import { coAuthors, commitCandidates, splitMessage } from "./messageLinks";
import type { BranchRef, CommitDetails, FileChange, GithubRepo, Identity, LineCounts, Refs, Repo } from "./types";

// The details pane under the JetBrains log: the files the selection changes as a folder tree,
// then each selected commit's message in monospace, its hash, author and dates, and the
// branches that contain it.

/** Commits whose message the pane shows; the file tree covers up to 100. */
const SHOWN_COMMITS = 10;
/** Commits whose containing branches are looked up. */
const BRANCH_LOOKUPS = 3;
const DELAY = 120;
/** The least of the file tree and of the messages under it, however the divider is dragged. */
const FILES_MIN = 60;
const MESSAGE_MIN = 90;
/** Branches named under a commit before "and N more". */
const BRANCHES_SHOWN = 8;

type Props = {
  repo: Repo;
  oids: string[];
  /** Opens a file of the selection in a Diff tab. */
  onOpenDiff: (file: FileChange, label: string) => void;
  /** Opens a file's history up to a commit in a History tab. */
  onHistory: (path: string, rev: string) => void;
  /** Opens a file in the Files tab as a commit has it. */
  onOpenFile: (path: string, rev: string) => void;
  /** For the order of "In N branches": the branch tree's refs, who you are. */
  refs: Refs | null;
  me: Identity | null;
  /** The repo on GitHub, for #123 links; null elsewhere. */
  github: GithubRepo | null;
  /** Selects a commit in the Log: a commit id in a message, a merge's parent. */
  onJump: (oid: string, name: string) => void;
};

/** The branches that contain a commit, in the branch tree's order: HEAD, trunks, favorites, yours, newest. */
function ordered(names: string[], refs: Refs | null, repoId: string, me: Identity | null): string[] {
  const byName = new Map<string, BranchRef>();
  for (const r of refs?.refs ?? []) if (r.kind !== "tag") byName.set(r.name, r);
  const favorites = loadFavorites(repoId);
  return [...names].sort((a, b) => {
    if (a === "HEAD" || b === "HEAD") return Number(b === "HEAD") - Number(a === "HEAD");
    const ra = byName.get(a);
    const rb = byName.get(b);
    if (!ra || !rb) return Number(!ra) - Number(!rb) || a.localeCompare(b);
    return compareBranches(ra, rb, favorites, me);
  });
}

function BranchesLine({ names, refs }: { names: string[]; refs: Refs | null }) {
  const [all, setAll] = useState(false);
  const shown = all ? names : names.slice(0, BRANCHES_SHOWN);
  const kindOf = (n: string) => refs?.refs.find((r) => r.name === n)?.kind ?? "local";
  return (
    <>
      In {names.length} {names.length === 1 ? "branch" : "branches"}:{" "}
      {shown.map((n, i) => (
        <span key={n}>
          {i > 0 && ", "}
          {n !== "HEAD" && <span className="branch-dot" style={{ background: refColor(n, kindOf(n)) }} />}
          {n}
        </span>
      ))}
      {names.length > shown.length && (
        <>
          {" "}
          <button className="link" onClick={() => setAll(true)}>
            and {names.length - shown.length} more
          </button>
        </>
      )}
    </>
  );
}

/** What a Diff tab of this selection compares: "4654de16 subject" or "3 commits, a1b2c3d4…e5f6a7b8". */
function selectionLabel(oids: string[], details: CommitDetails[] | null): string {
  if (oids.length === 1) {
    const subject = details?.find((d) => d.oid === oids[0])?.message.split("\n")[0];
    return subject ? `${oids[0].slice(0, 8)} ${subject}` : oids[0].slice(0, 8);
  }
  return `${oids.length} commits, ${oids[oids.length - 1].slice(0, 8)}…${oids[0].slice(0, 8)}`;
}

/** The line above the tree: "3 commits · 484 files +12,345 −6,789", summed over the files listed. */
function Summary({ commits, files, lines }: { commits: number; files: FileChange[]; lines: LineCounts | null | undefined }) {
  let added = 0;
  let removed = 0;
  let binary = 0;
  for (const f of files) {
    const n = lines?.files[f.path];
    if (n === null) binary++;
    else if (n) {
      added += n[0];
      removed += n[1];
    }
  }
  const how =
    commits === 1
      ? "Lines added and removed against its first parent."
      : lines?.summed
        ? "The commits picked are not one chain, so these add up each commit's own changes, as the Diff tab shows them."
        : "Lines added and removed from the oldest commit's parent to the newest, as one change, as the Diff tab shows it.";
  return (
    <div className="details-summary" title={lines ? how : undefined}>
      {commits > 1 && <>{commits} commits · </>}
      {files.length.toLocaleString("en-US")} {files.length === 1 ? "file" : "files"}
      {lines ? (
        <LineDelta n={[added, removed]} both />
      ) : (
        lines === undefined && <span className="ft-count">counting lines…</span>
      )}
      {binary > 0 && <span className="ft-count">{binary} binary</span>}
    </div>
  );
}

export default function Details({ repo, oids, onOpenDiff, onHistory, onOpenFile, refs, me, github, onJump }: Props) {
  const [files, setFiles] = useState<FileChange[] | null>(null);
  /** Line counts, with the selection they were read for, so a list and counts of two selections never mix. */
  const [lines, setLines] = useState<{ key: string; counts: LineCounts | null } | null>(null);
  const [filesFor, setFilesFor] = useState("");
  /** The menu of a right-click on a file. */
  const filesPane = usePane("details.files", null);
  const [menu, setMenu] = useState<{ file: FileChange; x: number; y: number } | null>(null);
  useEffect(() => {
    if (!menu) return;
    const close = () => setMenu(null);
    const escape = (e: KeyboardEvent) => e.key === "Escape" && close();
    document.addEventListener("mousedown", close);
    document.addEventListener("keydown", escape);
    window.addEventListener("blur", close);
    return () => {
      document.removeEventListener("mousedown", close);
      document.removeEventListener("keydown", escape);
      window.removeEventListener("blur", close);
    };
  }, [menu]);
  const [details, setDetails] = useState<CommitDetails[] | null>(null);
  const [branches, setBranches] = useState<Record<string, string[] | null>>({});
  const [error, setError] = useState<string | null>(null);
  /** Hex runs of the shown messages that are the repo's commits: the run, lower case, to the full id. */
  const [known, setKnown] = useState<Map<string, string>>(new Map());
  /** The commit whose hash was just copied, which says so for a moment. */
  const [copied, setCopied] = useState<string | null>(null);
  useEffect(() => {
    if (!copied) return;
    const timer = setTimeout(() => setCopied(null), 1200);
    return () => clearTimeout(timer);
  }, [copied]);
  useEffect(() => {
    setKnown(new Map());
    if (!details) return;
    const ids = [...new Set(details.flatMap((d) => commitCandidates(d.message)))].slice(0, 50);
    if (!ids.length) return;
    let cancelled = false;
    invoke<(string | null)[]>("commit_resolve", { path: repo.path, ids })
      .then((found) => {
        if (cancelled) return;
        const map = new Map<string, string>();
        ids.forEach((id, i) => {
          const oid = found[i];
          if (oid) map.set(id, oid);
        });
        setKnown(map);
      })
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, [details, repo.path]);

  /** A message's text with its addresses, #123 and commit ids as links. */
  const linked = (text: string) =>
    splitMessage(text, github, known).map((p, i) =>
      p.kind === "text" ? (
        p.text
      ) : (
        <a
          key={i}
          className="msg-link"
          href={p.kind === "url" ? p.url : "#"}
          title={p.kind === "url" ? `Open ${p.url} in the browser` : `Select ${p.oid.slice(0, 8)} in the Log`}
          onClick={(e) => {
            e.preventDefault();
            if (p.kind === "url") open(p.url);
            else onJump(p.oid, p.text);
          }}
        >
          {p.text}
        </a>
      ),
    );

  const joined = oids.join(",");
  useEffect(() => {
    let cancelled = false;
    setError(null);
    if (oids.length === 0) {
      setFiles(null);
      setDetails(null);
      setBranches({});
      return;
    }
    // Wait for the selection to settle while the user walks the log with the keyboard.
    const timer = setTimeout(() => {
      const path = repo.path;
      const key = `${path}\n${joined}`;
      invoke<FileChange[]>("commit_files", { path, oids })
        .then((f) => {
          if (cancelled) return;
          setFiles(f);
          setFilesFor(key);
        })
        .catch((e) => !cancelled && setError(String(e)));
      // Counted apart, so the tree never waits for the line counts of a big change.
      invoke<LineCounts>("commit_lines", { path, oids })
        .then((counts) => !cancelled && setLines({ key, counts }))
        .catch(() => !cancelled && setLines({ key, counts: null }));
      invoke<CommitDetails[]>("commit_details", { path, oids: oids.slice(0, SHOWN_COMMITS) })
        .then((d) => !cancelled && setDetails(d))
        .catch((e) => !cancelled && setError(String(e)));
      setBranches({});
      for (const oid of oids.slice(0, BRANCH_LOOKUPS)) {
        invoke<string[]>("commit_branches", { path, oid })
          .then((b) => !cancelled && setBranches((prev) => ({ ...prev, [oid]: b })))
          .catch(() => !cancelled && setBranches((prev) => ({ ...prev, [oid]: null })));
      }
    }, DELAY);
    return () => {
      cancelled = true;
      clearTimeout(timer);
    };
    // oids is compared by value through `joined`.
  }, [repo.path, joined]); // eslint-disable-line react-hooks/exhaustive-deps

  /** The counts of the listed files' selection only: undefined while counting, null if they failed. */
  const shownLines = lines && lines.key === filesFor ? lines.counts : undefined;

  if (oids.length === 0) {
    return (
      <aside className="pane details">
        <p className="placeholder">Select a commit.</p>
      </aside>
    );
  }

  return (
    <aside className="pane details">
      <div className="details-files" style={filesPane.size === null ? undefined : { flexBasis: filesPane.size, maxHeight: `calc(100% - ${MESSAGE_MIN}px)` }}>
        {error && <p className="placeholder warn">{error}</p>}
        {files && <Summary commits={oids.length} files={files} lines={shownLines} />}
        {files && (
          <FileTree
            files={files}
            lines={shownLines?.files}
            onOpen={(f) => onOpenDiff(f, selectionLabel(oids, details))}
            onMenu={(file, x, y) => setMenu({ file, x, y })}
          />
        )}
      </div>
      <RowSplitter pane={filesPane} min={FILES_MIN} rest={MESSAGE_MIN} />
      {menu && (
        <div className="context-menu" style={{ left: Math.min(menu.x, window.innerWidth - 240), top: menu.y }} onMouseDown={(e) => e.stopPropagation()}>
          <button
            className="menu-item"
            onClick={() => {
              onOpenDiff(menu.file, selectionLabel(oids, details));
              setMenu(null);
            }}
          >
            Open the diff
          </button>
          <button
            className="menu-item"
            title={`The commits that changed ${menu.file.path} up to ${oids[0].slice(0, 8)}, following renames`}
            onClick={() => {
              onHistory(menu.file.path, oids[0]);
              setMenu(null);
            }}
          >
            Show history
          </button>
          <button
            className="menu-item"
            disabled={menu.file.status === "D"}
            title={
              menu.file.status === "D"
                ? `${menu.file.path} is deleted at ${oids[0].slice(0, 8)}`
                : `${menu.file.path} as ${oids[0].slice(0, 8)} has it, in the Files tab, with its blame`
            }
            onClick={() => {
              onOpenFile(menu.file.path, oids[0]);
              setMenu(null);
            }}
          >
            Open at this commit
          </button>
        </div>
      )}
      <div className="details-commits">
        {details?.map((d) => {
          const [subject, ...body] = d.message.split("\n");
          const list = branches[d.oid];
          const committedBy = d.committer !== d.author || d.committerEmail !== d.email ? ` by ${d.committer}` : "";
          return (
            <div key={d.oid} className="commit-detail">
              <pre className="message">
                <b>{linked(subject)}</b>
                {body.length > 0 && (
                  <>
                    {"\n"}
                    {linked(body.join("\n"))}
                  </>
                )}
              </pre>
              <div className="meta">
                <button
                  className="hash copy-hash"
                  title={`${d.oid}: click to copy`}
                  onClick={() => {
                    navigator.clipboard.writeText(d.oid);
                    setCopied(d.oid);
                  }}
                >
                  {copied === d.oid ? "copied" : d.oid.slice(0, 8)}
                </button>{" "}
                {d.author} <span className="email">&lt;{d.email}&gt;</span> on {detailDate(d.authorTime)}
              </div>
              {(d.commitTime !== d.authorTime || committedBy) && (
                <div className="meta muted">
                  committed{committedBy} on {detailDate(d.commitTime)}
                </div>
              )}
              {coAuthors(d.message).length > 0 && (
                <div className="meta muted co-authors">
                  with{" "}
                  {coAuthors(d.message).map((c, i) => (
                    <span key={c.email} title={c.email}>
                      {i > 0 && ", "}
                      {c.name}
                    </span>
                  ))}
                </div>
              )}
              {d.parents.length > 1 && (
                <div className="meta muted">
                  merge of{" "}
                  {d.parents.map((p, i) => (
                    <span key={p}>
                      {i > 0 && ", "}
                      <a
                        className="msg-link hash"
                        href="#"
                        title={`Select ${p.slice(0, 8)} in the Log`}
                        onClick={(e) => {
                          e.preventDefault();
                          onJump(p, p.slice(0, 8));
                        }}
                      >
                        {p.slice(0, 8)}
                      </a>
                    </span>
                  ))}
                </div>
              )}
              {d.oid in branches && (
                <div className="meta branches-line">
                  {list === null
                    ? "Could not read the branches."
                    : list && list.length > 0
                      ? <BranchesLine key={d.oid} names={ordered(list, refs, repo.id, me)} refs={refs} />
                      : "In no branch"}
                </div>
              )}
            </div>
          );
        })}
        {details && oids.length > SHOWN_COMMITS && (
          <p className="placeholder">and {oids.length - SHOWN_COMMITS} more commits</p>
        )}
      </div>
    </aside>
  );
}
