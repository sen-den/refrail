import { useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { markOf, MARKS, removeBookmark, setSubject, sorted, type Bookmark } from "../bookmarks";
import type { CommitDetails, Repo } from "../types";

// The bookmark dialogs: the mark prompt (Ctrl+F11 or m to give the selected commit a letter or
// digit, ' to go to one) and the repo's list (Shift+F11).

/** Waits for a letter or digit: the mark to give, or the bookmark to go to. */
export function MarkPrompt({ mode, oid, list, onPick, onClose }: {
  mode: "set" | "go";
  /** The commit being marked. */
  oid?: string;
  list: readonly Bookmark[];
  onPick: (mark: string) => void;
  onClose: () => void;
}) {
  const used = new Map(list.filter((b) => b.mark).map((b) => [b.mark!, b]));
  const usable = (m: string) => mode === "set" || used.has(m);
  const latest = useRef({ onPick, onClose, usable });
  latest.current = { onPick, onClose, usable };
  useEffect(() => {
    const key = (e: KeyboardEvent) => {
      if (e.ctrlKey || e.metaKey || e.altKey) return;
      e.preventDefault();
      e.stopPropagation();
      const m = markOf(e.key, e.code);
      if (e.key === "Escape") latest.current.onClose();
      else if (m && latest.current.usable(m)) latest.current.onPick(m);
    };
    window.addEventListener("keydown", key, true);
    return () => window.removeEventListener("keydown", key, true);
  }, []);
  return (
    <div className="modal-backdrop" onMouseDown={onClose}>
      <div className="modal op-dialog mark-prompt" role="dialog" aria-label="Bookmark mnemonic" onMouseDown={(e) => e.stopPropagation()}>
        <header className="op-title">
          {mode === "set" ? `Bookmark ${oid?.slice(0, 8)} with a letter or digit` : "Go to the bookmark with a letter or digit"}
        </header>
        <div className="op-body">
          <div className="mark-grid">
            {[...MARKS].map((m) => {
              const b = used.get(m);
              return (
                <button
                  key={m}
                  className={b ? (b.oid === oid ? "mark-key used this" : "mark-key used") : "mark-key"}
                  disabled={!usable(m)}
                  title={b ? `${b.oid.slice(0, 8)} ${b.subject}` : mode === "set" ? "Free" : "No bookmark"}
                  onClick={() => onPick(m)}
                >
                  {m}
                </button>
              );
            })}
          </div>
          <p className="muted">
            {mode === "set"
              ? "A mark already in use moves to this commit. Esc to cancel."
              : list.some((b) => b.mark)
                ? "Esc to cancel. Ctrl+1 … Ctrl+9 go to a digit's bookmark at once."
                : "No bookmark has a letter or digit yet: Ctrl+F11 or m gives the selected commit one."}
          </p>
        </div>
      </div>
    </div>
  );
}

/** Shift+F11: the repo's bookmarks, each opened in the Log; one whose commit is gone says so. */
export function BookmarkList({ repo, list, onJump, onClose }: {
  repo: Repo;
  list: readonly Bookmark[];
  onJump: (oid: string, name: string) => void;
  onClose: () => void;
}) {
  const rows = sorted(list);
  const [at, setAt] = useState(0);
  const [gone, setGone] = useState<Set<string> | null>(null);
  const box = useRef<HTMLDivElement>(null);
  useEffect(() => box.current?.focus(), []);

  // Which commits the repo still has (a rewritten branch drops them), and the subjects not yet read.
  const oids = list.map((b) => b.oid).join(",");
  useEffect(() => {
    let cancelled = false;
    const all = oids ? oids.split(",") : [];
    const chunks: string[][] = [];
    for (let i = 0; i < all.length; i += 50) chunks.push(all.slice(i, i + 50));
    Promise.all(chunks.map((ids) => invoke<(string | null)[]>("commit_resolve", { path: repo.path, ids })))
      .then((answers) => {
        if (cancelled) return;
        const found = answers.flat();
        const missing = new Set(all.filter((_, i) => !found[i]));
        setGone(missing);
        const unread = list.filter((b) => !b.subject && !missing.has(b.oid)).map((b) => b.oid);
        if (unread.length > 0)
          invoke<CommitDetails[]>("commit_details", { path: repo.path, oids: unread.slice(0, 50) })
            .then((ds) => ds.forEach((d) => setSubject(repo.id, d.oid, d.message.split("\n")[0])))
            .catch(() => {});
      })
      .catch(() => !cancelled && setGone(new Set()));
    return () => {
      cancelled = true;
    };
  }, [oids, repo.path, repo.id]); // eslint-disable-line react-hooks/exhaustive-deps

  const open = (b: Bookmark | undefined) => {
    if (!b || gone?.has(b.oid)) return;
    onClose();
    onJump(b.oid, b.mark ? `bookmark ${b.mark}` : b.oid.slice(0, 8));
  };
  const remove = (b: Bookmark | undefined) => {
    if (!b) return;
    removeBookmark(repo.id, b.oid);
    setAt((i) => Math.max(0, Math.min(i, rows.length - 2)));
  };

  return (
    <div className="modal-backdrop" onMouseDown={onClose}>
      <div className="modal op-dialog bookmark-list" role="dialog" aria-label="Bookmarks" onMouseDown={(e) => e.stopPropagation()}>
        <header className="op-title">Bookmarks in {repo.name}</header>
        <div
          className="op-body bm-rows"
          ref={box}
          tabIndex={0}
          onKeyDown={(e) => {
            if (e.key === "ArrowDown" || e.key === "ArrowUp") {
              e.preventDefault();
              setAt((i) => Math.max(0, Math.min(rows.length - 1, i + (e.key === "ArrowDown" ? 1 : -1))));
            } else if (e.key === "Enter") {
              e.preventDefault();
              open(rows[at]);
            } else if (e.key === "Delete") {
              e.preventDefault();
              remove(rows[at]);
            } else if (e.key === "Escape") {
              e.preventDefault();
              e.stopPropagation();
              onClose();
            }
          }}
        >
          {rows.length === 0 && <p className="muted">No bookmarks yet. In the Log, F11 bookmarks the selected commit, and Ctrl+F11 or m gives it a letter or digit.</p>}
          {rows.map((b, i) => {
            const lost = gone?.has(b.oid);
            return (
              <div key={b.oid} className={i === at ? "bm-row selected" : "bm-row"} onMouseMove={() => i !== at && setAt(i)} onClick={() => open(b)}>
                <span className="bm">{b.mark ?? "★"}</span>
                <span className="hash">{b.oid.slice(0, 8)}</span>
                <span className="bm-subject">{b.subject || "…"}</span>
                {lost && (
                  <span className="bm-gone" title="The repo no longer has this commit: the branch that had it was rewritten or deleted">
                    gone
                  </span>
                )}
                <button
                  className="tool-icon"
                  title="Remove the bookmark (Delete)"
                  onClick={(e) => {
                    e.stopPropagation();
                    remove(b);
                  }}
                >
                  ×
                </button>
              </div>
            );
          })}
        </div>
        <footer className="op-buttons">
          <span className="muted">↑↓ and Enter to go, Delete to remove</span>
          <span className="toolbar-gap" />
          <button className="apply" onClick={onClose}>
            Close
          </button>
        </footer>
      </div>
    </div>
  );
}
