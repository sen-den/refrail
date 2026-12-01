import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import type { ClaudeStatus, Digest, DigestState, Repo } from "../types";
import { claudeMeta } from "./meta";

/**
 * Above the log: how many commits arrived since the repo was last opened (the "new" dots), and
 * Claude's digest of them, asked for by a click and cached per set of commits.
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

  useEffect(() => {
    setState(null);
    setError(null);
    setRunning(false);
    if (!claude?.installed) return;
    let cancelled = false;
    invoke<DigestState>("claude_digest", { id: repo.id, path: repo.path, name: repo.name, run: false })
      .then((s) => !cancelled && setState(s))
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
      })
      .catch((e) => setError(String(e)))
      .finally(() => setRunning(false));
  };

  const digest: Digest | undefined = state.digest?.value;
  // The digest cites short hashes; the log jumps by full id.
  const full = (short: string) => state.oids.find((o) => o.startsWith(short.toLowerCase()));
  const n = state.unseen;

  return (
    <div className="catch-up">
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
      {digest && open && (
        <div className="digest">
          <p className="digest-headline">{digest.headline}</p>
          {digest.sections.map((s, i) => (
            <div key={i} className="digest-section">
              <h4>{s.title}</h4>
              <ul>
                {s.points.map((p, j) => (
                  <li key={j}>{p}</li>
                ))}
              </ul>
              {s.commits && s.commits.length > 0 && (
                <div className="digest-commits">
                  {s.commits.map((c) => {
                    const oid = full(c);
                    return oid ? (
                      <button key={c} className="link mono" title="Show it in the log" onClick={() => onJump(oid, c)}>
                        {c}
                      </button>
                    ) : (
                      <span key={c} className="mono muted">
                        {c}
                      </span>
                    );
                  })}
                </div>
              )}
            </div>
          ))}
          {digest.attention && digest.attention.length > 0 && (
            <div className="digest-attention">
              <h4>⚠ Worth your attention</h4>
              <ul>
                {digest.attention.map((a, i) => (
                  <li key={i}>{a}</li>
                ))}
              </ul>
            </div>
          )}
        </div>
      )}
    </div>
  );
}
