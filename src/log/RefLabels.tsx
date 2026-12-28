import type React from "react";
import { rankKey, refColor, unpushedText, type BranchRanks } from "../branches";
import type { RefKind, RefLabel } from "../types";
import EnvLabels, { type EnvMark } from "./EnvLabels";

// Ref labels at the right end of a row's subject, grouped as JetBrains groups them: a local
// branch and its remote copies on the same commit read "origin & dev".

/** A label: one ref, or a local branch with its remote copies. `refs`: the first is the branch. */
type Group = { text: string; icons: RefKind[]; title: string; current: boolean; refs: RefLabel[] };

const MAX_GROUPS = 3;
/** Labels shown in the compact view, where most are only icons. */
const MAX_COMPACT = 8;

/**
 * The labels of a row, the ones that matter first, so "+N" hides the least: the current branch,
 * then the branches in the branch tree's order (origin's trunks, local trunks, favorites, yours,
 * newest), then tags.
 */
export function groupRefs(refs: RefLabel[], ranks?: BranchRanks): Group[] {
  const groups: Group[] = [];
  const used = new Set<RefLabel>();
  const remotes = refs.filter((r) => r.kind === "remote");
  const branchOf = (remote: RefLabel) => remote.name.slice(remote.name.indexOf("/") + 1);
  const remoteOf = (remote: RefLabel) => remote.name.slice(0, remote.name.indexOf("/"));

  for (const r of refs.filter((r) => r.kind === "head")) {
    groups.push({ text: r.name, icons: ["head"], title: "HEAD (detached)", current: true, refs: [r] });
  }
  for (const local of refs.filter((r) => r.kind === "local")) {
    const mates = remotes.filter((r) => !used.has(r) && branchOf(r) === local.name);
    mates.forEach((m) => used.add(m));
    const title = [local.name, ...mates.map((m) => m.name)].join(", ") + (local.current ? " (current branch)" : "");
    groups.push(
      mates.length
        ? { text: `${mates.map(remoteOf).join(", ")} & ${local.name}`, icons: ["remote", "local"], title, current: local.current, refs: [local, ...mates] }
        : { text: local.name, icons: ["local"], title, current: local.current, refs: [local] },
    );
  }
  for (const r of remotes.filter((r) => !used.has(r))) {
    groups.push({ text: r.name, icons: ["remote"], title: r.name, current: false, refs: [r] });
  }
  for (const r of refs.filter((r) => r.kind === "tag" || r.kind === "other")) {
    groups.push({ text: r.name, icons: [r.kind], title: r.kind === "tag" ? `tag ${r.name}` : r.name, current: false, refs: [r] });
  }
  const rank = (g: Group) => {
    if (g.icons[0] === "tag" || g.icons[0] === "other") return Number.MAX_SAFE_INTEGER;
    // A branch the tree does not know yet stands after those it does.
    return Math.min(...g.refs.map((r) => ranks?.get(rankKey(r))?.place ?? Number.MAX_SAFE_INTEGER - 1));
  };
  return groups.sort((a, b) => Number(b.current) - Number(a.current) || rank(a) - rank(b));
}

export function RefIcon({ kind }: { kind: RefKind }) {
  return (
    <svg className={`ref-icon ${kind}`} width="12" height="12" viewBox="0 0 12 12" aria-hidden>
      <path d="M1.4 6.4 6.4 1.4h4.2v4.2l-5 5Z" fill="none" stroke="currentColor" strokeWidth="1.1" strokeLinejoin="round" />
      <circle cx="8.4" cy="3.6" r="0.95" fill="currentColor" />
    </svg>
  );
}

export default function RefLabels({
  refs,
  onMenu,
  tagNames = true,
  compact = false,
  env,
  ranks,
}: {
  refs: RefLabel[];
  /** The branch tree's order. */
  ranks?: BranchRanks;
  /** A right-click on a label: its refs, the branch first. */
  onMenu?: (e: React.MouseEvent, refs: RefLabel[]) => void;
  /** Tags with their names (else the icon, the name on hover). */
  tagNames?: boolean;
  /** Only the first label with its name, the others as icons. */
  compact?: boolean;
  /** Deploy targets on this commit (phase 56), drawn before the branches. */
  env?: EnvMark[];
}) {
  if (refs.length === 0 && !env?.length) return null;
  const groups = groupRefs(refs, ranks);
  const most = compact ? MAX_COMPACT : MAX_GROUPS;
  const shown = groups.length > most ? groups.slice(0, most - 1) : groups;
  const named = (g: Group, i: number) => !(compact && i > 0) && (tagNames || g.icons[0] !== "tag");
  const hidden = groups.slice(shown.length);
  return (
    <span className="refs">
      {env && env.length > 0 && <EnvLabels marks={env} />}
      {shown.map((g, i) => {
        const unpushed = ranks?.get(rankKey(g.refs[0]))?.unpushed ?? 0;
        return (
          <span
            key={g.title}
            className={`ref${g.current ? " current" : ""}${unpushed ? " unpushed" : ""}`}
            title={`${g.title}${unpushed ? `\n${unpushedText(unpushed)}` : ""}\nRight-click: the branch menu (highlight, hide, finalize…)`}
            onContextMenu={
              onMenu &&
              ((e) => {
                e.preventDefault();
                e.stopPropagation();
                onMenu(e, g.refs);
              })
            }
          >
            <span className="ref-icons" style={{ color: refColor(g.refs[0].name, g.refs[0].kind) }}>
              {g.icons.map((k, i) => (
                <RefIcon key={i} kind={k} />
              ))}
            </span>
            {named(g, i) && <span className="ref-text">{g.text}</span>}
            {unpushed > 0 && <span className="ref-ahead">↑{unpushed}</span>}
          </span>
        );
      })}
      {hidden.length > 0 && (
        <span className="ref more" title={hidden.map((g) => g.title).join("\n")}>
          +{hidden.length}
        </span>
      )}
    </span>
  );
}
