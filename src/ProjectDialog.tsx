import { useState } from "react";
import type { Project, Repo } from "./types";

/** What the dialog starts with: a new project from a repo, or one to edit. */
export type ProjectDraft = { name: string; picked: string[]; editing: string | null; note: string | null };

/**
 * The first part of a repo's name before ".", "-" or "_" ("ksu24" of "ksu24.back"), when another
 * repo shares it: such repos are offered as one project.
 */
export function namePrefix(repo: Repo, repos: Repo[]): string | null {
  const prefix = repo.name.split(/[.\-_]/)[0];
  if (!prefix || prefix === repo.name) return null;
  const sharing = repos.filter((r) => r.name.split(/[.\-_]/)[0] === prefix && r.name !== prefix);
  return sharing.length >= 2 ? prefix : null;
}

/** A new project started from a repo: the repos sharing its name prefix, checked, unless they are in a project already. */
export function draftFrom(repo: Repo, repos: Repo[], projects: Project[]): ProjectDraft {
  const prefix = namePrefix(repo, repos);
  const inProject = new Set(projects.flatMap((p) => p.repos));
  if (!prefix) return { name: repo.name, picked: [repo.id], editing: null, note: null };
  const group = repos.filter((r) => r.name.split(/[.\-_]/)[0] === prefix);
  const picked = group.filter((r) => r.id === repo.id || !inProject.has(r.id)).map((r) => r.id);
  return {
    name: prefix,
    picked,
    editing: null,
    note: `The repos named ${prefix}… are checked${picked.length < group.length ? " (but the ones in another project)" : ""}; uncheck the ones to leave out.`,
  };
}

/** The projects after saving the dialog: the picked repos leave other projects. */
function apply(projects: Project[], draft: ProjectDraft, name: string, picked: string[]): Project[] {
  const others = projects
    .filter((p) => p.name !== draft.editing)
    .map((p) => ({ ...p, repos: p.repos.filter((r) => !picked.includes(r)) }))
    .filter((p) => p.repos.length > 0);
  const project = { name, repos: picked };
  if (draft.editing === null) return [...others, project];
  // An edited project keeps its place.
  const at = projects.findIndex((p) => p.name === draft.editing);
  const before = projects.slice(0, at).map((p) => p.name);
  const index = others.filter((p) => before.includes(p.name)).length;
  return [...others.slice(0, index), project, ...others.slice(index)];
}

type Props = {
  /** The repos to pick from: every repo the rail shows. */
  repos: Repo[];
  projects: Project[];
  draft: ProjectDraft;
  /** The projects as they will be, and the project's (new) name. */
  onSave: (projects: Project[], name: string) => void;
  onClose: () => void;
};

/** Names a project and picks its repos. Kept in refrail's store. */
export default function ProjectDialog({ repos, projects, draft, onSave, onClose }: Props) {
  const [name, setName] = useState(draft.name);
  const [picked, setPicked] = useState<string[]>(draft.picked);
  const owner = new Map(projects.flatMap((p) => p.repos.map((r) => [r, p.name] as const)));
  const trimmed = name.trim();
  const clash = projects.some((p) => p.name !== draft.editing && p.name.toLowerCase() === trimmed.toLowerCase());
  const toggle = (id: string) => setPicked((p) => (p.includes(id) ? p.filter((x) => x !== id) : [...p, id]));
  // The picked repos first, so a long list shows its group at the top.
  const sorted = [...repos].sort((a, b) => Number(draft.picked.includes(b.id)) - Number(draft.picked.includes(a.id)));
  const ok = trimmed !== "" && !clash && picked.length > 0;
  return (
    <div className="modal-backdrop" onMouseDown={onClose}>
      <div className="modal op-dialog github-dialog" role="dialog" aria-label="Project" onMouseDown={(e) => e.stopPropagation()}>
        <header className="op-title">{draft.editing ? `Edit project ${draft.editing}` : "New project"}</header>
        <div className="op-body">
          <p className="muted">
            A project folds its repos under one name in the list, and its Stats count them together: one row per person across the repos, time
            and hotspots by repo, and one branch board. The Log stays per repo.
          </p>
          <label className="github-token">
            <span>Name</span>
            <input
              autoFocus
              value={name}
              maxLength={60}
              onChange={(e) => setName(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Enter" && ok) onSave(apply(projects, draft, trimmed, picked), trimmed);
                if (e.key === "Escape") onClose();
              }}
            />
          </label>
          {clash && <p className="op-error">There is a project of that name already.</p>}
          {draft.note && <p className="muted">{draft.note}</p>}
          <ul className="op-choices project-choices">
            {sorted.map((r) => {
              const in_ = owner.get(r.id);
              return (
                <li key={r.id}>
                  <label title={r.path}>
                    <input type="checkbox" checked={picked.includes(r.id)} onChange={() => toggle(r.id)} />
                    <span className="op-choice-name">{r.name}</span>
                    {in_ && in_ !== draft.editing && <span className="op-choice-detail">in {in_}; checking it moves it here</span>}
                  </label>
                </li>
              );
            })}
          </ul>
        </div>
        <footer className="op-buttons">
          <span className="muted">{picked.length === 1 ? "1 repo" : `${picked.length} repos`}</span>
          <span className="toolbar-gap" />
          <button className="apply secondary" onClick={onClose}>
            Cancel
          </button>
          <button className="apply" disabled={!ok} onClick={() => onSave(apply(projects, draft, trimmed, picked), trimmed)}>
            {draft.editing ? "Save" : "Create project"}
          </button>
        </footer>
      </div>
    </div>
  );
}
