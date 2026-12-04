import { openUrl } from "@tauri-apps/plugin-opener";
import type { Ci, CiState, GithubRepo } from "./types";

// GitHub pieces shared by the log, the branch board and the status bar. A CI state always shows
// as an icon with words in its tooltip, never as color alone.

const MARK: Record<CiState, { icon: string; word: string }> = {
  success: { icon: "✓", word: "passed" },
  failure: { icon: "✗", word: "failed" },
  pending: { icon: "●", word: "running" },
};

export function repoUrl(repo: GithubRepo): string {
  return `https://github.com/${repo.owner}/${repo.name}`;
}

export function commitUrl(repo: GithubRepo, oid: string): string {
  return `${repoUrl(repo)}/commit/${oid}`;
}

/** "CI failed: tests ✗, lint ●; build ✓", one check per line. */
export function ciSummary(ci: Ci): string {
  const head = `CI ${MARK[ci.state].word}`;
  const lines = ci.checks.map((c) => `${MARK[c.state].icon} ${c.name}: ${MARK[c.state].word}`);
  if (ci.total > ci.checks.length) lines.push(`… and ${ci.total - ci.checks.length} more`);
  return [head, ...lines].join("\n");
}

/** A CI state's icon and word: "●" and "running". */
export function ciMark(state: CiState): { icon: string; word: string } {
  return MARK[state];
}

/**
 * Where a click on a CI mark goes: the first failing check's own page, else the first running
 * one's (a pipeline, say), else the commit's page, which lists them all.
 */
function ciTarget(ci: Ci, repo: GithubRepo, oid: string): { url: string; what: string } {
  const first = (state: CiState) => ci.checks.find((c) => c.state === state && c.url);
  const check = first("failure") ?? first("pending");
  return check?.url ? { url: check.url, what: check.name } : { url: commitUrl(repo, oid), what: "the commit on GitHub" };
}

export function open(url: string) {
  openUrl(url).catch(() => {});
}

/** A CI mark; clicking it opens the failing or running check, or the commit on GitHub. */
export function CiMark({ ci, repo, oid }: { ci: Ci; repo: GithubRepo; oid: string }) {
  const target = ciTarget(ci, repo, oid);
  return (
    <button
      className={`ci-mark ${ci.state}`}
      title={`${ciSummary(ci)}\n\nClick to open ${target.what}`}
      aria-label={`CI ${MARK[ci.state].word}`}
      onMouseDown={(e) => e.stopPropagation()}
      onClick={(e) => {
        e.stopPropagation();
        open(target.url);
      }}
    >
      {MARK[ci.state].icon}
    </button>
  );
}
