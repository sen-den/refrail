import { invoke } from "@tauri-apps/api/core";

/**
 * The rail's arrangement, each a list of ids or names by key: kept in refrail's store, not the
 * webview's storage, which loses its last writes when refrail quits or an update replaces it.
 * Saved on every change, read once before the first draw.
 */
let lists: Record<string, string[]> = {};

/** Reads the kept lists; main.tsx waits for it, so the rail is first drawn as it was left. */
export async function loadRailLists(): Promise<void> {
  try {
    lists = await invoke<Record<string, string[]>>("rail_lists");
  } catch {
    // Nothing kept, then.
    return;
  }
  // What the webview's storage still holds from before goes to the store once.
  const old = MOVED.filter((key) => !lists[key] && localStorage.getItem(key) !== null);
  for (const key of old) saveRailList(key, railList(key));
}

/** The rail's keys that lived in the webview's storage before the store kept them. */
const MOVED = ["refrail.pinned", "refrail.projects.folded", "refrail.worktrees.open", "refrail.repos.order"];

/** The kept list; before the store had it, what the webview's storage still holds under `key`. */
export function railList(key: string): string[] {
  if (lists[key]) return lists[key];
  try {
    const saved = JSON.parse(localStorage.getItem(key) ?? "[]");
    return Array.isArray(saved) ? saved.filter((x) => typeof x === "string") : [];
  } catch {
    return [];
  }
}

/** Keeps the list in the store, and stops reading the webview's copy. */
export function saveRailList(key: string, list: string[]): void {
  lists = { ...lists, [key]: list };
  localStorage.removeItem(key);
  invoke("save_rail_lists", { lists }).catch(() => {});
}
