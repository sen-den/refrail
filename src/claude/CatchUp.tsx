import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import type { ClaudeStatus, Digest, DigestState, Repo } from "../types";
import { RowSplitter, usePane } from "../panes";
import { claudeMeta } from "./meta";
import SummaryBody from "./SummaryBody";
import { bumpSummaries } from "./summaries";

/** The least of the digest, and what is left of the tab to the log (its toolbar and a few rows). */
const DIGEST_MIN = 60;
const LOG_MIN = 160;

/**
 * Above the log: how many commits arrived since the repo was last opened (the "new" dots), and
 * Claude's digest of them, asked for by a click and kept per set of commits: the Log marks it on
 * the newest of them, where it stays after they stop being new.
 */
export default function CatchUp({
  repo,
  marks,
  claude,
  onJump,
}: {
  repo: Repo;
  /** Bumped when the repo was opened again: the new commits changed. */
  marks: number;
  claude: ClaudeStatus | null;
  onJump: (oid: string, name: string) => void;
}) {
  const [state, setState] = useState<DigestState | null>(null);
  const [running, setRunning] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [open, setOpen] = useState(true);
  const pane = usePane("digest", null);

  useEffect(() => {
    setState(null);
    setError(null);
    setRunning(false);
    if (!claude?.installed) return;
    let cancelled = false;
    invoke<DigestState>("claude_digest", { id: repo.id, path: repo.path, name: repo.name, run: false })
      .then((s) => {
        if (cancelled) return;
        setState(s);
        // A digest from before phase 53 was just kept as a summary: the Log marks it.
        if (s.digest) bumpSummaries(repo.id);
      })
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, [repo.id, repo.path, repo.name, marks, claude?.installed]);

  if (!claude?.installed || !state || state.unseen === 0) return null;

  const run = () => {
    setRunning(true);
    setError(null);
    invoke<DigestState>("claude_digest", { id: repo.id, path: repo.path, name: repo.name, run: true })
      .then((s) => {
        setState(s);
        setOpen(true);
        bumpSummaries(repo.id);
      })
      .catch((e) => setError(String(e)))
      .finally(() => setRunning(false));
  };

  const digest: Digest | undefined = state.digest?.value;
  // The digest cites short hashes; the log jumps by full id.
  const full = (short: string) => state.oids.find((o) => o.startsWith(short.toLowerCase()));
  const n = state.unseen;

  const shown = !!digest && open;

  // The height is a most: a digest shorter than it takes only its own.
  return (
    <>
      <div className={shown ? "catch-up open" : "catch-up"} style={shown && pane.size !== null ? { maxHeight: `min(${pane.size}px, 100% - ${LOG_MIN}px)` } : undefined}>
        <div className="catch-up-bar">
          <span className="unseen-dot" aria-hidden />
          <span>
            {n} new {n === 1 ? "commit" : "commits"} on origin since you last opened {repo.name}
          </span>
          {digest ? (
            <button className="link" onClick={() => setOpen((o) => !o)}>
              {open ? "Hide the digest" : "Show the digest"}
            </button>
          ) : (
            <button
              className="link"
              disabled={running || !claude.loggedIn}
              title={
                claude.loggedIn
                  ? "Claude Code reads their messages (read only, nothing runs) and writes a short digest"
                  : "Sign in to Claude Code first: click Claude in the status bar"
              }
              onClick={run}
            >
              {running ? "Claude is reading them…" : "Summarize with Claude"}
            </button>
          )}
          {state.digest && <span className="muted">{claudeMeta(state.digest)}</span>}
          {error && <span className="warn">{error}</span>}
        </div>
        {shown && (
          <div className="digest">
            <SummaryBody digest={digest} resolve={full} onJump={onJump} />
          </div>
        )}
      </div>
      {shown && <RowSplitter pane={pane} min={DIGEST_MIN} rest={LOG_MIN} />}
    </>
  );
}
