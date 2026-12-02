// Dates the way the JetBrains log shows them: "Today 20:44", "Yesterday 13:29",
// then "2026-11-26 23:31", in local time.

const pad = (n: number) => String(n).padStart(2, "0");

export function isoDate(d: Date): string {
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}`;
}

export function clock(d: Date): string {
  return `${pad(d.getHours())}:${pad(d.getMinutes())}`;
}

function dayStart(d: Date): number {
  return new Date(d.getFullYear(), d.getMonth(), d.getDate()).getTime();
}

export function logDate(seconds: number, now: Date = new Date()): string {
  const d = new Date(seconds * 1000);
  const days = Math.round((dayStart(now) - dayStart(d)) / 86_400_000);
  if (days === 0) return `Today ${clock(d)}`;
  if (days === 1) return `Yesterday ${clock(d)}`;
  return `${isoDate(d)} ${clock(d)}`;
}

/** "2026-11-26 at 16:42", as the details pane writes it. */
export function detailDate(seconds: number): string {
  const d = new Date(seconds * 1000);
  return `${isoDate(d)} at ${clock(d)}`;
}

export const isWindows = navigator.userAgent.includes("Windows");

/** A repo-relative path with the platform's separator, as JetBrains shows it. */
export function displayPath(path: string): string {
  return isWindows ? path.split("/").join("\\") : path;
}

/**
 * The width of a table cell's bar for a fraction of the biggest value. It scales within the
 * room the cell leaves beside its number (44px), so every bar keeps its proportion.
 */
export function barWidth(fraction: number): string {
  return `calc((100% - 44px) * ${Math.max(0, Math.min(1, fraction))})`;
}
