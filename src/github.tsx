import { createContext, useContext, useEffect, useLayoutEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { invoke } from "@tauri-apps/api/core";
import { openUrl } from "@tauri-apps/plugin-opener";
import type { Ci, CiState, GithubRepo, LogRef, LogSource, TokenHost } from "./types";

// GitHub pieces shared by the log, the branch board and the status bar. A CI state always shows
// as an icon with words in its tooltip, never as color alone.

const MARK: Record<CiState, { icon: string; word: string }> = {
  success: { icon: "✓", word: "passed" },
  failure: { icon: "✗", word: "failed" },
  pending: { icon: "●", word: "running" },
  waiting: { icon: "⏸", word: "waiting for approval" },
};

/** "for 17 days", "for 3 h": how long a check has waited, from its status's time (seconds). */
function waited(since: number | undefined, now = Date.now()): string {
  if (!since || !Number.isFinite(since)) return "";
  const minutes = Math.max(0, Math.floor((now / 1000 - since) / 60));
  if (minutes < 60) return ` for ${minutes} min`;
  if (minutes < 48 * 60) return ` for ${Math.floor(minutes / 60)} h`;
  return ` for ${Math.floor(minutes / (24 * 60))} days`;
}

export function repoUrl(repo: GithubRepo): string {
  return `https://github.com/${repo.owner}/${repo.name}`;
}

export function commitUrl(repo: GithubRepo, oid: string): string {
  return `${repoUrl(repo)}/commit/${oid}`;
}

/** "CI failed: tests ✗, lint ●; build ✓", one check per line. */
export function ciSummary(ci: Ci): string {
  const head = `CI ${MARK[ci.state].word}`;
  const lines = ci.checks.map(
    (c) => `${MARK[c.state].icon} ${c.name}: ${MARK[c.state].word}${c.state === "waiting" ? waited(c.since) : ""}`,
  );
  if (ci.state === "waiting") lines.push("Nothing runs until someone approves it in the CI.");
  if (ci.total > ci.checks.length) lines.push(`… and ${ci.total - ci.checks.length} more`);
  return [head, ...lines].join("\n");
}

/** A CI state's icon and word: "●" and "running". */
export function ciMark(state: CiState): { icon: string; word: string } {
  return MARK[state];
}

export function open(url: string) {
  openUrl(url).catch(() => {});
}

/** What a CI mark or a plan's check link can ask the app for: a log tab, a Woodpecker token. */
export type CiLogActions = {
  openLog: (log: LogRef) => void;
  /** Opens the Woodpecker token dialog for `host`; `then` runs once a token is saved. */
  addToken: (host: TokenHost, then?: () => void) => void;
  /** Opens a Woodpecker pipeline in the CI tab (phase 55). */
  openCi?: (pipeline: { host: string; repo: number; number: number }) => void;
  /** Opens the deploy dialog for a commit, at a target or the usual one (null) (phase 56). */
  deploy?: (commit: string, target: string | null) => void;
};

/** The repo id and pipeline number of a Woodpecker pipeline's page. */
function pipelineOf(url: string | null): { repo: number; number: number } | null {
  const m = url?.match(/\/repos\/(\d+)\/pipeline\/(\d+)(?:\/\d+)?\/?(?:[?#].*)?$/);
  return m ? { repo: Number(m[1]), number: Number(m[2]) } : null;
}

export const CiLogContext = createContext<CiLogActions | null>(null);

/** A CI mark; clicking it lists the checks, with their logs and pages. */
export function CiMark({ ci, repo, oid }: { ci: Ci; repo: GithubRepo; oid: string }) {
  const [at, setAt] = useState<{ x: number; y: number } | null>(null);
  return (
    <>
      <button
        className={`ci-mark ${ci.state}`}
        title={`${ciSummary(ci)}\n\nClick for the checks and their logs`}
        aria-label={`CI ${MARK[ci.state].word}`}
        onMouseDown={(e) => e.stopPropagation()}
        onClick={(e) => {
          e.stopPropagation();
          setAt(at ? null : { x: e.clientX, y: e.clientY });
        }}
      >
        {MARK[ci.state].icon}
      </button>
      {at && createPortal(<CiPopover ci={ci} repo={repo} oid={oid} x={at.x} y={at.y} onClose={() => setAt(null)} />, document.body)}
    </>
  );
}

/** A commit's checks: each with "Show log" when refrail can read it, and its page. */
function CiPopover({ ci, repo, oid, x, y, onClose }: { ci: Ci; repo: GithubRepo; oid: string; x: number; y: number; onClose: () => void }) {
  const actions = useContext(CiLogContext);
  const [sources, setSources] = useState<LogSource[] | null>(null);
  const box = useRef<HTMLDivElement>(null);
  const [place, setPlace] = useState({ left: x, top: y + 10 });
  useEffect(() => {
    invoke<LogSource[]>("ci_log_sources", { checks: ci.checks })
      .then(setSources)
      .catch(() => setSources([]));
  }, [ci]);
  useLayoutEffect(() => {
    const r = box.current?.getBoundingClientRect();
    if (!r) return;
    const left = Math.max(8, Math.min(x - 12, window.innerWidth - r.width - 12));
    const top = y + 10 + r.height > window.innerHeight - 8 ? Math.max(8, y - r.height - 10) : y + 10;
    setPlace({ left, top });
  }, [x, y, sources]);
  useEffect(() => {
    const escape = (e: KeyboardEvent) => e.key === "Escape" && onClose();
    document.addEventListener("keydown", escape);
    document.addEventListener("mousedown", onClose);
    window.addEventListener("blur", onClose);
    return () => {
      document.removeEventListener("keydown", escape);
      document.removeEventListener("mousedown", onClose);
      window.removeEventListener("blur", onClose);
    };
  }, [onClose]);

  return (
    <div className="ci-pop" ref={box} style={place} role="dialog" aria-label="CI checks" onMouseDown={(e) => e.stopPropagation()}>
      <div className="ci-pop-head">
        CI {MARK[ci.state].word} on {oid.slice(0, 8)}
        {ci.state === "waiting" && waited(Math.min(...ci.checks.filter((c) => c.state === "waiting" && c.since).map((c) => c.since!)))}
      </div>
      {ci.checks.map((c, i) => {
        const s = sources?.[i];
        const readable = c.state !== "success" && s?.kind && actions;
        return (
          <div key={i} className="ci-pop-row">
            <span className={`ci-mark ${c.state}`} aria-label={MARK[c.state].word}>
              {MARK[c.state].icon}
            </span>
            <span className="ci-pop-name" title={`${c.name}: ${MARK[c.state].word}${c.state === "waiting" ? waited(c.since) : ""}`}>
              {c.name}
            </span>
            {readable &&
              (s.token ? (
                <button
                  className="link"
                  onClick={() => {
                    actions.openLog({ oid, check: c });
                    onClose();
                  }}
                >
                  Show log
                </button>
              ) : (
                <button
                  className="link"
                  title={`No Woodpecker token is saved for ${s.host}; add one to read its logs here`}
                  onClick={() => {
                    actions.addToken({ host: s.host!, base: s.base! }, () => actions.openLog({ oid, check: c }));
                    onClose();
                  }}
                >
                  Add a token…
                </button>
              ))}
            {s?.refused && (
              <span className="muted" title={s.refused}>
                no log here
              </span>
            )}
            {s?.kind === "woodpecker" && s.host && actions?.openCi && pipelineOf(c.url) && (
              <button
                className="link"
                title="Its workflows and steps, and Approve, Cancel or Restart, in the CI tab"
                onClick={() => {
                  actions.openCi!({ host: s.host!, ...pipelineOf(c.url)! });
                  onClose();
                }}
              >
                In CI tab
              </button>
            )}
            {c.url && (
              <button className="link" title={c.url} onClick={() => open(c.url!)}>
                Open ↗
              </button>
            )}
          </div>
        );
      })}
      {ci.total > ci.checks.length && <div className="muted ci-pop-more">… and {ci.total - ci.checks.length} more on GitHub</div>}
      <div className="ci-pop-foot">
        <button className="link" title={commitUrl(repo, oid)} onClick={() => open(commitUrl(repo, oid))}>
          {oid.slice(0, 8)} on GitHub ↗
        </button>
      </div>
    </div>
  );
}
