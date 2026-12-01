import { useCallback, useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import "./App.css";
import RepoRail from "./RepoRail";
import BranchTree from "./BranchTree";
import LogView from "./log/LogView";
import Details from "./Details";
import DiffView, { type DiffTab } from "./diff/DiffView";
import { fileName } from "./FileTree";
import {
  NO_FILTER,
  type BranchRef,
  type DiffSpec,
  type Discovery,
  type FileChange,
  type GitInfo,
  type Identity,
  type LogFilter,
  type Refs,
  type Repo,
} from "./types";

const TABS = ["Log", "Stats"] as const;
/** "Log", "Stats", or a Diff tab as `diff:<id>`. */
type Tab = (typeof TABS)[number] | `diff:${number}`;
/** Diff tabs kept open at most; opening another closes the oldest. */
const MAX_DIFF_TABS = 10;
/** Bases a branch is compared with, the first one the repo has. */
const COMPARE_BASES = ["refs/remotes/origin/dev", "refs/remotes/origin/main", "refs/remotes/origin/master"];

function diffTabTitle(t: DiffTab): string {
  if (t.spec.kind === "compare") return t.label;
  return t.file ? `Diff: ${fileName(t.file.path)}` : "Diff";
}

const LAST_REPO = "refrail.lastRepo";

function GitStatus() {
  const [info, setInfo] = useState<GitInfo | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    invoke<GitInfo>("git_info")
      .then(setInfo)
      .catch((e) => setError(String(e)));
  }, []);

  if (error) return <span className="warn">git not available: {error}</span>;
  if (!info) return <span>checking git…</span>;
  return (
    <span>
      git {info.version}
      {!info.replay_supported && <span className="warn"> · rebase operations need git 2.44+</span>}
    </span>
  );
}

/** A pane width the user can drag, remembered across launches. */
function useWidth(name: string, initial: number): [number, (w: number) => void] {
  const key = `refrail.width.${name}`;
  const [width, setWidth] = useState(() => Number(localStorage.getItem(key)) || initial);
  const set = useCallback(
    (w: number) => {
      const clamped = Math.round(Math.max(120, Math.min(900, w)));
      localStorage.setItem(key, String(clamped));
      setWidth(clamped);
    },
    [key],
  );
  return [width, set];
}

function Splitter({ width, onWidth, invert = false }: { width: number; onWidth: (w: number) => void; invert?: boolean }) {
  return (
    <div
      className="splitter"
      onPointerDown={(e) => {
        const start = e.clientX;
        const startWidth = width;
        const target = e.currentTarget;
        target.setPointerCapture(e.pointerId);
        const move = (ev: PointerEvent) => onWidth(startWidth + (invert ? start - ev.clientX : ev.clientX - start));
        const up = () => {
          target.removeEventListener("pointermove", move);
          target.removeEventListener("pointerup", up);
        };
        target.addEventListener("pointermove", move);
        target.addEventListener("pointerup", up);
      }}
    />
  );
}

export default function App() {
  const [tab, setTab] = useState<Tab>("Log");
  const [diffTabs, setDiffTabs] = useState<DiffTab[]>([]);
  const diffTabId = useRef(0);
  const [discovery, setDiscovery] = useState<Discovery | null>(null);
  const [repos, setRepos] = useState<Repo[] | null>(null);
  const [scanError, setScanError] = useState<string | null>(null);
  const [selectedId, setSelectedId] = useState<string | null>(() => localStorage.getItem(LAST_REPO));
  // Bumped when the selected repo's refs move, so the log and the branch tree reload.
  const [version, setVersion] = useState(0);
  const [filter, setFilter] = useState<LogFilter>(NO_FILTER);
  const [refs, setRefs] = useState<Refs | null>(null);
  const [refsError, setRefsError] = useState<string | null>(null);
  const [me, setMe] = useState<Identity | null>(null);
  const [jump, setJump] = useState<{ oid: string; name: string; seq: number } | null>(null);
  const [selection, setSelection] = useState<string[]>([]);
  const [railWidth, setRailWidth] = useWidth("rail", 210);
  const [treeWidth, setTreeWidth] = useWidth("branches", 160);
  const [detailsWidth, setDetailsWidth] = useWidth("details", 360);

  const reposRef = useRef<Repo[] | null>(null);
  reposRef.current = repos;
  const selectedRef = useRef<string | null>(null);
  selectedRef.current = selectedId;

  const refresh = useCallback((repo: Repo) => {
    invoke<Repo>("refresh_repo", { path: repo.path })
      .then((fresh) => setRepos((prev) => prev && prev.map((r) => (r.id === repo.id ? { ...fresh, id: repo.id } : r))))
      .catch(() => {
        /* the repo may be mid-operation; the next change event retries */
      });
  }, []);

  const scan = useCallback(() => {
    setRepos(null);
    setScanError(null);
    invoke<Discovery>("discover")
      .then((d) => {
        setDiscovery(d);
        setRepos(d.repos);
        // The scan skips `git status`; fill in the dirty markers repo by repo.
        d.repos.filter((r) => !r.error).forEach(refresh);
      })
      .catch((e) => setScanError(String(e)));
  }, [refresh]);

  useEffect(scan, [scan]);

  useEffect(() => {
    const unlisten = listen<string[]>("repo-changed", (event) => {
      for (const id of event.payload) {
        const repo = reposRef.current?.find((r) => r.id === id);
        if (repo) refresh(repo);
        if (id === selectedRef.current) setVersion((v) => v + 1);
      }
    });
    return () => {
      unlisten.then((stop) => stop());
    };
  }, [refresh]);

  const selected = repos?.find((r) => r.id === selectedId) ?? null;
  const selectedPath = selected && !selected.error ? selected.path : null;

  // Branch tree refs: on opening a repo and whenever its refs move.
  useEffect(() => {
    if (!selectedPath) return;
    let cancelled = false;
    invoke<Refs>("repo_refs", { path: selectedPath })
      .then((r) => {
        if (cancelled) return;
        setRefs(r);
        setRefsError(null);
      })
      .catch((e) => !cancelled && setRefsError(String(e)));
    return () => {
      cancelled = true;
    };
  }, [selectedPath, version]);

  useEffect(() => {
    if (!selectedPath) return;
    let cancelled = false;
    setMe(null);
    invoke<Identity>("repo_identity", { path: selectedPath })
      .then((m) => !cancelled && setMe(m))
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, [selectedPath]);

  const open = (repo: Repo) => {
    if (repo.id === selectedId) return;
    localStorage.setItem(LAST_REPO, repo.id);
    setSelectedId(repo.id);
    setFilter(NO_FILTER);
    setRefs(null);
    setSelection([]);
    setJump(null);
    // Diffs belong to the repo they were opened in.
    setDiffTabs([]);
    setTab("Log");
  };

  const openDiff = useCallback((spec: DiffSpec, file: FileChange | null, label: string) => {
    const key = JSON.stringify(spec);
    setDiffTabs((tabs) => {
      const same = tabs.find((t) => JSON.stringify(t.spec) === key);
      if (same) {
        setTab(`diff:${same.id}`);
        return tabs.map((t) => (t.id === same.id ? { ...t, file: file ?? t.file } : t));
      }
      const id = ++diffTabId.current;
      setTab(`diff:${id}`);
      return [...tabs, { id, spec, file, label }].slice(-MAX_DIFF_TABS);
    });
  }, []);

  const closeDiff = (id: number) => {
    setDiffTabs((tabs) => tabs.filter((t) => t.id !== id));
    if (tab === `diff:${id}`) setTab("Log");
  };

  const setDiffFile = useCallback((id: number, file: FileChange) => {
    setDiffTabs((tabs) => tabs.map((t) => (t.id === id ? { ...t, file } : t)));
  }, []);

  const diffActive = tab.startsWith("diff:");
  const compareBase = COMPARE_BASES.map((b) => refs?.refs.find((r) => r.full === b)).find((r) => r !== undefined) ?? null;
  const onCompare = useCallback(
    (head: BranchRef) => {
      if (!compareBase) return;
      openDiff({ kind: "compare", base: compareBase.full, head: head.full }, null, `${compareBase.name}...${head.name}`);
    },
    [compareBase, openDiff],
  );

  const onJump = useCallback((oid: string, name: string) => {
    setTab("Log");
    setJump((j) => ({ oid, name, seq: (j?.seq ?? 0) + 1 }));
  }, []);

  return (
    <div
      className="app"
      style={{
        // A Diff tab takes the details column too: the details describe the log's selection.
        gridTemplateColumns: diffActive
          ? `${railWidth}px 4px ${treeWidth}px 4px 1fr`
          : `${railWidth}px 4px ${treeWidth}px 4px 1fr 4px ${detailsWidth}px`,
      }}
    >
      <RepoRail repos={repos} error={scanError} selectedId={selectedId} onSelect={open} onRescan={scan} />
      <Splitter width={railWidth} onWidth={setRailWidth} />

      {selected && !selected.error ? (
        <BranchTree
          repo={selected}
          refs={refs}
          error={refsError}
          filtered={filter.branches}
          onJump={onJump}
          onFilterBranch={(full) => setFilter((f) => ({ ...f, branches: [full] }))}
          compareBase={compareBase?.name ?? null}
          onCompare={onCompare}
        />
      ) : (
        <section className="pane branches" />
      )}
      <Splitter width={treeWidth} onWidth={setTreeWidth} />

      <main className="pane center">
        <nav className="tabs">
          {TABS.map((t) => (
            <button key={t} className={t === tab ? "tab active" : "tab"} onClick={() => setTab(t)}>
              {t}
            </button>
          ))}
          {diffTabs.map((t) => (
            <span key={t.id} className={tab === `diff:${t.id}` ? "tab diff active" : "tab diff"} title={t.label}>
              <button className="tab-name" onClick={() => setTab(`diff:${t.id}`)}>
                {diffTabTitle(t)}
              </button>
              <button className="tab-close" title="Close" onClick={() => closeDiff(t.id)}>
                ×
              </button>
            </span>
          ))}
        </nav>
        {selected && !selected.error ? (
          <div className="tab-body" hidden={tab !== "Log"}>
            <LogView
              repo={selected}
              filter={filter}
              onFilter={setFilter}
              refs={refs}
              me={me}
              version={version}
              jump={jump}
              onSelect={setSelection}
            />
          </div>
        ) : (
          tab === "Log" && <div className="placeholder">{selected?.error ?? "Select a repository."}</div>
        )}
        {tab === "Stats" && (
          <div className="placeholder">Branch board, activity, time totals and hotspots arrive in phase 6.</div>
        )}
        {selected &&
          !selected.error &&
          diffTabs
            .filter((t) => tab === `diff:${t.id}`)
            .map((t) => (
              <div key={t.id} className="tab-body">
                <DiffView repo={selected} tab={t} onFile={(f) => setDiffFile(t.id, f)} />
              </div>
            ))}
      </main>
      {!diffActive && <Splitter width={detailsWidth} onWidth={setDetailsWidth} invert />}

      {diffActive ? null : selected && !selected.error ? (
        <Details
          repo={selected}
          oids={selection}
          onOpenDiff={(file, label) => openDiff({ kind: "commits", oids: selection }, file, label)}
        />
      ) : (
        <aside className="pane details" />
      )}

      <footer className="statusbar">
        <GitStatus />
        {discovery && (
          <span className="status-item" title={discovery.roots.join("\n")}>
            {discovery.repos.length} repos under {discovery.roots.join(", ")} · scanned in {discovery.elapsedMs} ms
            {discovery.watchErrors.length > 0 && (
              <span className="warn"> · {discovery.watchErrors.length} not watched</span>
            )}
          </span>
        )}
      </footer>
    </div>
  );
}
