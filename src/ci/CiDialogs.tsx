import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import type { CiAction, CiInfo, CiOutcome, CiPreview, CiRun, DeployLabels, DeploySettings, Repo, RepoCi } from "../types";

// The CI tab's dialogs: an action's confirmation (invariant 5: the repo, the commit and the
// exact request, and nothing sent before the click), Run build's branch and variables, and the
// repo's CI setting.

/** Confirms an action: shows what it acts on and the request, then sends it on the click. */
export function CiConfirm({
  repo,
  ci,
  action,
  run,
  onDone,
  onClose,
}: {
  repo: Repo;
  ci: RepoCi;
  action: CiAction;
  /** The pipeline acted on; null for a new build or a cron job. */
  run: CiRun | null;
  onDone: (message: string, number: number | null) => void;
  onClose: () => void;
}) {
  const [preview, setPreview] = useState<CiPreview | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    invoke<CiPreview>("ci_preview", { path: repo.path, ci, action })
      .then(setPreview)
      .catch((e) => setError(String(e)));
  }, [repo.path, ci, action]);

  const send = () => {
    setBusy(true);
    setError(null);
    invoke<CiOutcome>("ci_act", { name: repo.name, ci, action })
      .then((o) => onDone(o.message, o.number))
      .catch((e) => setError(String(e)))
      .finally(() => setBusy(false));
  };

  const warn = action.kind === "cancel" || action.kind === "decline";
  const redeploy = run?.event === "deployment" && action.kind === "restart";
  return (
    <div className="modal-backdrop" onMouseDown={() => !busy && onClose()}>
      <div className="modal op-dialog ci-confirm" role="dialog" aria-label={preview?.title ?? "CI action"} aria-busy={busy} onMouseDown={(e) => e.stopPropagation()}>
        <header className="op-title">{preview?.title ?? "…"}</header>
        <div className="op-body">
          <dl className="ci-facts">
            <dt>Repo</dt>
            <dd>
              {repo.name} · {ci.name ?? `repo ${ci.repo}`} at {ci.host}
            </dd>
            {run && (
              <>
                <dt>Pipeline</dt>
                <dd>
                  {run.number}, {run.event === "deployment" ? `deploy to ${run.deployTo}` : run.event} on {run.branch || run.reference}
                </dd>
                <dt>Commit</dt>
                <dd>
                  <code>{run.commit.slice(0, 8)}</code> {run.subject}
                </dd>
              </>
            )}
            {action.kind === "run" && (
              <>
                <dt>Branch</dt>
                <dd>{action.branch}</dd>
                <dt>Commit</dt>
                <dd>
                  {preview?.commit ? (
                    <>
                      <code>{preview.commit.slice(0, 8)}</code> {preview.commitSubject}{" "}
                      <span className="muted">(origin/{action.branch} here)</span>
                    </>
                  ) : (
                    <span className="muted">not known here</span>
                  )}
                </dd>
                {action.variables.length > 0 && (
                  <>
                    <dt>Variables</dt>
                    <dd className="ci-vars">{action.variables.map((v) => `${v.name}=${v.value}`).join("  ")}</dd>
                  </>
                )}
              </>
            )}
            {action.kind === "runCron" && (
              <>
                <dt>Cron job</dt>
                <dd>{action.name}</dd>
              </>
            )}
          </dl>
          {redeploy && <p className="op-warning">This pipeline is a deployment to {run?.deployTo}: restarting it deploys this commit there again.</p>}
          {preview?.notes.map((n, i) => (
            <p key={i} className="muted">
              {n}
            </p>
          ))}
          <div className="ci-request">
            <div className="muted">refrail sends, with your token for {ci.host}:</div>
            <pre>
              {preview?.request ?? "…"}
              {preview?.body ? `\n${preview.body}` : ""}
            </pre>
          </div>
          {error && <p className="op-error">{error}</p>}
        </div>
        <footer className="op-buttons">
          <span className="toolbar-gap" />
          <button className="apply secondary" disabled={busy} onClick={onClose}>
            Close
          </button>
          <button className={warn ? "apply danger" : "apply"} disabled={busy || !preview} onClick={send}>
            {busy ? "Sending…" : (preview?.verb ?? "…")}
          </button>
        </footer>
      </div>
    </div>
  );
}

/** Run build: a branch on origin and variables; Next confirms it. */
export function RunBuild({
  branches,
  initial,
  onNext,
  onClose,
}: {
  branches: string[];
  initial: string;
  onNext: (action: CiAction) => void;
  onClose: () => void;
}) {
  const [branch, setBranch] = useState(initial);
  const [vars, setVars] = useState<{ name: string; value: string }[]>([{ name: "", value: "" }]);
  const filled = vars.filter((v) => v.name.trim() !== "");
  const badName = filled.find((v) => !/^[A-Za-z_][A-Za-z0-9_]*$/.test(v.name.trim()));
  const ok = branch.trim() !== "" && !badName;
  const next = () => ok && onNext({ kind: "run", branch: branch.trim(), variables: filled.map((v) => ({ name: v.name.trim(), value: v.value })) });
  const setVar = (i: number, part: "name" | "value", text: string) =>
    setVars((vs) => {
      const out = vs.map((v, j) => (j === i ? { ...v, [part]: text } : v));
      return out[out.length - 1].name.trim() !== "" ? [...out, { name: "", value: "" }] : out;
    });
  return (
    <div className="modal-backdrop" onMouseDown={onClose}>
      <div className="modal op-dialog ci-build" role="dialog" aria-label="Run build" onMouseDown={(e) => e.stopPropagation()}>
        <header className="op-title">Run a build</header>
        <div className="op-body">
          <label className="ci-field">
            <span>Branch on origin</span>
            <input list="ci-build-branches" value={branch} spellCheck={false} autoFocus onChange={(e) => setBranch(e.target.value)} onKeyDown={(e) => e.key === "Enter" && next()} />
            <datalist id="ci-build-branches">
              {branches.map((b) => (
                <option key={b} value={b} />
              ))}
            </datalist>
          </label>
          <div className="ci-field">
            <span>Additional pipeline variables</span>
            <p className="muted">Given to every workflow as environment variables; a name given twice keeps its last value.</p>
            {vars.map((v, i) => (
              <div key={i} className="ci-var-row">
                <input placeholder="Variable name" value={v.name} spellCheck={false} onChange={(e) => setVar(i, "name", e.target.value)} />
                <input placeholder="Variable value" value={v.value} spellCheck={false} onChange={(e) => setVar(i, "value", e.target.value)} />
              </div>
            ))}
          </div>
          {badName && <p className="op-error">{badName.name.trim()} is not a variable name: a letter or _, then letters, digits and _.</p>}
          <p className="muted">Next shows the exact request before anything is sent.</p>
        </div>
        <footer className="op-buttons">
          <span className="toolbar-gap" />
          <button className="apply secondary" onClick={onClose}>
            Close
          </button>
          <button className="apply" disabled={!ok} onClick={next}>
            Next…
          </button>
        </footer>
      </div>
    </div>
  );
}

/** Where a repo's CI is: found in its commits' checks, a Woodpecker server by hand, or none. */
export function CiSetup({ repo, info, onDone, onClose }: { repo: Repo; info: CiInfo; onDone: (info: CiInfo) => void; onClose: () => void }) {
  const [choice, setChoice] = useState<"detect" | "woodpecker" | "off">(info.how === "set" ? "woodpecker" : info.how === "off" ? "off" : "detect");
  const [base, setBase] = useState(info.ci?.base ?? "https://");
  const [name, setName] = useState(info.ci?.name ?? info.github ?? "");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  // Deploy targets (phase 56): the usual one, the ones offered, and the author's own.
  const [deploy, setDeploy] = useState<DeploySettings | null>(null);
  const [found, setFound] = useState<{ pipelines: string[]; history: string[] } | null>(null);
  const [added, setAdded] = useState("");
  const canDeploy = !!info.ci && info.token;
  useEffect(() => {
    invoke<DeploySettings>("deploy_settings", { id: repo.id })
      .then((d) => {
        setDeploy(d);
        setAdded(d.added.join(", "));
      })
      .catch(() => {});
    if (!canDeploy) return;
    invoke<DeployLabels | null>("deploy_labels", { id: repo.id, path: repo.path, known: null })
      .then((l) => setFound({ pipelines: l?.known ?? [], history: l?.environments.history ?? [] }))
      .catch(() => setFound({ pipelines: [], history: [] }));
  }, [repo.id, repo.path, canDeploy]);
  const addedList = added
    .split(/[\s,]+/)
    .map((t) => t.trim())
    .filter(Boolean);
  const badTarget = addedList.find((t) => !/^[A-Za-z0-9._][A-Za-z0-9._-]*$/.test(t));
  const targets = [...new Set([...(found?.pipelines ?? []), ...(found?.history ?? []), ...addedList])];
  const usual = deploy?.default ?? (targets.includes("prod") ? "prod" : (targets.find((t) => !deploy?.hidden.includes(t)) ?? null));

  const save = () => {
    setBusy(true);
    setError(null);
    const c = choice === "woodpecker" ? { kind: "woodpecker", base: base.trim(), name: name.trim() } : { kind: choice };
    const settings = deploy && { ...deploy, added: addedList };
    (settings ? invoke("deploy_settings_set", { id: repo.id, settings }) : Promise.resolve())
      .then(() => invoke<CiInfo>("ci_set", { id: repo.id, path: repo.path, choice: c }))
      .then(onDone)
      .catch((e) => setError(String(e)))
      .finally(() => setBusy(false));
  };

  return (
    <div className="modal-backdrop" onMouseDown={() => !busy && onClose()}>
      <div className="modal op-dialog ci-setup" role="dialog" aria-label="CI of the repo" aria-busy={busy} onMouseDown={(e) => e.stopPropagation()}>
        <header className="op-title">CI of {repo.name}</header>
        <div className="op-body">
          <label className="ci-choice">
            <input type="radio" checked={choice === "detect"} onChange={() => setChoice("detect")} />
            <span>
              Find it in the commits' checks
              <span className="muted"> — a commit status that links to a Woodpecker pipeline names the server and the repo.</span>
            </span>
          </label>
          <label className="ci-choice">
            <input type="radio" checked={choice === "woodpecker"} onChange={() => setChoice("woodpecker")} />
            <span>A Woodpecker server</span>
          </label>
          {choice === "woodpecker" && (
            <div className="ci-by-hand">
              <label className="ci-field">
                <span>Server</span>
                <input value={base} spellCheck={false} placeholder="https://ci.example.org" onChange={(e) => setBase(e.target.value)} />
              </label>
              <label className="ci-field">
                <span>Repo there</span>
                <input value={name} spellCheck={false} placeholder="owner/name" onChange={(e) => setName(e.target.value)} onKeyDown={(e) => e.key === "Enter" && save()} />
              </label>
              <p className="muted">refrail looks the repo up there with the token saved for that server.</p>
            </div>
          )}
          <label className="ci-choice">
            <input type="radio" checked={choice === "off"} onChange={() => setChoice("off")} />
            <span>None: show no CI for this repo</span>
          </label>
          {canDeploy && choice !== "off" && deploy && (
            <div className="deploy-setup">
              <div className="menu-heading">Deploy targets</div>
              {!found ? (
                <p className="muted">Reading the deploy pipelines and the deployments…</p>
              ) : targets.length === 0 ? (
                <p className="muted">No deploy pipeline names a target, and nothing was deployed yet: add your own below.</p>
              ) : (
                <table className="deploy-targets">
                  <thead>
                    <tr>
                      <th>Usual</th>
                      <th>Offered</th>
                      <th>Target</th>
                      <th>Found in</th>
                    </tr>
                  </thead>
                  <tbody>
                    {targets.map((t) => {
                      const hidden = deploy.hidden.includes(t);
                      const where = [found.pipelines.includes(t) && "the pipelines", found.history.includes(t) && "past deployments", addedList.includes(t) && "your list"].filter(Boolean).join(", ");
                      return (
                        <tr key={t}>
                          <td>
                            <input type="radio" name="usual-target" checked={usual === t} onChange={() => setDeploy({ ...deploy, default: t, hidden: deploy.hidden.filter((h) => h !== t) })} />
                          </td>
                          <td>
                            <input
                              type="checkbox"
                              checked={!hidden}
                              disabled={usual === t}
                              onChange={() => setDeploy({ ...deploy, hidden: hidden ? deploy.hidden.filter((h) => h !== t) : [...deploy.hidden, t] })}
                            />
                          </td>
                          <td>
                            <code>{t}</code>
                          </td>
                          <td className="muted">{where}</td>
                        </tr>
                      );
                    })}
                  </tbody>
                </table>
              )}
              <label className="ci-field">
                <span>Your own targets</span>
                <input value={added} spellCheck={false} placeholder="names, comma-separated" onChange={(e) => setAdded(e.target.value)} />
              </label>
              {badTarget && <p className="op-error">{badTarget} is not a target name: letters, digits, ., _ and -.</p>}
              <p className="muted">The deploy dialog offers the usual target first and the others under it; the Log labels where each one is.</p>
            </div>
          )}
          {error && <p className="op-error">{error}</p>}
        </div>
        <footer className="op-buttons">
          <span className="toolbar-gap" />
          <button className="apply secondary" disabled={busy} onClick={onClose}>
            Close
          </button>
          <button className="apply" disabled={busy || !!badTarget || (choice === "woodpecker" && (!base.trim() || !name.trim()))} onClick={save}>
            {busy ? "Looking it up…" : "Save"}
          </button>
        </footer>
      </div>
    </div>
  );
}
