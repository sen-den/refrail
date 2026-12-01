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

/** Where a click on a CI mark goes: the first failing check, else the commit's page. */
export function ciTarget(ci: Ci, repo: GithubRepo, oid: string): string {
  const failing = ci.checks.find((c) => c.state === "failure" && c.url);
  return failing?.url ?? commitUrl(repo, oid);
}

export function open(url: string) {
  openUrl(url).catch(() => {});
}

/** A CI mark; clicking it opens the failing check or the commit on GitHub. */
export function CiMark({ ci, repo, oid }: { ci: Ci; repo: GithubRepo; oid: string }) {
  return (
    <button
      className={`ci-mark ${ci.state}`}
      title={`${ciSummary(ci)}\n\nClick to open it on GitHub`}
      aria-label={`CI ${MARK[ci.state].word}`}
      onMouseDown={(e) => e.stopPropagation()}
      onClick={(e) => {
        e.stopPropagation();
        open(ciTarget(ci, repo, oid));
      }}
    >
      {MARK[ci.state].icon}
    </button>
  );
}
