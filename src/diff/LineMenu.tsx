import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import type { DiffSpec, FileDiff, GithubRepo } from "../types";
import { sectionFiles } from "./blame";
import { githubLineLink, pathLine, pickedText, type LinePick } from "./links";

// The menu of a right-click on a line number: a GitHub link to the picked lines at their side's
// commit, `path:line`, or the lines' text.

type Props = {
  repoPath: string;
  spec: DiffSpec;
  diff: FileDiff;
  pick: LinePick;
  github: GithubRepo | null;
  /** Opens the picked lines' history at their side's commit; none where that is not offered. */
  onLineHistory: ((path: string, rev: string, from: number, to: number) => void) | null;
  x: number;
  y: number;
  onClose: () => void;
};

type Sides = [string | null, string | null][];

export default function LineMenu({ repoPath, spec, diff, pick, github, onLineHistory, x, y, onClose }: Props) {
  const [commit, setCommit] = useState<string | null | undefined>(undefined);
  const [pushed, setPushed] = useState<boolean | null>(null);
  const [error, setError] = useState<string | null>(null);
  const sections = sectionFiles(diff);
  const file = sections[pick.section];
  const path = (pick.side === "left" ? (file?.oldPath ?? file?.newPath) : (file?.newPath ?? file?.oldPath)) ?? "";
  const lines = pickedText(diff, pick);
  const range = pick.from === pick.to ? `line ${pick.from}` : `lines ${pick.from}–${pick.to}`;

  useEffect(() => {
    if (!github && !onLineHistory) return;
    let cancelled = false;
    invoke<Sides>("diff_sides", { path: repoPath, spec, sections })
      .then((sides) => {
        if (cancelled) return;
        const oid = sides[pick.section]?.[pick.side === "left" ? 0 : 1] ?? null;
        setCommit(oid);
        if (oid && github) invoke<boolean>("commit_on_origin", { path: repoPath, oid }).then((p) => !cancelled && setPushed(p));
      })
      .catch((e) => !cancelled && setError(String(e)));
    return () => {
      cancelled = true;
    };
    // Read once for the menu as opened.
  }, []); // eslint-disable-line react-hooks/exhaustive-deps

  useEffect(() => {
    const close = () => onClose();
    const escape = (e: KeyboardEvent) => e.key === "Escape" && onClose();
    document.addEventListener("mousedown", close);
    document.addEventListener("keydown", escape);
    window.addEventListener("blur", close);
    return () => {
      document.removeEventListener("mousedown", close);
      document.removeEventListener("keydown", escape);
      window.removeEventListener("blur", close);
    };
  }, [onClose]);

  const copy = (text: string) => {
    navigator.clipboard.writeText(text);
    onClose();
  };
  const link = github && commit ? githubLineLink(github, commit, path, pick.from, pick.to) : null;
  const left = Math.min(x, window.innerWidth - 330);
  return (
    <div className="context-menu line-menu" style={{ left, top: y }} onMouseDown={(e) => e.stopPropagation()}>
      {github && (
        <>
          <button
            className="menu-item"
            disabled={!link}
            title={link ?? (error ? `The commit could not be read: ${error}` : commit === null ? "This side has no commit" : "Reading the commit…")}
            onClick={() => link && copy(link)}
          >
            Copy GitHub link to {range}
          </button>
          {pushed === false && <div className="menu-note">Not on origin yet: the link opens once the commit is pushed.</div>}
        </>
      )}
      {onLineHistory && (
        <button
          className="menu-item"
          disabled={!commit}
          title={
            commit
              ? `The commits that changed ${range} of ${path} as they are at ${commit.slice(0, 8)} (git log -L)`
              : error
                ? `The commit could not be read: ${error}`
                : commit === null
                  ? "This side has no commit"
                  : "Reading the commit…"
          }
          onClick={() => {
            if (!commit) return;
            onLineHistory(path, commit, pick.from, pick.to);
            onClose();
          }}
        >
          History of {pick.from === pick.to ? "this line" : "these lines"}
        </button>
      )}
      <button className="menu-item" title={pathLine(path, pick.from, pick.to)} onClick={() => copy(pathLine(path, pick.from, pick.to))}>
        Copy path:line
      </button>
      <button className="menu-item" disabled={lines.length === 0} onClick={() => copy(lines.join("\n"))}>
        {lines.length > 1 ? `Copy ${lines.length} lines` : "Copy line"}
      </button>
    </div>
  );
}
