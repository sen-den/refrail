import type { Answered } from "../types";

/** "sonnet · 34 s · $0.04 · today 10:48": what an answer was, when, and what it cost. */
export function claudeMeta(a: Answered<unknown>): string {
  const parts: string[] = [];
  if (a.model) parts.push(a.model.replace(/^claude-/, ""));
  if (a.ms) parts.push(a.ms >= 1000 ? `${Math.round(a.ms / 1000)} s` : `${a.ms} ms`);
  if (a.costUsd) parts.push(`$${a.costUsd.toFixed(a.costUsd < 0.1 ? 3 : 2)}`);
  if (a.at) {
    const d = new Date(a.at);
    const today = new Date().toDateString() === d.toDateString();
    const time = `${String(d.getHours()).padStart(2, "0")}:${String(d.getMinutes()).padStart(2, "0")}`;
    parts.push(today ? `today ${time}` : `${d.toISOString().slice(0, 10)} ${time}`);
  }
  return parts.join(" · ");
}
