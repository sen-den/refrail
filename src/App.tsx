import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import "./App.css";

type GitInfo = {
  version: string;
  major: number;
  minor: number;
  replay_supported: boolean;
};

const TABS = ["Log", "Stats"] as const;
type Tab = (typeof TABS)[number];

const TAB_PLACEHOLDER: Record<Tab, string> = {
  Log: "The commit graph arrives in phase 2.",
  Stats: "Branch board, activity, time totals and hotspots arrive in phase 6.",
};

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
      {!info.replay_supported && (
        <span className="warn"> · rebase operations need git 2.44+</span>
      )}
    </span>
  );
}

export default function App() {
  const [tab, setTab] = useState<Tab>("Log");

  return (
    <div className="app">
      <aside className="pane rail">
        <header className="pane-title">Repositories</header>
        <p className="placeholder">Folder scanning arrives in phase 1.</p>
      </aside>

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
            <button
              key={t}
              className={t === tab ? "tab active" : "tab"}
              onClick={() => setTab(t)}
            >
              {t}
            </button>
          ))}
        </nav>
        <div className="placeholder">{TAB_PLACEHOLDER[tab]}</div>
      </main>

      <aside className="pane details">
        <header className="pane-title">Changes</header>
        <p className="placeholder">Select a commit.</p>
      </aside>

      <footer className="statusbar">
        <GitStatus />
      </footer>
    </div>
  );
}
