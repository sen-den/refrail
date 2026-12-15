import type { DeployLabels, Deployed } from "../types";

// Deploy targets in the Log (phase 56): the commit of each target's newest successful
// deployment gets "◆ prod", several on one commit read "◆ prod & staging", and a deployment
// still running is drawn hollow on its own commit ("◇ staging").

/** Which targets the Log labels: every one, only the usual one, or none. */
export type EnvMode = "all" | "default" | "off";

/** A target on a commit. */
export type EnvMark = { target: string; d: Deployed; running: boolean };

/** "just now", "5 min ago", "3 h ago", "2 days ago". */
export function since(seconds: number, now = Date.now() / 1000): string {
  const minutes = Math.floor((now - seconds) / 60);
  if (minutes < 1) return "just now";
  if (minutes < 60) return `${minutes} min ago`;
  const hours = Math.floor(minutes / 60);
  if (hours < 24) return `${hours} h ago`;
  const days = Math.floor(hours / 24);
  return days === 1 ? "a day ago" : `${days} days ago`;
}

/** The marks of each commit, the usual target first on its commit. */
export function envMarks(labels: DeployLabels | null, mode: EnvMode): Map<string, EnvMark[]> {
  const by = new Map<string, EnvMark[]>();
  if (!labels || mode === "off") return by;
  const wanted = (t: string) => mode === "all" || t === labels.default;
  const add = (m: EnvMark) => {
    const key = m.d.commit.toLowerCase();
    by.set(key, [...(by.get(key) ?? []), m]);
  };
  for (const d of labels.environments.deployed) if (wanted(d.target)) add({ target: d.target, d, running: false });
  for (const d of labels.environments.running) if (wanted(d.target)) add({ target: d.target, d, running: true });
  for (const marks of by.values()) marks.sort((a, b) => Number(b.target === labels.default) - Number(a.target === labels.default));
  return by;
}

/** A re-read of the newest page over what was shown: a target it names moves, the others stay. */
export function mergeEnv(old: DeployLabels, fresh: DeployLabels): DeployLabels {
  const named = new Set(fresh.environments.deployed.map((d) => d.target));
  return {
    ...fresh,
    environments: {
      deployed: [...fresh.environments.deployed, ...old.environments.deployed.filter((d) => !named.has(d.target))],
      running: fresh.environments.running,
      history: [...new Set([...fresh.environments.history, ...old.environments.history])],
    },
  };
}

function line(m: EnvMark): string {
  return m.running
    ? `${m.target}: deployment running, pipeline ${m.d.number}, started by ${m.d.author || "someone"}`
    : `${m.target}: deployed ${since(m.d.when)} by ${m.d.author || "someone"}, pipeline ${m.d.number}`;
}

/** The labels of one commit: the targets it is on, then the deployments running to it. */
export default function EnvLabels({ marks }: { marks: EnvMark[] }) {
  const on = marks.filter((m) => !m.running);
  const going = marks.filter((m) => m.running);
  return (
    <>
      {on.length > 0 && (
        <span className="ref env" title={on.map(line).join("\n")}>
          <span className="env-mark" aria-hidden>
            ◆
          </span>
          <span className="ref-text">{on.map((m) => m.target).join(" & ")}</span>
        </span>
      )}
      {going.length > 0 && (
        <span className="ref env running" title={going.map(line).join("\n")}>
          <span className="env-mark" aria-hidden>
            ◇
          </span>
          <span className="ref-text">{going.map((m) => m.target).join(" & ")}</span>
        </span>
      )}
    </>
  );
}
