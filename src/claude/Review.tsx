import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import type { ClaudeStatus, Repo, ReviewState } from "../types";
import { claudeMeta } from "./meta";

const SEVERITY = { high: "High", medium: "Medium", low: "Low" } as const;

/**
 * In the finalize dialog: Claude's review of what the finalize would land, asked for by a
 * click (a minute or two) and cached per trunk tip and branch tip. Advice, not a gate.
 */
export default function Review({ repo, branch, claude }: { repo: Repo; branch: string; claude: ClaudeStatus }) {
  const [state, setState] = useState<ReviewState | null>(null);
  const [running, setRunning] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [handedOff, setHandedOff] = useState<string | null>(null);

  useEffect(() => {
    setState(null);
    setError(null);
    let cancelled = false;
    invoke<ReviewState>("claude_review", { id: repo.id, path: repo.path, name: repo.name, branch, run: false })
      .then((s) => !cancelled && setState(s))
      .catch((e) => !cancelled && setError(String(e)));
    return () => {
      cancelled = true;
    };
  }, [repo.id, repo.path, repo.name, branch]);

  const run = () => {
    setRunning(true);
    setError(null);
    invoke<ReviewState>("claude_review", { id: repo.id, path: repo.path, name: repo.name, branch, run: true })
      .then(setState)
      .catch((e) => setError(String(e)))
      .finally(() => setRunning(false));
  };

  const handOff = () => {
    if (!state?.handoff) return;
    invoke("claude_hand_off", { dir: state.workdir, prompt: state.handoff })
      .then(() => setHandedOff(`Claude Code opened in ${state.workdir}.`))
      .catch((e) => setError(String(e)));
  };

  const review = state?.review;
  return (
    <section className="op-review" aria-busy={running}>
      <header>
        <strong>Review by Claude</strong>
        {review && <span className="muted"> · {claudeMeta(review)}</span>}
      </header>
      {!review && (
        <div className="op-review-ask">
          <button className="apply secondary" disabled={running || !claude.loggedIn || !state} onClick={run}>
            {running ? "Claude is reviewing… (a minute or two)" : "Review with Claude"}
          </button>
          <span className="muted">
            {claude.loggedIn
              ? `Claude Code reads what lands on ${state?.trunk ?? "the trunk"}: the commits and the diff from the merge-base. Read only; nothing runs.`
              : "Sign in to Claude Code first: click Claude in the status bar."}
          </span>
        </div>
      )}
      {review && (
        <>
          <p>{review.value.summary}</p>
          {review.value.risks.length > 0 ? (
            <ul className="risks">
              {review.value.risks.map((r, i) => (
                <li key={i} className={`risk ${r.severity}`}>
                  <span className="severity">{SEVERITY[r.severity] ?? r.severity}</span>
                  <div>
                    <strong>{r.title}</strong>
                    {r.file && (
                      <span className="mono muted">
                        {" "}
                        {r.file}
                        {r.line ? `:${r.line}` : ""}
                      </span>
                    )}
                    <div>{r.detail}</div>
                  </div>
                </li>
              ))}
            </ul>
          ) : (
            <p className="muted">No risks listed.</p>
          )}
          {state?.handoff && (
            <button className="apply secondary" onClick={handOff} title={state.handoff}>
              Hand the risks to Claude…
            </button>
          )}
          {handedOff && <span className="muted"> {handedOff}</span>}
        </>
      )}
      {error && <p className="op-error">{error}</p>}
    </section>
  );
}
