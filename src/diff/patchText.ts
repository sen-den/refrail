import type { FileDiff } from "../types";

// A diff tab's file as patch text again, for "Copy diff": the hunks the viewer holds, written
// back in git's unified format. A selection with gaps gives one patch per commit, each under a
// comment naming it, in order, which `git apply` takes one after another.

export function patchText(diff: FileDiff): string {
  const out: string[] = [];
  for (const section of diff.sections) {
    if (diff.sections.length > 1 && section.oid) out.push(`# ${section.oid.slice(0, 8)} ${section.subject ?? ""}`.trimEnd());
    for (const p of section.patches) {
      const a = p.oldPath ?? p.newPath ?? "";
      const b = p.newPath ?? p.oldPath ?? "";
      out.push(`diff --git a/${a} b/${b}`);
      if (p.binary) {
        out.push(`Binary files ${p.oldPath ? `a/${a}` : "/dev/null"} and ${p.newPath ? `b/${b}` : "/dev/null"} differ`);
        continue;
      }
      if (p.hunks.length === 0) continue;
      out.push(`--- ${p.oldPath ? `a/${p.oldPath}` : "/dev/null"}`);
      out.push(`+++ ${p.newPath ? `b/${p.newPath}` : "/dev/null"}`);
      for (const h of p.hunks) {
        out.push(h.header);
        for (const l of h.lines) out.push(`${l.kind}${l.text}`);
      }
    }
  }
  return out.length ? `${out.join("\n")}\n` : "";
}
