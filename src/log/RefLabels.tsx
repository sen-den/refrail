import type { RefKind, RefLabel } from "../types";

// Ref labels at the right end of a row's subject, grouped as JetBrains groups them: a local
// branch and its remote copies on the same commit read "origin & dev".

type Group = { text: string; icons: RefKind[]; title: string; current: boolean };

const MAX_GROUPS = 3;

export function groupRefs(refs: RefLabel[]): Group[] {
  const groups: Group[] = [];
  const used = new Set<RefLabel>();
  const remotes = refs.filter((r) => r.kind === "remote");
  const branchOf = (remote: RefLabel) => remote.name.slice(remote.name.indexOf("/") + 1);
  const remoteOf = (remote: RefLabel) => remote.name.slice(0, remote.name.indexOf("/"));

  for (const r of refs.filter((r) => r.kind === "head")) {
    groups.push({ text: r.name, icons: ["head"], title: "HEAD (detached)", current: true });
  }
  for (const local of refs.filter((r) => r.kind === "local")) {
    const mates = remotes.filter((r) => !used.has(r) && branchOf(r) === local.name);
    mates.forEach((m) => used.add(m));
    const title = [local.name, ...mates.map((m) => m.name)].join(", ") + (local.current ? " (current branch)" : "");
    groups.push(
      mates.length
        ? { text: `${mates.map(remoteOf).join(", ")} & ${local.name}`, icons: ["remote", "local"], title, current: local.current }
        : { text: local.name, icons: ["local"], title, current: local.current },
    );
  }
  for (const r of remotes.filter((r) => !used.has(r))) {
    groups.push({ text: r.name, icons: ["remote"], title: r.name, current: false });
  }
  for (const r of refs.filter((r) => r.kind === "tag" || r.kind === "other")) {
    groups.push({ text: r.name, icons: [r.kind], title: r.kind === "tag" ? `tag ${r.name}` : r.name, current: false });
  }
  // The current branch first, as JetBrains puts it.
  return groups.sort((a, b) => Number(b.current) - Number(a.current));
}

export function RefIcon({ kind }: { kind: RefKind }) {
  return (
    <svg className={`ref-icon ${kind}`} width="12" height="12" viewBox="0 0 12 12" aria-hidden>
      <path d="M1.4 6.4 6.4 1.4h4.2v4.2l-5 5Z" fill="none" stroke="currentColor" strokeWidth="1.1" strokeLinejoin="round" />
      <circle cx="8.4" cy="3.6" r="0.95" fill="currentColor" />
    </svg>
  );
}

export default function RefLabels({ refs }: { refs: RefLabel[] }) {
  if (refs.length === 0) return null;
  const groups = groupRefs(refs);
  const shown = groups.length > MAX_GROUPS ? groups.slice(0, MAX_GROUPS - 1) : groups;
  const hidden = groups.slice(shown.length);
  return (
    <span className="refs">
      {shown.map((g) => (
        <span key={g.title} className={g.current ? "ref current" : "ref"} title={g.title}>
          <span className="ref-icons">
            {g.icons.map((k, i) => (
              <RefIcon key={i} kind={k} />
            ))}
          </span>
          <span className="ref-text">{g.text}</span>
        </span>
      ))}
      {hidden.length > 0 && (
        <span className="ref more" title={hidden.map((g) => g.title).join("\n")}>
          +{hidden.length}
        </span>
      )}
    </span>
  );
}
