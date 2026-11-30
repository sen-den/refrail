import { useCallback, useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import "./App.css";
import RepoRail from "./RepoRail";
import LogPreview from "./LogPreview";
import type { Discovery, GitInfo, Repo } from "./types";

const TABS = ["Log", "Stats"] as const;
type Tab = (typeof TABS)[number];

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

export default function App() {
  const [tab, setTab] = useState<Tab>("Log");
  const [discovery, setDiscovery] = useState<Discovery | null>(null);
  const [repos, setRepos] = useState<Repo[] | null>(null);
  const [scanError, setScanError] = useState<string | null>(null);
  const [selectedId, setSelectedId] = useState<string | null>(null);
  // Bumped when the selected repo's refs move, so the log reloads.
  const [graphVersion, setGraphVersion] = useState(0);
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
        if (id === selectedRef.current) setGraphVersion((v) => v + 1);
      }
    });
    return () => {
      unlisten.then((stop) => stop());
    };
  }, [refresh]);

  const selected = repos?.find((r) => r.id === selectedId) ?? null;

  return (
    <div className="app">
      <RepoRail
        repos={repos}
        error={scanError}
        selectedId={selectedId}
        onSelect={(repo) => setSelectedId(repo.id)}
        onRescan={scan}
      />

      <section className="pane branches">
        <header className="pane-title">Branches</header>
        <ul className="tree">
          <li>HEAD</li>
          <li>▸ Local</li>
          <li>▸ Remote</li>
          <li>▸ Tags</li>
        </ul>
      </section>

      <main className="pane center">
        <nav className="tabs">
          {TABS.map((t) => (
            <button key={t} className={t === tab ? "tab active" : "tab"} onClick={() => setTab(t)}>
              {t}
            </button>
          ))}
        </nav>
        {tab === "Log" &&
          (selected && !selected.error ? (
            <LogPreview repo={selected} version={graphVersion} />
          ) : (
            <div className="placeholder">Select a repository.</div>
          ))}
        {tab === "Stats" && (
          <div className="placeholder">Branch board, activity, time totals and hotspots arrive in phase 6.</div>
        )}
      </main>

      <aside className="pane details">
        <header className="pane-title">Changes</header>
        <p className="placeholder">Select a commit.</p>
      </aside>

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
