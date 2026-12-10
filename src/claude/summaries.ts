import { useSyncExternalStore } from "react";
import { invoke } from "@tauri-apps/api/core";
import type { Digest, Repo, Summary } from "../types";
import { claudeMeta } from "./meta";

// Claude summaries kept on their commits (phase 53). The runs under way live here, not in the
// Log, so a run outlives a switch to another repo; a counter per repo tells the Log to read its
// AI marks again; and the last run to finish says whether its popup should open.

/** A summary being asked for: its repo, the commit its mark will sit on, and how many commits. */
export type Run = { repoId: string; anchor: string; count: number };

/** The last run that finished, numbered so the Log acts on each once. */
export type Finished = { seq: number; repoId: string; summary: Summary | null; error: string | null };

let runs: Run[] = [];
let finished: Finished | null = null;
let seq = 0;
const versions = new Map<string, number>();
const listeners = new Set<() => void>();

function emit() {
  for (const l of listeners) l();
}

function subscribe(l: () => void) {
  listeners.add(l);
  return () => {
    listeners.delete(l);
  };
}

/** The repo's kept summaries changed: its marks are read again. */
export function bumpSummaries(repoId: string) {
  versions.set(repoId, (versions.get(repoId) ?? 0) + 1);
  emit();
}

export function useSummariesVersion(repoId: string): number {
  return useSyncExternalStore(subscribe, () => versions.get(repoId) ?? 0);
}

export function useRuns(): Run[] {
  return useSyncExternalStore(subscribe, () => runs);
}

export function useFinished(): Finished | null {
  return useSyncExternalStore(subscribe, () => finished);
}

/**
 * Summarizes commits with Claude: rows of a loaded view (`key`), or the commits themselves
 * (`oids`, the anchor first) to summarize a kept one again. A set kept before answers at once
 * unless `again`.
 */
export function summarize(
  repo: Repo,
  pick: { key: string; rows: number[] } | { oids: string[] },
  anchor: string,
  again: boolean,
) {
  const count = "rows" in pick ? pick.rows.length : pick.oids.length;
  const run: Run = { repoId: repo.id, anchor, count };
  runs = [...runs, run];
  emit();
  const args = "rows" in pick ? { key: pick.key, rows: pick.rows, oids: null } : { key: null, rows: null, oids: pick.oids };
  invoke<Summary>("claude_summarize", { id: repo.id, path: repo.path, name: repo.name, again, ...args })
    .then((summary) => {
      finished = { seq: ++seq, repoId: repo.id, summary, error: null };
      versions.set(repo.id, (versions.get(repo.id) ?? 0) + 1);
    })
    .catch((e) => {
      finished = { seq: ++seq, repoId: repo.id, summary: null, error: String(e) };
    })
    .finally(() => {
      runs = runs.filter((r) => r !== run);
      emit();
    });
}

/** "12 picked commits", "1 new commit from origin". */
export function coverage(s: { kind: string; count: number }): string {
  const n = s.count === 1 ? "1 commit" : `${s.count.toLocaleString("en-US")} commits`;
  return s.kind === "new" ? `${n} new from origin` : `${n} picked`;
}

/** The summary as Markdown, for pasting elsewhere. */
export function asMarkdown(s: Summary): string {
  const d: Digest = s.answer.value;
  const out: string[] = [`# ${d.headline}`, ""];
  for (const section of d.sections ?? []) {
    out.push(`## ${section.title}`, "");
    for (const p of section.points) out.push(`- ${p}`);
    if (section.commits?.length) out.push("", `Commits: ${section.commits.join(", ")}`);
    out.push("");
  }
  if (d.attention?.length) {
    out.push("## Worth your attention", "");
    for (const a of d.attention) out.push(`- ${a}`);
    out.push("");
  }
  out.push(`_${coverage({ kind: s.kind, count: s.oids.length })} · ${claudeMeta(s.answer)}_`);
  return out.join("\n");
}
