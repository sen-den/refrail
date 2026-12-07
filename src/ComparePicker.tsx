import { useEffect, useMemo, useRef, useState } from "react";
import { RefIcon } from "./log/RefLabels";
import { compareBranches, loadFavorites, refColor } from "./branches";
import type { BranchRef, Identity, Repo } from "./types";

// "Compare with…": the other side of a comparison, picked from the repo's branches and tags in
// the branch tree's order, or a commit id typed in. The picked one is the left side (before),
// the branch the menu was opened on the right (after).

/** "between": every difference of the two trees; "compare": the right side's changes since it left the left. */
export type CompareKind = "between" | "compare";
const KIND_KEY = "compare.kind";

export function readCompareKind(): CompareKind {
  return localStorage.getItem(KIND_KEY) === "compare" ? "compare" : "between";
}

/** What was picked: a full ref or a commit id, and its short name. */
export type ComparePick = { rev: string; name: string };

type Props = {
  repo: Repo;
  refs: BranchRef[];
  me: Identity | null;
  /** The right side. */
  head: BranchRef;
  onPick: (base: ComparePick, kind: CompareKind) => void;
  onClose: () => void;
};

const SHOWN = 200;

export default function ComparePicker({ repo, refs, me, head, onPick, onClose }: Props) {
  const [query, setQuery] = useState("");
  const [kind, setKindState] = useState<CompareKind>(readCompareKind);
  const [active, setActive] = useState(0);
  const list = useRef<HTMLDivElement>(null);

  const ordered = useMemo(() => {
    const favorites = loadFavorites(repo.id);
    return refs
      .filter((r) => r.full !== head.full && (r.kind === "local" || r.kind === "remote" || r.kind === "tag") && !r.name.endsWith("/HEAD"))
      .sort((a, b) => compareBranches(a, b, favorites, me));
  }, [refs, head.full, repo.id, me]);

  const q = query.trim().toLowerCase();
  const typedCommit = /^[0-9a-f]{4,64}$/.test(q) ? q : null;
  const matches = useMemo(() => (q ? ordered.filter((r) => r.name.toLowerCase().includes(q)) : ordered), [ordered, q]);
  const items: ComparePick[] = useMemo(
    () => [
      ...(typedCommit ? [{ rev: typedCommit, name: typedCommit.slice(0, 8) }] : []),
      ...matches.slice(0, SHOWN).map((r) => ({ rev: r.full, name: r.name })),
    ],
    [typedCommit, matches],
  );
  const byFull = useMemo(() => new Map(ordered.map((r) => [r.full, r])), [ordered]);

  useEffect(() => setActive(0), [q]);
  useEffect(() => {
    list.current?.querySelector(".cp-row.active")?.scrollIntoView({ block: "nearest" });
  }, [active]);

  const setKind = (k: CompareKind) => {
    localStorage.setItem(KIND_KEY, k);
    setKindState(k);
  };
  const pick = (item: ComparePick | undefined) => {
    if (!item) return;
    onPick(item, kind);
    onClose();
  };

  return (
    <div className="modal-backdrop" onMouseDown={onClose}>
      <div className="modal op-dialog compare-picker" role="dialog" aria-label="Compare with" onMouseDown={(e) => e.stopPropagation()}>
        <header className="op-title">Compare {head.name} with…</header>
        <div className="op-body">
          <div className="cp-top">
            <div className="search-box cp-search">
              <input
                autoFocus
                value={query}
                placeholder="Branch, tag or commit id"
                spellCheck={false}
                onChange={(e) => setQuery(e.target.value)}
                onKeyDown={(e) => {
                  if (e.key === "ArrowDown" || e.key === "ArrowUp") {
                    e.preventDefault();
                    setActive((a) => Math.max(0, Math.min(items.length - 1, a + (e.key === "ArrowDown" ? 1 : -1))));
                  } else if (e.key === "Enter") {
                    e.preventDefault();
                    pick(items[active]);
                  } else if (e.key === "Escape") {
                    onClose();
                  }
                }}
              />
            </div>
            <div className="segmented small" role="group" aria-label="What to compare">
              <button
                className={kind === "between" ? "on" : ""}
                title="Every difference between the two, whatever happened on each side (git diff A B)"
                onClick={() => setKind("between")}
              >
                All differences
              </button>
              <button
                className={kind === "compare" ? "on" : ""}
                title={`Only ${head.name}'s changes since it left the other one (git diff A...B)`}
                onClick={() => setKind("compare")}
              >
                Since they parted
              </button>
            </div>
          </div>
          <div className="cp-list" ref={list}>
            {items.length === 0 && <p className="muted">Nothing matches; a commit id needs at least 4 of its characters.</p>}
            {items.map((item, i) => {
              const ref = byFull.get(item.rev);
              return (
                <button
                  key={item.rev}
                  className={i === active ? "cp-row active" : "cp-row"}
                  onMouseMove={() => setActive(i)}
                  onClick={() => pick(item)}
                >
                  {ref ? (
                    <>
                      <span className="bt-dot" style={{ background: refColor(ref.name, ref.kind) }} aria-hidden />
                      <RefIcon kind={ref.kind} />
                      <span className="cp-name">{ref.name}</span>
                      {ref.current && <span className="cp-note">checked out</span>}
                    </>
                  ) : (
                    <>
                      <span className="bt-dot" aria-hidden />
                      <span className="cp-name hash">{item.rev}</span>
                      <span className="cp-note">commit</span>
                    </>
                  )}
                </button>
              );
            })}
            {matches.length > SHOWN && <p className="muted">{matches.length - SHOWN} more; type to narrow them.</p>}
          </div>
        </div>
        <footer className="op-buttons">
          <span className="muted cp-hint">The one picked is the left side, {head.name} the right.</span>
          <span className="toolbar-gap" />
          <button className="apply secondary" onClick={onClose}>
            Cancel
          </button>
          <button className="apply" disabled={!items[active]} onClick={() => pick(items[active])}>
            Compare
          </button>
        </footer>
      </div>
    </div>
  );
}
