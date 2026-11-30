import { useState } from "react";
import type { Repo, Worktree } from "./types";

type Props = {
  repos: Repo[] | null;
  error: string | null;
  selectedId: string | null;
  onSelect: (repo: Repo) => void;
  onRescan: () => void;
};

function shortHead(wt: Worktree) {
  return wt.head ? wt.head.slice(0, 7) : "no commits";
}

function BranchLabel({ wt }: { wt: Worktree }) {
  if (wt.branch) return <span className="branch">{wt.branch}</span>;
  return <span className="branch detached">detached {shortHead(wt)}</span>;
}

function DirtyDot({ wt }: { wt: Worktree }) {
  if (wt.dirty === true) return <span className="dot dirty" title="Uncommitted changes" />;
  if (wt.dirty === false) return <span className="dot" />;
  return <span className="dot unknown" title="Checking status…" />;
}

function worktreeTitle(wt: Worktree) {
  const notes = [wt.path];
  if (wt.external) notes.push("outside the root folders");
  if (wt.locked) notes.push("locked");
  if (wt.prunable) notes.push("folder is gone (prunable)");
  return notes.join("\n");
}

export default function RepoRail({ repos, error, selectedId, onSelect, onRescan }: Props) {
  const [collapsed, setCollapsed] = useState<Set<string>>(new Set());

  const toggle = (id: string) =>
    setCollapsed((prev) => {
      const next = new Set(prev);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });

  return (
    <aside className="pane rail">
      <header className="pane-title with-action">
        <span>Repositories</span>
        <button className="icon-button" title="Scan the root folders again" onClick={onRescan}>
          ⟳
        </button>
      </header>
      {error && <p className="placeholder warn">{error}</p>}
      {!repos && !error && <p className="placeholder">Scanning…</p>}
      {repos && repos.length === 0 && <p className="placeholder">No repositories under the root folders.</p>}
      {repos && (
        <ul className="repo-list">
          {repos.map((repo) => {
            const main = repo.worktrees.find((w) => w.main);
            const linked = repo.worktrees.filter((w) => !w.main);
            const open = !collapsed.has(repo.id);
            return (
              <li key={repo.id} className={repo.submoduleOf ? "submodule" : undefined}>
                <div
                  className={repo.id === selectedId ? "repo-row selected" : "repo-row"}
                  title={repo.error ?? repo.path}
                  onClick={() => onSelect(repo)}
                >
                  <span
                    className={linked.length ? "chevron" : "chevron empty"}
                    onClick={(e) => {
                      e.stopPropagation();
                      if (linked.length) toggle(repo.id);
                    }}
                  >
                    {linked.length ? (open ? "▾" : "▸") : ""}
                  </span>
                  <span className="repo-name">
                    {repo.submoduleOf && <span className="marker">sub</span>}
                    {repo.name}
                  </span>
                  {repo.error ? (
                    <span className="branch warn">unreadable</span>
                  ) : main ? (
                    <>
                      <BranchLabel wt={main} />
                      <DirtyDot wt={main} />
                    </>
                  ) : (
                    <span className="branch detached">bare</span>
                  )}
                  {!open && linked.length > 0 && <span className="count">+{linked.length}</span>}
                </div>
                {open && linked.length > 0 && (
                  <ul className="worktree-list">
                    {linked.map((wt) => (
                      <li key={wt.path} className="worktree-row" title={worktreeTitle(wt)}>
                        <span className="wt-name">
                          {wt.name}
                          {wt.external && <span className="marker">ext</span>}
                          {wt.prunable && <span className="marker warn">gone</span>}
                        </span>
                        <BranchLabel wt={wt} />
                        <DirtyDot wt={wt} />
                      </li>
                    ))}
                  </ul>
                )}
              </li>
            );
          })}
        </ul>
      )}
    </aside>
  );
}
