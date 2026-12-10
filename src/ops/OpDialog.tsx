import { useContext, useEffect, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import type { ClaudeStatus, Identity, LogSource, OpLink, OpPlan, OpRequest, OpResult, OpStepEvent, Refs, Repo } from "../types";
import { loadFavorites, pickTargets } from "../branches";
import Review from "../claude/Review";
import { CiLogContext, ciMark, open } from "../github";

// The operation dialog: what an operation will do and the exact git commands it runs, before
// anything runs (invariant 4). The plan comes from Rust; Run executes exactly that plan, step
// by step, and the result offers the follow-up (finalize offers to delete the branch).

type Props = {
  repo: Repo;
  request: OpRequest;
  onClose: () => void;
  /** Plan another operation in this dialog (a follow-up, or a cleanup choice changed). */
  onRequest: (request: OpRequest) => void;
  /** Claude Code, when installed: the finalize review and the hand-off. */
  claude: ClaudeStatus | null;
  /** The repo's branches and who you are: the branches a cherry-pick can go onto, in the tree's order. */
  refs: Refs | null;
  me: Identity | null;
};

type StepState = { state: OpStepEvent["state"]; output: string; ms: number | null };

const MARK: Record<OpStepEvent["state"], string> = { running: "…", ok: "✓", failed: "✗" };

function CreateForm({ request, onChange }: { request: Extract<OpRequest, { kind: "create" }>; onChange: (r: OpRequest) => void }) {
  const input = useRef<HTMLInputElement>(null);
  useEffect(() => input.current?.focus(), []);
  return (
    <div className="op-form">
      <label>
        {request.tag ? "Tag name" : "Branch name"}
        <input
          ref={input}
          value={request.name}
          spellCheck={false}
          placeholder={request.tag ? "v1.4.0" : "feature/short-name"}
          onChange={(e) => onChange({ ...request, name: e.target.value })}
        />
      </label>
      <label className="op-check">
        <input type="checkbox" checked={request.push} onChange={(e) => onChange({ ...request, push: e.target.checked })} />
        Push it to origin
      </label>
    </div>
  );
}

type PickFormProps = {
  repo: Repo;
  request: Extract<OpRequest, { kind: "cherryPick" }>;
  refs: Refs | null;
  me: Identity | null;
  onChange: (r: OpRequest) => void;
};

/** Where a cherry-pick goes: a local branch other than the trunks; one checked out is shown, not offered. */
function PickForm({ repo, request, refs, me, onChange }: PickFormProps) {
  const targets = useMemo(() => pickTargets(refs?.refs ?? [], loadFavorites(repo.id), me), [refs, me, repo.id]);
  // Asked for before the repo's branches were read: take the first one offered once they are.
  const first = targets.find((t) => !t.disabled)?.name;
  useEffect(() => {
    if (request.onto === "" && first) onChange({ ...request, onto: first });
  }, [request.onto, first]); // eslint-disable-line react-hooks/exhaustive-deps
  return (
    <div className="op-form">
      <label>
        Onto the branch
        <select className="op-select" value={request.onto} onChange={(e) => onChange({ ...request, onto: e.target.value })}>
          {(request.onto === "" || !targets.some((t) => t.name === request.onto)) && <option value={request.onto}>{request.onto || "Choose a branch"}</option>}
          {targets.map((t) => (
            <option key={t.name} value={t.name} disabled={!!t.disabled}>
              {t.disabled ? `${t.name} (${t.disabled})` : t.name}
            </option>
          ))}
        </select>
      </label>
      <label className="op-check">
        <input type="checkbox" checked={request.push} onChange={(e) => onChange({ ...request, push: e.target.checked })} />
        Push it to origin
      </label>
    </div>
  );
}

/**
 * The pages a plan points at: a check's own page (a pipeline), the commit on GitHub. A check
 * whose log refrail can read also has "Show log", which opens its tab and closes the dialog.
 */
function Links({ links, onClose }: { links: OpLink[]; onClose: () => void }) {
  const actions = useContext(CiLogContext);
  const [readable, setReadable] = useState<Set<string>>(new Set());
  useEffect(() => {
    const checks = links.filter((l) => l.log).map((l) => l.log!.check);
    if (checks.length === 0) return;
    invoke<LogSource[]>("ci_log_sources", { checks })
      .then((sources) => setReadable(new Set(checks.filter((_, i) => sources[i]?.kind).map((c) => c.name))))
      .catch(() => {});
  }, [links]);
  if (links.length === 0) return null;
  return (
    <div className="op-links">
      {links.map((l) => (
        <span key={l.url} className="op-link-group">
          <button className="link op-link" title={`${l.ci ? `${l.label}: ${ciMark(l.ci).word}\n` : ""}${l.url}`} onClick={() => open(l.url)}>
            {l.ci && (
              <span className={`op-link-ci ${l.ci}`} aria-label={`CI ${ciMark(l.ci).word}`}>
                {ciMark(l.ci).icon}
              </span>
            )}
            {l.label} ↗
          </button>
          {l.log && actions && readable.has(l.log.check.name) && (
            <button
              className="link op-link op-link-log"
              title={`Read ${l.label}'s log in refrail`}
              onClick={() => {
                actions.openLog(l.log!);
                onClose();
              }}
            >
              Show log
            </button>
          )}
        </span>
      ))}
    </div>
  );
}

/**
 * What Finalize offers for a branch behind the trunk. Every commit yours: rebase it and push.
 * Anyone else's: that is disabled (only they can rebase their commits as their own), and the
 * danger zone, drawn as GitHub's, rebases it as its authors once they agreed.
 */
function RebaseOffer({ offer, onRequest }: { offer: NonNullable<OpPlan["rebase"]>; onRequest: (r: OpRequest) => void }) {
  const mine = offer.others === null;
  const request = (asAuthors: boolean): OpRequest => ({ kind: "rebaseOrigin", branch: offer.branch, asAuthors });
  return (
    <>
      <div className="op-rebase">
        <button
          className="apply"
          disabled={!mine}
          title={mine ? `Rebase ${offer.branch} onto origin/${offer.trunk} and force-push it with a lease` : undefined}
          onClick={() => onRequest(request(false))}
        >
          Rebase onto {offer.trunk} and push…
        </button>
        <span className="op-rebase-why">
          {mine ? "Every commit on it is yours." : `It has ${offer.others}: only they can rebase their commits as their own.`}
        </span>
      </div>
      {!mine && (
        <section className="danger-zone" aria-label="Danger zone">
          <header className="danger-zone-title">Danger zone</header>
          <div className="danger-zone-box">
            <div className="danger-zone-row">
              <div className="danger-zone-text">
                <strong>Rebase as its authors</strong>
                <p>
                  Rebases {offer.branch} onto origin/{offer.trunk} with each commit committed by its own author, keeps the old tip on
                  origin as a backup branch and force-pushes it. Only once its authors agreed.
                </p>
              </div>
              <button className="danger-zone-button" onClick={() => onRequest(request(true))}>
                Rebase as its authors…
              </button>
            </div>
          </div>
        </section>
      )}
    </>
  );
}

export default function OpDialog({ repo, request, onClose, onRequest, claude, refs, me }: Props) {
  const [handedOff, setHandedOff] = useState<string | null>(null);
  const handOff = (dir: string, prompt: string) =>
    invoke("claude_hand_off", { dir, prompt })
      .then(() => setHandedOff(`Claude Code opened in ${dir}.`))
      .catch((e) => setHandedOff(String(e)));
  const [plan, setPlan] = useState<OpPlan | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [steps, setSteps] = useState<StepState[]>([]);
  const [running, setRunning] = useState(false);
  const [result, setResult] = useState<OpResult | null>(null);
  const [copied, setCopied] = useState(false);
  // The phrase a dangerous plan asks for, typed (never pasted).
  const [typed, setTyped] = useState("");
  // A new plan is on its way: the one shown may not match the request any more.
  const [planning, setPlanning] = useState(true);
  const planRef = useRef<OpPlan | null>(null);
  planRef.current = plan;

  // Plan whenever the request changes; typing a name waits for a pause.
  const requestJson = JSON.stringify(request);
  const plannedKind = useRef<OpRequest["kind"] | null>(null);
  useEffect(() => {
    let cancelled = false;
    // Another operation (a follow-up): the shown plan says nothing about it. Editing the same
    // one (a name typed, a branch unticked) keeps it on screen until the new plan arrives.
    if (plannedKind.current !== request.kind) setPlan(null);
    plannedKind.current = request.kind;
    setError(null);
    setResult(null);
    setSteps([]);
    setCopied(false);
    setTyped("");
    setPlanning(true);
    const timer = setTimeout(
      () => {
        invoke<OpPlan>("op_plan", { name: repo.name, path: repo.path, request })
          .then((p) => {
            if (cancelled) return;
            setPlan(p);
            setPlanning(false);
          })
          .catch((e) => {
            if (cancelled) return;
            setError(String(e));
            setPlan(null);
            setPlanning(false);
          });
      },
      request.kind === "create" ? 200 : 0,
    );
    return () => {
      cancelled = true;
      clearTimeout(timer);
    };
  }, [repo.path, requestJson]); // eslint-disable-line react-hooks/exhaustive-deps

  useEffect(() => {
    const unlisten = listen<OpStepEvent>("op-step", (event) => {
      const e = event.payload;
      if (e.plan !== planRef.current?.id) return;
      setSteps((prev) => {
        const next = [...prev];
        next[e.index] = { state: e.state, output: e.output, ms: e.ms };
        return next;
      });
    });
    return () => {
      unlisten.then((stop) => stop());
    };
  }, []);

  useEffect(() => {
    const escape = (e: KeyboardEvent) => {
      if (e.key === "Escape" && !running) onClose();
    };
    document.addEventListener("keydown", escape);
    return () => document.removeEventListener("keydown", escape);
  }, [running, onClose]);

  const run = () => {
    if (!plan) return;
    setRunning(true);
    setSteps([]);
    invoke<OpResult>("op_run", { id: repo.id, path: repo.path, plan: plan.id, typed: plan.confirm ? typed : null })
      .then(setResult)
      .catch((e) => setResult({ ok: false, message: String(e), followUp: null }))
      .finally(() => setRunning(false));
  };

  const toggleChoice = (full: string) => {
    if (!plan) return;
    const selected = plan.choices.filter((c) => (c.full === full ? !c.checked : c.checked)).map((c) => c.full);
    onRequest({ kind: "cleanup", selected });
  };

  const copy = (text: string) => {
    navigator.clipboard.writeText(text).then(() => setCopied(true));
  };

  const ran = result !== null;
  const confirmed = !plan?.confirm || typed === plan.confirm;
  const canRun = !!plan && !planning && !plan.blocked && plan.steps.length > 0 && !running && !ran && confirmed;
  const refuse = (e: { preventDefault: () => void }) => e.preventDefault();

  return (
    <div className="modal-backdrop" onMouseDown={() => !running && onClose()}>
      <div
        className="modal op-dialog"
        onMouseDown={(e) => e.stopPropagation()}
        role="dialog"
        aria-label={plan?.title}
        aria-busy={planning || running}
      >
        <header className="op-title">{plan?.title ?? "Planning…"}</header>
        <div className="op-body">
          {request.kind === "create" && !ran && <CreateForm request={request} onChange={onRequest} />}
          {request.kind === "cherryPick" && !ran && <PickForm repo={repo} request={request} refs={refs} me={me} onChange={onRequest} />}
          {error && <p className="op-error">{error}</p>}
          {plan && (
            <>
              {plan.facts.length > 0 && (
                <ul className="op-facts">
                  {plan.facts.map((f, i) => (
                    <li key={i}>{f}</li>
                  ))}
                </ul>
              )}
              {plan.choices.length > 0 && (
                <ul className="op-choices">
                  {plan.choices.map((c) => (
                    <li key={c.full} className={c.disabled ? "disabled" : undefined} title={c.disabled ?? c.full}>
                      <label>
                        <input
                          type="checkbox"
                          checked={c.checked}
                          disabled={!!c.disabled || running || ran}
                          onChange={() => toggleChoice(c.full)}
                        />
                        <span className="op-choice-name">{c.label}</span>
                        <span className="op-choice-detail">{c.disabled ?? c.detail}</span>
                      </label>
                    </li>
                  ))}
                </ul>
              )}
              {plan.warnings.map((w, i) => (
                <p key={i} className="op-warning">
                  {w}
                </p>
              ))}
              {!plan.blocked && <Links links={plan.links} onClose={onClose} />}
              {plan.blocked && (
                <div className="op-blocked">
                  <p>{plan.blocked.reason}</p>
                  <Links links={plan.links} onClose={onClose} />
                  {plan.blocked.message && (
                    <>
                      <pre className="op-message">{plan.blocked.message}</pre>
                      <button className="apply" onClick={() => copy(plan.blocked!.message!)}>
                        {copied
                          ? "Copied"
                          : plan.blocked.handoff
                            ? "Copy a hand-off prompt for Claude"
                            : "Copy the message for the author"}
                      </button>
                      {plan.blocked.handoff && plan.blocked.workdir && claude?.installed && (
                        <button
                          className="apply secondary"
                          title={`Opens Claude Code in a terminal window in ${plan.blocked.workdir}, starting on this prompt`}
                          onClick={() => handOff(plan.blocked!.workdir!, plan.blocked!.message!)}
                        >
                          Open Claude Code there
                        </button>
                      )}
                      {handedOff && <span className="muted"> {handedOff}</span>}
                    </>
                  )}
                </div>
              )}
              {plan.blocked && plan.rebase && !ran && !planning && <RebaseOffer offer={plan.rebase} onRequest={onRequest} />}
              {request.kind === "finalize" && claude?.installed && !ran && (!plan.blocked || plan.followUp?.request.kind === "finalize") && (
                <Review repo={repo} branch={request.branch} claude={claude} />
              )}
              {plan.steps.length > 0 && (
                <>
                  <div className="op-steps-head">{ran || running ? "Steps" : "It will run, in order:"}</div>
                  <ol className="op-steps">
                    {plan.steps.map((s, i) => {
                      const st = steps[i];
                      return (
                        <li key={i} className={`op-step ${st?.state ?? "pending"}${s.check ? " check" : ""}`}>
                          <span className="op-step-mark">{st ? MARK[st.state] : s.check ? "?" : "$"}</span>
                          <div className="op-step-body">
                            <div className="op-step-label">
                              {s.label}
                              {st?.ms != null && <span className="op-step-ms"> {st.ms} ms</span>}
                            </div>
                            <code className="op-command">{s.command}</code>
                            {st?.output && <pre className="op-output">{st.output}</pre>}
                          </div>
                        </li>
                      );
                    })}
                  </ol>
                </>
              )}
            </>
          )}
          {result && <p className={result.ok ? "op-result ok" : "op-result failed"}>{result.message}</p>}
          {result?.ok && plan?.note && (
            <div className="op-note">
              <pre className="op-message">{plan.note}</pre>
              <button className="apply" onClick={() => copy(plan.note!)}>
                {copied ? "Copied" : "Copy the note for the authors"}
              </button>
            </div>
          )}
        </div>
        {plan?.confirm && !plan.blocked && !ran && (
          <div className="op-confirm">
            <label>
              <span>
                To confirm, type <code className="op-confirm-phrase">{plan.confirm}</code>. Pasting is off: type it.
              </span>
              <input
                value={typed}
                spellCheck={false}
                autoComplete="off"
                aria-label={`Type ${plan.confirm} to confirm`}
                disabled={running || planning}
                onChange={(e) => setTyped(e.target.value)}
                onPaste={refuse}
                onDrop={refuse}
              />
            </label>
          </div>
        )}
        <footer className="op-buttons">
          {!ran && !planning && plan?.blocked && plan.followUp && (
            <button className="apply secondary" onClick={() => onRequest(plan.followUp!.request)}>
              {plan.followUp.label}…
            </button>
          )}
          {result?.ok && result.followUp && (
            <button className="apply secondary" onClick={() => onRequest(result.followUp!.request)}>
              {result.followUp.label}…
            </button>
          )}
          <span className="toolbar-gap" />
          <button className="apply secondary" disabled={running} onClick={onClose}>
            {ran ? "Close" : "Cancel"}
          </button>
          {!ran && (
            <button className={plan?.destructive ? "apply danger" : "apply"} disabled={!canRun} onClick={run}>
              {running ? "Running…" : (plan?.verb ?? "Run")}
            </button>
          )}
        </footer>
      </div>
    </div>
  );
}
