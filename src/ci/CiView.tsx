import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { invoke } from "@tauri-apps/api/core";
import { logDate } from "../format";
import { open } from "../github";
import { TRUNKS } from "../branches";
import { CiConfirm, CiSetup, RunBuild } from "./CiDialogs";
import type { CiAction, CiCron, CiFilter, CiInfo, CiRun, CiRunDetail, CiRunPage, CiState, LogRef, Refs, Repo, RepoCi, TokenHost } from "../types";

// The CI tab (phase 55): a repo's pipelines, newest first, with filters; a pipeline's workflows
// and steps, whose logs open in the log tab (phase 33); its cron jobs; and the actions on them,
// each confirmed with its exact request (invariant 5). It reads its server only while shown:
// once on showing, then every 5 s while a pipeline in view runs or waits.

const POLL_MS = 5000;

/** How a pipeline's, workflow's or step's state reads. */
const STATES: Record<string, { icon: string; word: string; cls: string }> = {
  success: { icon: "✓", word: "passed", cls: "success" },
  failure: { icon: "✗", word: "failed", cls: "failure" },
  error: { icon: "✗", word: "errored", cls: "failure" },
  killed: { icon: "✗", word: "cancelled", cls: "failure" },
  declined: { icon: "⊘", word: "declined", cls: "failure" },
  blocked: { icon: "⏸", word: "waiting for approval", cls: "blocked" },
  running: { icon: "●", word: "running", cls: "pending" },
  started: { icon: "●", word: "running", cls: "pending" },
  pending: { icon: "○", word: "pending", cls: "pending" },
  created: { icon: "○", word: "created", cls: "pending" },
  skipped: { icon: "–", word: "skipped", cls: "skipped" },
};

export function stateOf(state: string) {
  return STATES[state] ?? { icon: "?", word: state || "unknown", cls: "skipped" };
}

/** The log tab's word for a state (cilog reads the log whatever it is). */
function ciState(state: string): CiState {
  const cls = stateOf(state).cls;
  return cls === "success" ? "success" : cls === "failure" ? "failure" : cls === "blocked" ? "waiting" : "pending";
}

const EVENTS: Record<string, string> = {
  push: "push",
  pull_request: "pull request",
  pull_request_closed: "PR closed",
  pull_request_metadata: "PR metadata",
  tag: "tag",
  release: "release",
  deployment: "deploy",
  cron: "cron",
  manual: "manual",
};

const EVENT_FILTERS: [string, string][] = [
  ["", "Any event"],
  ["push", "Push"],
  ["manual", "Manual"],
  ["deployment", "Deploy"],
  ["cron", "Cron"],
  ["pull_request", "Pull request"],
  ["tag", "Tag"],
  ["release", "Release"],
];

const STATUS_FILTERS: [string, string][] = [
  ["", "Any state"],
  ["running", "Running"],
  ["pending", "Pending"],
  ["blocked", "Waiting for approval"],
  ["success", "Passed"],
  ["failure", "Failed"],
  ["killed", "Cancelled"],
  ["declined", "Declined"],
  ["error", "Errored"],
];

export function live(status: string): boolean {
  return ["pending", "running", "created", "blocked", "started"].includes(status);
}

/** "1m 23s", "2h 5m", or "" when it has not started. */
export function took(started: number, finished: number, now: number): string {
  if (!started) return "";
  const s = Math.max(0, (finished || now) - started);
  if (s < 60) return `${s}s`;
  if (s < 3600) return `${Math.floor(s / 60)}m ${s % 60}s`;
  return `${Math.floor(s / 3600)}h ${Math.floor((s % 3600) / 60)}m`;
}

/** What can be done to a pipeline in its state. */
export function actionsFor(run: CiRun): CiAction[] {
  const n = run.number;
  if (run.status === "blocked") return [{ kind: "approve", number: n }, { kind: "decline", number: n }];
  if (live(run.status)) return [{ kind: "cancel", number: n }];
  return [{ kind: "restart", number: n }];
}

const LABEL: Record<CiAction["kind"], string> = {
  run: "Run build…",
  restart: "Restart…",
  cancel: "Cancel…",
  approve: "Approve…",
  decline: "Decline…",
  runCron: "Run now…",
};

/** The origin branches a build can run on: the trunk first, then the newest. */
export function originBranches(refs: Refs | null): string[] {
  const order = (n: string) => {
    const i = TRUNKS.indexOf(n);
    return i < 0 ? 99 : i;
  };
  return (refs?.refs ?? [])
    .filter((r) => r.kind === "remote" && r.name.startsWith("origin/") && r.name !== "origin/HEAD")
    .sort((a, b) => order(a.name.slice(7)) - order(b.name.slice(7)) || b.date - a.date)
    .map((r) => r.name.slice(7));
}

/** A pipeline to show, asked for from elsewhere (the Log's CI popover, a deploy), the setup dialog,
 *  or Run build on a branch (a deploy with no passed build); `notice` is said above the list. */
export type CiRequest = { seq: number; host?: string; repo?: number; number?: number; setup?: boolean; build?: string; notice?: { text: string; ok: boolean } };

/** Whether a pipeline is a passed build a deployment can run again. */
export function deployable(run: CiRun): boolean {
  return run.status === "success" && (run.event === "push" || run.event === "manual");
}

type Props = {
  repo: Repo;
  refs: Refs | null;
  active: boolean;
  request: CiRequest | null;
  onRequestDone: (seq: number) => void;
  onJump: (oid: string, name: string) => void;
  onOpenLog: (log: LogRef) => void;
  onAddToken: (server: TokenHost, then?: () => void) => void;
  /** The repo's usual deploy target, when the Log has read it. */
  deployTarget: string | null;
  /** Opens the deploy dialog for a commit, at a target or the usual one (null). */
  onDeploy: (commit: string, target: string | null) => void;
};

type Menu = { x: number; y: number; run: CiRun };

export default function CiView({ repo, refs, active, request, onRequestDone, onJump, onOpenLog, onAddToken, deployTarget, onDeploy }: Props) {
  const [info, setInfo] = useState<CiInfo | null>(null);
  const [infoError, setInfoError] = useState<string | null>(null);
  const [filter, setFilter] = useState<Omit<CiFilter, "page">>({ branch: null, event: null, status: null });
  const [branchText, setBranchText] = useState("");
  const [runs, setRuns] = useState<CiRun[]>([]);
  const [pages, setPages] = useState(1);
  const [more, setMore] = useState(false);
  const [listError, setListError] = useState<string | null>(null);
  const [loading, setLoading] = useState(false);
  const [selected, setSelected] = useState<number | null>(null);
  const [detail, setDetail] = useState<CiRunDetail | null>(null);
  const [detailError, setDetailError] = useState<string | null>(null);
  const [crons, setCrons] = useState<CiCron[] | null>(null);
  const [confirm, setConfirm] = useState<{ action: CiAction; run: CiRun | null } | null>(null);
  const [building, setBuilding] = useState<string | false>(false);
  const [setup, setSetup] = useState(false);
  const [notice, setNotice] = useState<{ text: string; ok: boolean } | null>(null);
  const [menu, setMenu] = useState<Menu | null>(null);
  const [now, setNow] = useState(() => Math.floor(Date.now() / 1000));
  const seq = useRef(0);

  // Kept while its content is the same, so reading the info again does not read the list again.
  const ciKey = JSON.stringify(info?.ci ?? null);
  // eslint-disable-next-line react-hooks/exhaustive-deps
  const ci: RepoCi | null = useMemo(() => info?.ci ?? null, [ciKey]);
  const ready = !!ci && !!info?.token;

  const loadInfo = useCallback(() => {
    invoke<CiInfo>("ci_info", { id: repo.id, path: repo.path })
      .then((i) => {
        setInfo(i);
        setInfoError(null);
      })
      .catch((e) => setInfoError(String(e)));
  }, [repo.id, repo.path]);

  useEffect(() => {
    if (active) loadInfo();
  }, [active, loadInfo]);

  /** Reads the list's loaded pages again (the first `count` of them). */
  const loadRuns = useCallback(
    (count: number, quiet = false) => {
      if (!ci) return;
      const mine = ++seq.current;
      if (!quiet) setLoading(true);
      const pagesWanted = Array.from({ length: count }, (_, i) => i + 1);
      Promise.all(pagesWanted.map((page) => invoke<CiRunPage>("ci_runs", { ci, filter: { ...filter, page } })))
        .then((got) => {
          if (mine !== seq.current) return;
          const seen = new Set<number>();
          const all = got.flatMap((p) => p.runs).filter((r) => !seen.has(r.number) && !!seen.add(r.number));
          setRuns(all);
          setMore(got[got.length - 1]?.more ?? false);
          setListError(null);
        })
        .catch((e) => mine === seq.current && setListError(String(e)))
        .finally(() => mine === seq.current && setLoading(false));
    },
    [ci, filter],
  );

  const loadDetail = useCallback(
    (n: number) => {
      if (!ci) return;
      invoke<CiRunDetail>("ci_run", { ci, number: n })
        .then((d) => {
          setDetail((old) => (old === null || old.run.number === n || d.run.number === n ? d : old));
          setDetailError(null);
        })
        .catch((e) => setDetailError(String(e)));
    },
    [ci],
  );

  const loadCrons = useCallback(() => {
    if (!ci) return;
    invoke<CiCron[]>("ci_crons", { ci })
      .then(setCrons)
      .catch(() => setCrons([]));
  }, [ci]);

  // The list, the crons and the open pipeline, whenever the tab is shown or the filter changes.
  useEffect(() => {
    if (!active || !ready) return;
    setPages(1);
    loadRuns(1);
  }, [active, ready, loadRuns]);
  useEffect(() => {
    if (active && ready) loadCrons();
  }, [active, ready, loadCrons]);
  useEffect(() => {
    if (selected === null) {
      setDetail(null);
      return;
    }
    if (active && ready) loadDetail(selected);
  }, [selected, active, ready, loadDetail]);

  // A pipeline asked for from the Log's popover, or the setup dialog from the rail's menu.
  useEffect(() => {
    if (!request || !info) return;
    if (request.setup) setSetup(true);
    if (request.build !== undefined) setBuilding(request.build);
    if (request.notice) setNotice(request.notice);
    if (request.number) {
      if (ci && request.host === ci.host && request.repo === ci.repo) {
        setDetail(null);
        setSelected(request.number);
        // A pipeline just started (a deploy) is not in the list read before it.
        if (active && ready) loadRuns(pages, true);
      } else {
        setNotice({ text: `Pipeline ${request.number} is on ${request.host}, repo ${request.repo}, not this repo's CI as set.`, ok: false });
      }
    }
    onRequestDone(request.seq);
  }, [request, info, ci, onRequestDone, active, ready, pages, loadRuns]);

  // Polled while shown, and only while something in view is not over.
  const anyLive = runs.some((r) => live(r.status)) || !!detail?.live;
  useEffect(() => {
    if (!active || !ready || !anyLive) return;
    const tick = () => {
      if (document.visibilityState !== "visible") return;
      loadRuns(pages, true);
      if (selected !== null) loadDetail(selected);
    };
    const id = window.setInterval(tick, POLL_MS);
    return () => window.clearInterval(id);
  }, [active, ready, anyLive, pages, selected, loadRuns, loadDetail]);

  // Running durations tick on screen without asking the server.
  useEffect(() => {
    if (!active || !anyLive) return;
    const id = window.setInterval(() => setNow(Math.floor(Date.now() / 1000)), 1000);
    return () => window.clearInterval(id);
  }, [active, anyLive]);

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

  const branches = useMemo(() => originBranches(refs), [refs]);
  const selectedRun = runs.find((r) => r.number === selected) ?? (detail?.run.number === selected ? detail.run : null);

  const refreshAll = () => {
    loadInfo();
    if (!ready) return;
    loadRuns(pages);
    loadCrons();
    if (selected !== null) loadDetail(selected);
  };

  const done = (message: string, number: number | null) => {
    setConfirm(null);
    setNotice({ text: message, ok: true });
    loadRuns(pages, true);
    loadCrons();
    if (number !== null) {
      setSelected(number);
      loadDetail(number);
    }
  };

  const setBranchFilter = () => {
    const b = branchText.trim();
    setFilter((f) => ({ ...f, branch: b || null }));
  };

  const openStepLog = (d: CiRunDetail, name: string, pid: number, state: string) =>
    onOpenLog({ oid: d.run.commit, check: { name: `#${d.run.number} ${name}`, state: ciState(state), url: `${d.url}/${pid}` } });

  if (infoError) return <div className="placeholder">{infoError}</div>;
  if (!info) return <div className="placeholder">Looking for this repo's CI…</div>;

  const head = (
    <div className="ci-head">
      <span className="ci-where" title={ci ? `${ci.base}, repo id ${ci.repo}` : undefined}>
        {ci ? info.label : info.how === "off" ? "CI is off for this repo" : "No CI found for this repo"}
      </span>
      {ci && <span className="muted">{info.how === "detected" ? "found in its commits' checks" : "set by hand"}</span>}
      <button className="link" onClick={() => setSetup(true)}>
        {ci ? "Change…" : "Set up…"}
      </button>
      <span className="toolbar-gap" />
      {ready && (
        <button className="apply" onClick={() => setBuilding("")} title="A manual pipeline at the head of a branch on origin, with variables">
          Run build…
        </button>
      )}
      {ci && (
        <button className="link" title={`${ci.base}/repos/${ci.repo}`} onClick={() => open(`${ci.base}/repos/${ci.repo}`)}>
          Open ↗
        </button>
      )}
      <button className="icon-button" title="Read again" onClick={refreshAll}>
        ⟳
      </button>
    </div>
  );

  const dialogs = (
    <>
      {setup && (
        <CiSetup
          repo={repo}
          info={info}
          onDone={(i) => {
            setInfo(i);
            setSetup(false);
            setRuns([]);
            setSelected(null);
            setCrons(null);
          }}
          onClose={() => setSetup(false)}
        />
      )}
      {building !== false && ci && (
        <RunBuild
          branches={branches}
          initial={building || (selectedRun?.branch && branches.includes(selectedRun.branch) ? selectedRun.branch : branches[0] ?? "")}
          onNext={(action) => {
            setBuilding(false);
            setConfirm({ action, run: null });
          }}
          onClose={() => setBuilding(false)}
        />
      )}
      {confirm && ci && (
        <CiConfirm repo={repo} ci={ci} action={confirm.action} run={confirm.run} onDone={done} onClose={() => setConfirm(null)} />
      )}
    </>
  );

  if (!ci) {
    return (
      <div className="ci-view">
        {head}
        <div className="placeholder">
          {info.how === "off" ? (
            <>refrail shows no CI for this repo, as set. </>
          ) : (
            <>
              refrail found no Woodpecker pipeline among the checks of this repo's commits. It reads them from GitHub as the Log shows their CI marks, so
              open the Log first, or set the server by hand.{" "}
            </>
          )}
          <button className="link" onClick={() => setSetup(true)}>
            Set up CI…
          </button>
        </div>
        {dialogs}
      </div>
    );
  }

  if (!info.token) {
    return (
      <div className="ci-view">
        {head}
        <div className="placeholder">
          No Woodpecker token is saved for {ci.host}, so refrail cannot read its pipelines.{" "}
          <button className="link" onClick={() => onAddToken({ host: ci.host, base: ci.base }, loadInfo)}>
            Add a token…
          </button>
        </div>
        {dialogs}
      </div>
    );
  }

  return (
    <div className="ci-view">
      {head}
      <div className="ci-filters">
        <input
          className="ci-branch"
          list="ci-branches"
          placeholder="Any branch"
          value={branchText}
          spellCheck={false}
          onChange={(e) => setBranchText(e.target.value)}
          onKeyDown={(e) => e.key === "Enter" && setBranchFilter()}
          onBlur={setBranchFilter}
        />
        <datalist id="ci-branches">
          {branches.map((b) => (
            <option key={b} value={b} />
          ))}
        </datalist>
        <select value={filter.event ?? ""} onChange={(e) => setFilter((f) => ({ ...f, event: e.target.value || null }))}>
          {EVENT_FILTERS.map(([v, l]) => (
            <option key={v} value={v}>
              {l}
            </option>
          ))}
        </select>
        <select value={filter.status ?? ""} onChange={(e) => setFilter((f) => ({ ...f, status: e.target.value || null }))}>
          {STATUS_FILTERS.map(([v, l]) => (
            <option key={v} value={v}>
              {l}
            </option>
          ))}
        </select>
        {(filter.branch || filter.event || filter.status) && (
          <button
            className="link"
            onClick={() => {
              setBranchText("");
              setFilter({ branch: null, event: null, status: null });
            }}
          >
            Clear
          </button>
        )}
        {loading && <span className="muted">Reading…</span>}
        <span className="toolbar-gap" />
        {crons && crons.length > 0 && (
          <span className="ci-crons">
            Cron:
            {crons.map((c) => (
              <span key={c.id} className="ci-cron" title={`${c.schedule} on ${c.branch || "the default branch"}${c.enabled ? `, next ${logDate(c.next)}` : ", disabled"}`}>
                {c.name}
                <button className="link" onClick={() => setConfirm({ action: { kind: "runCron", id: c.id, name: c.name }, run: null })}>
                  Run now…
                </button>
              </span>
            ))}
          </span>
        )}
      </div>
      {notice && (
        <div className={notice.ok ? "ci-notice" : "ci-notice bad"}>
          {notice.text}
          <button className="link" onClick={() => setNotice(null)}>
            ×
          </button>
        </div>
      )}
      <div className="ci-split">
        <div className="ci-list" role="list">
          {listError && <div className="op-error ci-error">{listError}</div>}
          {!listError && runs.length === 0 && !loading && <div className="placeholder">No pipeline matches.</div>}
          {runs.map((r) => {
            const s = stateOf(r.status);
            return (
              <div
                key={r.number}
                role="listitem"
                className={r.number === selected ? "ci-row selected" : "ci-row"}
                onClick={() => setSelected(r.number)}
                onContextMenu={(e) => {
                  e.preventDefault();
                  setSelected(r.number);
                  setMenu({ x: e.clientX, y: e.clientY, run: r });
                }}
              >
                <span className={`ci-state ${s.cls}`} title={s.word}>
                  {s.icon}
                </span>
                <span className="ci-number">#{r.number}</span>
                <span className={`ci-event ${r.event}`}>{EVENTS[r.event] ?? r.event}</span>
                <span className="ci-branch-name" title={r.event === "deployment" ? `to ${r.deployTo}` : r.reference}>
                  {r.event === "deployment" ? `→ ${r.deployTo}` : r.cron ? r.cron : r.branch}
                </span>
                <button
                  className="link ci-commit"
                  title="Show this commit in the Log"
                  onClick={(e) => {
                    e.stopPropagation();
                    onJump(r.commit, `pipeline ${r.number}`);
                  }}
                >
                  {r.commit.slice(0, 8)}
                </button>
                <span className="ci-subject" title={r.subject}>
                  {r.subject}
                </span>
                <span className="ci-author">{r.author}</span>
                <span className="ci-when" title={r.created ? logDate(r.created) : ""}>
                  {r.created ? logDate(r.created) : ""}
                </span>
                <span className="ci-took">{took(r.started, r.finished, now)}</span>
              </div>
            );
          })}
          {more && (
            <button
              className="link ci-more"
              onClick={() => {
                setPages(pages + 1);
                loadRuns(pages + 1);
              }}
            >
              Load more
            </button>
          )}
        </div>
        <div className="ci-pipeline">
          {selected === null ? (
            <div className="placeholder">Select a pipeline to see its workflows and steps.</div>
          ) : detailError ? (
            <div className="op-error ci-error">{detailError}</div>
          ) : !detail || detail.run.number !== selected ? (
            <div className="placeholder">Reading pipeline {selected}…</div>
          ) : (
            <PipelineView
              d={detail}
              now={now}
              onAction={(action) => setConfirm({ action, run: detail.run })}
              deployTarget={deployTarget}
              onDeploy={onDeploy}
              onJump={onJump}
              onLog={openStepLog}
            />
          )}
        </div>
      </div>
      {menu &&
        createPortal(
          <div className="context-menu" style={{ left: menu.x, top: menu.y }} onMouseDown={(e) => e.stopPropagation()}>
            {actionsFor(menu.run).map((a) => (
              <button
                key={a.kind}
                className="menu-item"
                onClick={() => {
                  setConfirm({ action: a, run: menu.run });
                  setMenu(null);
                }}
              >
                {LABEL[a.kind]}
              </button>
            ))}
            {deployable(menu.run) && (
              <>
                <div className="menu-separator" />
                {deployTarget && (
                  <button
                    className="menu-item"
                    onClick={() => {
                      onDeploy(menu.run.commit, deployTarget);
                      setMenu(null);
                    }}
                  >
                    Deploy to {deployTarget}…
                  </button>
                )}
                <button
                  className="menu-item"
                  onClick={() => {
                    onDeploy(menu.run.commit, null);
                    setMenu(null);
                  }}
                >
                  Deploy…
                </button>
              </>
            )}
            <div className="menu-separator" />
            <button
              className="menu-item"
              onClick={() => {
                onJump(menu.run.commit, `pipeline ${menu.run.number}`);
                setMenu(null);
              }}
            >
              Show commit in Log
            </button>
            <button
              className="menu-item"
              onClick={() => {
                open(`${ci.base}/repos/${ci.repo}/pipeline/${menu.run.number}`);
                setMenu(null);
              }}
            >
              Open in browser ↗
            </button>
          </div>,
          document.body,
        )}
      {dialogs}
    </div>
  );
}

/** A pipeline: what it ran for, its actions, and its workflows and steps. */
function PipelineView({
  d,
  now,
  onAction,
  deployTarget,
  onDeploy,
  onJump,
  onLog,
}: {
  d: CiRunDetail;
  now: number;
  onAction: (a: CiAction) => void;
  deployTarget: string | null;
  onDeploy: (commit: string, target: string | null) => void;
  onJump: (oid: string, name: string) => void;
  onLog: (d: CiRunDetail, name: string, pid: number, state: string) => void;
}) {
  const r = d.run;
  const s = stateOf(r.status);
  return (
    <div className="ci-detail">
      <div className="ci-detail-head">
        <span className={`ci-state ${s.cls}`}>{s.icon}</span>
        <strong>Pipeline {r.number}</strong>
        <span className="muted">{s.word}</span>
        <span className="toolbar-gap" />
        {actionsFor(r).map((a) => (
          <button key={a.kind} className={a.kind === "approve" ? "apply" : "apply secondary"} onClick={() => onAction(a)}>
            {LABEL[a.kind]}
          </button>
        ))}
        {deployable(r) && (
          <button className="apply secondary" title="Deploy this commit: the dialog shows the target, the move and the request first" onClick={() => onDeploy(r.commit, deployTarget)}>
            {deployTarget ? `Deploy to ${deployTarget}…` : "Deploy…"}
          </button>
        )}
        <button className="link" title={d.url} onClick={() => open(d.url)}>
          Open ↗
        </button>
      </div>
      <dl className="ci-facts">
        <dt>Event</dt>
        <dd>
          {EVENTS[r.event] ?? r.event}
          {r.event === "deployment" && ` to ${r.deployTo}`}
          {r.cron && ` (${r.cron})`}
        </dd>
        <dt>Commit</dt>
        <dd>
          <button className="link" onClick={() => onJump(r.commit, `pipeline ${r.number}`)}>
            {r.commit.slice(0, 8)}
          </button>{" "}
          {r.subject}
        </dd>
        <dt>Branch</dt>
        <dd>{r.branch || r.reference}</dd>
        <dt>By</dt>
        <dd>
          {r.author}
          {r.reviewedBy && `, ${r.status === "declined" ? "declined" : "approved"} by ${r.reviewedBy}`}
        </dd>
        <dt>Time</dt>
        <dd>
          {r.created ? logDate(r.created) : "—"}
          {r.started ? `, took ${took(r.started, r.finished, now)}` : ""}
        </dd>
        {r.variables.length > 0 && (
          <>
            <dt>Variables</dt>
            <dd className="ci-vars">{r.variables.map(([k, v]) => `${k}=${v}`).join("  ")}</dd>
          </>
        )}
      </dl>
      {r.errors.length > 0 && (
        <div className="op-error ci-error">
          {r.errors.map((e, i) => (
            <div key={i}>{e}</div>
          ))}
        </div>
      )}
      {r.status === "blocked" && <p className="ci-held">Held until someone with push rights approves it; no step runs before that.</p>}
      <div className="ci-tree" role="tree">
        {d.workflows.length === 0 && <div className="muted">No workflows yet.</div>}
        {d.workflows.map((w) => {
          const ws = stateOf(w.state);
          return (
            <div key={w.pid} role="treeitem" className="ci-workflow">
              <button className="ci-node" title="Open this workflow's log" onClick={() => onLog(d, w.name, w.pid, w.state)}>
                <span className={`ci-state ${ws.cls}`} title={ws.word}>
                  {ws.icon}
                </span>
                <span className="ci-node-name">{w.name}</span>
                <span className="ci-took">{took(w.began, w.ended, now)}</span>
              </button>
              {w.error && <div className="op-error ci-step-error">{w.error}</div>}
              {w.steps.map((st) => {
                const ss = stateOf(st.state);
                return (
                  <button key={st.pid} className="ci-node ci-step" title="Open this step's workflow log" onClick={() => onLog(d, w.name, st.pid, st.state)}>
                    <span className={`ci-state ${ss.cls}`} title={ss.word}>
                      {ss.icon}
                    </span>
                    <span className="ci-node-name">{st.name}</span>
                    {ss.cls === "failure" && st.exitCode !== 0 && <span className="ci-exit">exit {st.exitCode}</span>}
                    <span className="ci-took">{took(st.began, st.ended, now)}</span>
                  </button>
                );
              })}
            </div>
          );
        })}
      </div>
    </div>
  );
}
