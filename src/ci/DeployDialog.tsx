import { useEffect, useMemo, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { since } from "../log/EnvLabels";
import type { CiInfo, CiOutcome, Deploy, DeployLine, DeployMove, DeployPlan, DeployVariable, Refs, Repo, RepoCi } from "../types";

// Deploying a commit (phase 56): Woodpecker's deploy fields made safe. The target is a list with
// the usual one first, the variables are the choices the deploy pipelines test, the build is the
// commit's newest passed one, and the dialog says how far the target moves. Nothing is sent
// before the click on the button that names the commit and the target (invariant 5).

/** A deploy asked for from the Log or the CI tab. */
export type DeployAsk = { seq: number; commit: string; target: string | null };

const short = (oid: string) => oid.slice(0, 8);

function MoveText({ target, at, move }: { target: string; at: { commit: string; when: number; number: number } | null; move: DeployMove | null }) {
  if (!at) return <>No successful deployment to {target} was found among its recent deployments.</>;
  const where = (
    <>
      {target} is at <code>{short(at.commit)}</code> (deployed {since(at.when)}, pipeline {at.number})
    </>
  );
  if (!move) return <>{where}; reading what this moves…</>;
  const n = (k: number) => (k === 1 ? "1 commit" : `${k} commits`);
  switch (move.kind) {
    case "same":
      return <>{where}: this is the same commit, so it deploys it again.</>;
    case "forward":
      return (
        <>
          {where}; this moves it {n(move.ahead)} forward.
        </>
      );
    case "back":
      return (
        <>
          {where}; this moves it back {n(move.behind)}: a rollback.
        </>
      );
    case "diverged":
      return (
        <>
          {where}; this moves it to another line: {n(move.ahead)} not on {target}, {n(move.behind)} on {target} dropped.
        </>
      );
    default:
      return (
        <>
          {where}, a commit not in this repo{move.fetched ? " even after a fetch" : ""}: what this moves is not known.
        </>
      );
  }
}

function Lines({ title, lines, total }: { title: string; lines: DeployLine[]; total: number }) {
  if (!lines.length) return null;
  return (
    <details className="deploy-lines">
      <summary>
        {title} ({total})
      </summary>
      <ul>
        {lines.map((l) => (
          <li key={l.oid}>
            <code>{short(l.oid)}</code> {l.subject} <span className="muted">· {l.author}</span>
          </li>
        ))}
        {total > lines.length && <li className="muted">and {total - lines.length} more</li>}
      </ul>
    </details>
  );
}

export default function DeployDialog({
  repo,
  refs,
  ask,
  onDone,
  onRunBuild,
  onClose,
}: {
  repo: Repo;
  refs: Refs | null;
  ask: DeployAsk;
  /** Sent: the pipeline it started, if any, and the server's words. */
  onDone: (started: { host: string; repo: number; number: number } | null, message: string) => void;
  /** Run build… for a commit with no passed build, on this branch. */
  onRunBuild: (branch: string) => void;
  onClose: () => void;
}) {
  const [ci, setCi] = useState<RepoCi | null>(null);
  const [plan, setPlan] = useState<DeployPlan | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [target, setTarget] = useState<string>("");
  const [choices, setChoices] = useState<Record<string, string>>({});
  const [free, setFree] = useState<DeployVariable[]>([{ name: "", value: "" }]);
  const [task, setTask] = useState("");
  const [more, setMore] = useState(false);
  const [move, setMove] = useState<DeployMove | null>(null);
  const [moveError, setMoveError] = useState<string | null>(null);
  const [request, setRequest] = useState<string | null>(null);
  const [requestError, setRequestError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [sendError, setSendError] = useState<string | null>(null);

  // The repo's CI, then what the dialog shows: both reads only.
  useEffect(() => {
    let cancelled = false;
    invoke<CiInfo>("ci_info", { id: repo.id, path: repo.path })
      .then((info) => {
        if (cancelled) return;
        if (!info.ci) throw new Error("This repo has no Woodpecker set: see CI settings in its rail menu.");
        if (!info.token) throw new Error(`refrail has no token for ${info.ci.host}: add one in the CI tab.`);
        setCi(info.ci);
        return invoke<DeployPlan>("deploy_plan", { id: repo.id, path: repo.path, ci: info.ci, commit: ask.commit }).then((p) => {
          if (cancelled) return;
          setPlan(p);
          const shown = p.targets.filter((t) => !t.hidden);
          const first = ask.target ?? shown.find((t) => t.default)?.name ?? shown[0]?.name ?? "";
          setTarget(first);
        });
      })
      .catch((e) => !cancelled && setError(e instanceof Error ? e.message : String(e)));
    return () => {
      cancelled = true;
    };
  }, [repo.id, repo.path, ask.commit, ask.target]);

  // Each target starts from the values last deployed to it.
  useEffect(() => {
    if (!plan || !target) return;
    const kept = plan.remembered[target] ?? [];
    const chosen: Record<string, string> = {};
    for (const c of plan.variables) chosen[c.name] = kept.find((v) => v.name === c.name)?.value ?? "";
    setChoices(chosen);
    const rest = kept.filter((v) => !plan.variables.some((c) => c.name === v.name));
    setFree([...rest, { name: "", value: "" }]);
  }, [plan, target]);

  const at = useMemo(() => plan?.environments.deployed.find((d) => d.target === target) ?? null, [plan, target]);
  const running = plan?.environments.running.find((d) => d.target === target) ?? null;
  const usual = plan?.targets.find((t) => t.default)?.name ?? null;

  // What the deploy moves: git, here (fetching origin once if the target's commit is missing).
  useEffect(() => {
    setMove(null);
    setMoveError(null);
    if (!at) return;
    let cancelled = false;
    invoke<DeployMove>("deploy_move", { name: repo.name, path: repo.path, from: at.commit, to: ask.commit })
      .then((m) => !cancelled && setMove(m))
      .catch((e) => !cancelled && setMoveError(String(e)));
    return () => {
      cancelled = true;
    };
  }, [at, ask.commit, repo.name, repo.path]);

  const variables: DeployVariable[] = useMemo(
    () => [
      ...Object.entries(choices)
        .filter(([, v]) => v !== "")
        .map(([name, value]) => ({ name, value })),
      ...free.filter((v) => v.name.trim() !== "").map((v) => ({ name: v.name.trim(), value: v.value })),
    ],
    [choices, free],
  );
  const deploy: Deploy | null = plan?.build && target ? { build: plan.build.number, commit: ask.commit, target, variables, task: task.trim() } : null;
  const deployKey = JSON.stringify(deploy);

  // The exact request, as the core will send it.
  useEffect(() => {
    if (!ci || !deploy) {
      setRequest(null);
      return;
    }
    let cancelled = false;
    invoke<string>("deploy_request", { ci, deploy })
      .then((r) => {
        if (cancelled) return;
        setRequest(r);
        setRequestError(null);
      })
      .catch((e) => {
        if (cancelled) return;
        setRequest(null);
        setRequestError(String(e));
      });
    return () => {
      cancelled = true;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [ci, deployKey]);

  const setFreeVar = (i: number, part: "name" | "value", text: string) =>
    setFree((vs) => {
      const out = vs.map((v, j) => (j === i ? { ...v, [part]: text } : v));
      return out[out.length - 1].name.trim() !== "" ? [...out, { name: "", value: "" }] : out;
    });

  /** A branch on origin whose tip is the commit, else the trunk: where Run build… points. */
  const buildBranch = useMemo(() => {
    const remotes = (refs?.refs ?? []).filter((r) => r.kind === "remote" && r.name.startsWith("origin/") && r.name !== "origin/HEAD");
    return (remotes.find((r) => r.oid === ask.commit) ?? remotes.find((r) => ["dev", "main", "master"].includes(r.name.slice(7))))?.name.slice(7) ?? "";
  }, [refs, ask.commit]);

  const send = () => {
    if (!ci || !deploy || !request) return;
    setBusy(true);
    setSendError(null);
    invoke<CiOutcome>("ci_deploy", { id: repo.id, name: repo.name, ci, deploy })
      .then((o) => onDone(o.number !== null ? { host: ci.host, repo: ci.repo, number: o.number } : null, o.message))
      .catch((e) => setSendError(String(e)))
      .finally(() => setBusy(false));
  };

  const shown = plan?.targets.filter((t) => !t.hidden || t.name === target) ?? [];
  const usualFirst = shown.filter((t) => t.default);
  const others = shown.filter((t) => !t.default);
  const blocked = !plan?.allowDeploy || !plan?.build;
  // The button names the commit and the target even while it cannot be clicked.
  const title = target ? `Deploy ${short(ask.commit)} to ${target}` : "Deploy";
  return (
    <div className="modal-backdrop" onMouseDown={() => !busy && onClose()}>
      <div className="modal op-dialog ci-deploy" role="dialog" aria-label={title} aria-busy={busy} onMouseDown={(e) => e.stopPropagation()}>
        <header className="op-title">{title}</header>
        <div className="op-body">
          {error ? (
            <p className="op-error">{error}</p>
          ) : !plan || !ci ? (
            <p className="muted">Reading the repo's deploy pipelines, its deployments and the commit's build…</p>
          ) : (
            <>
              <dl className="ci-facts">
                <dt>Repo</dt>
                <dd>
                  {repo.name} · {ci.name ?? `repo ${ci.repo}`} at {ci.host}
                </dd>
                <dt>Commit</dt>
                <dd>
                  <code>{short(ask.commit)}</code> {plan.subject}
                </dd>
                <dt>Build</dt>
                <dd>
                  {plan.build ? (
                    <>
                      pipeline {plan.build.number}, {plan.build.event} on {plan.build.branch || plan.build.reference}, passed
                      <span className="muted"> · the deployment runs it again with the target</span>
                    </>
                  ) : (
                    <span className="deploy-nobuild">
                      <span className="op-error">No passed build of {short(ask.commit)}: its image does not exist.</span>
                      {buildBranch && (
                        <button className="link" onClick={() => onRunBuild(buildBranch)}>
                          Run build on {buildBranch}…
                        </button>
                      )}
                    </span>
                  )}
                </dd>
              </dl>
              <label className="ci-field">
                <span>Target</span>
                <select value={target} onChange={(e) => setTarget(e.target.value)}>
                  {usualFirst.map((t) => (
                    <option key={t.name} value={t.name}>
                      {t.name} (usual)
                    </option>
                  ))}
                  {others.length > 0 && (
                    <optgroup label="Other targets">
                      {others.map((t) => (
                        <option key={t.name} value={t.name}>
                          {t.name}
                          {!t.inPipelines && t.inHistory ? " (deployed before, not in the pipelines)" : ""}
                          {!t.inPipelines && !t.inHistory && t.added ? " (your own)" : ""}
                        </option>
                      ))}
                    </optgroup>
                  )}
                </select>
              </label>
              {target && (
                <div className="deploy-move">
                  <p>{moveError ? <span className="op-error">{moveError}</span> : <MoveText target={target} at={at} move={move} />}</p>
                  {move && (
                    <>
                      <Lines title={`Commits this brings to ${target}`} lines={move.adds} total={move.ahead} />
                      <Lines title={`Commits ${target} has that this drops`} lines={move.drops} total={move.behind} />
                    </>
                  )}
                </div>
              )}
              {target && usual && target !== usual && <p className="op-warning">Not your usual target ({usual}).</p>}
              {running && (
                <p className="op-warning">
                  A deployment to {target} is running (pipeline {running.number}).
                </p>
              )}
              {!plan.allowDeploy && <p className="op-error">Woodpecker does not allow deployments for this repo (its settings there): the server would refuse.</p>}
              <div className="ci-field">
                <span>Pipeline variables</span>
                {plan.variables.map((c) => (
                  <div key={c.name} className="ci-var-row">
                    <code className="deploy-var-name">{c.name}</code>
                    <select value={choices[c.name] ?? ""} onChange={(e) => setChoices((cs) => ({ ...cs, [c.name]: e.target.value }))}>
                      <option value="">(not set)</option>
                      {c.values.map((v) => (
                        <option key={v} value={v}>
                          {v}
                        </option>
                      ))}
                    </select>
                  </div>
                ))}
                {plan.variables.map((c) => (
                  <p key={c.name} className="muted">
                    {c.name}: the values {c.files.join(" and ")} {c.files.length === 1 ? "tests" : "test"}.
                  </p>
                ))}
                {free.map((v, i) => (
                  <div key={i} className="ci-var-row">
                    <input placeholder="Variable name" value={v.name} spellCheck={false} onChange={(e) => setFreeVar(i, "name", e.target.value)} />
                    <input placeholder="Variable value" value={v.value} spellCheck={false} onChange={(e) => setFreeVar(i, "value", e.target.value)} />
                  </div>
                ))}
              </div>
              {more ? (
                <label className="ci-field">
                  <span>Deployment task</span>
                  <input value={task} spellCheck={false} placeholder="empty: none" onChange={(e) => setTask(e.target.value)} />
                </label>
              ) : (
                <button className="link deploy-more" onClick={() => setMore(true)}>
                  More: deployment task…
                </button>
              )}
              {!blocked && (
                <div className="ci-request">
                  <div className="muted">refrail sends, with your token for {ci.host}:</div>
                  <pre>{request ?? "…"}</pre>
                </div>
              )}
              {requestError && <p className="op-error">{requestError}</p>}
              {sendError && <p className="op-error">{sendError}</p>}
            </>
          )}
        </div>
        <footer className="op-buttons">
          <span className="toolbar-gap" />
          <button className="apply secondary" disabled={busy} onClick={onClose}>
            Close
          </button>
          <button className="apply" disabled={busy || blocked || !request || !!requestError} onClick={send}>
            {busy ? "Sending…" : title}
          </button>
        </footer>
      </div>
    </div>
  );
}
