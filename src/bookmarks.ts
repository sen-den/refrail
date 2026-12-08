import { useSyncExternalStore } from "react";

// Bookmarks on commits, as JetBrains' bookmarks and Vim's marks: a repo's commit by its id, with
// a letter or digit (its mnemonic) or none, and its subject as it was when bookmarked. Kept per
// repo in the webview's storage; every view showing them redraws when one changes.

export type Bookmark = { oid: string; mark: string | null; subject: string; at: number };

/** The marks a bookmark can have, in the order a prompt shows them. */
export const MARKS = "1234567890ABCDEFGHIJKLMNOPQRSTUVWXYZ";

const NONE: Bookmark[] = [];
const keyOf = (repoId: string) => `bookmarks.${repoId}`;
const cache = new Map<string, Bookmark[]>();
const listeners = new Set<() => void>();

function valid(b: unknown): b is Bookmark {
  const o = b as Bookmark;
  return !!o && typeof o.oid === "string" && /^[0-9a-f]{40,64}$/.test(o.oid) && (o.mark === null || (typeof o.mark === "string" && MARKS.includes(o.mark)));
}

export function bookmarks(repoId: string): Bookmark[] {
  let list = cache.get(repoId);
  if (!list) {
    try {
      const saved: unknown = JSON.parse(localStorage.getItem(keyOf(repoId)) ?? "[]");
      list = Array.isArray(saved) ? saved.filter(valid).map((b) => ({ ...b, subject: typeof b.subject === "string" ? b.subject : "" })) : [];
    } catch {
      list = [];
    }
    cache.set(repoId, list);
  }
  return list;
}

function save(repoId: string, list: Bookmark[]) {
  cache.set(repoId, list);
  localStorage.setItem(keyOf(repoId), JSON.stringify(list));
  for (const l of listeners) l();
}

/** A key as a mark: a letter (upper case) or a digit, or null. With another layout's letter, the key's place says which. */
export function markOf(key: string, code = ""): string | null {
  const k = key.toUpperCase();
  if (k.length === 1 && MARKS.includes(k)) return k;
  const placed = /^(?:Key([A-Z])|Digit([0-9]))$/.exec(code);
  return placed ? (placed[1] ?? placed[2]) : null;
}

/** F11: the commit bookmarked, or no longer. */
export function toggleBookmark(repoId: string, oid: string, subject: string) {
  const list = bookmarks(repoId);
  save(repoId, list.some((b) => b.oid === oid) ? list.filter((b) => b.oid !== oid) : [...list, { oid, mark: null, subject, at: Date.now() }]);
}

/** The commit bookmarked with `mark`; a commit that had the mark keeps its bookmark without it. */
export function setMark(repoId: string, oid: string, mark: string, subject: string) {
  const known = bookmarks(repoId).find((b) => b.oid === oid)?.subject ?? "";
  const list = bookmarks(repoId)
    .map((b) => (b.mark === mark ? { ...b, mark: null } : b))
    .filter((b) => b.oid !== oid);
  save(repoId, [...list, { oid, mark, subject: subject || known, at: Date.now() }]);
}

export function removeBookmark(repoId: string, oid: string) {
  save(
    repoId,
    bookmarks(repoId).filter((b) => b.oid !== oid),
  );
}

/** A bookmark's subject, once read from the repo. */
export function setSubject(repoId: string, oid: string, subject: string) {
  const list = bookmarks(repoId);
  if (list.some((b) => b.oid === oid && b.subject !== subject)) save(repoId, list.map((b) => (b.oid === oid ? { ...b, subject } : b)));
}

export function byMark(repoId: string, mark: string): Bookmark | undefined {
  return bookmarks(repoId).find((b) => b.mark === mark);
}

/** The repo's bookmarks, marked ones first by mark, then the rest oldest first. */
export function sorted(list: readonly Bookmark[]): Bookmark[] {
  return [...list].sort((a, b) => (a.mark && b.mark ? MARKS.indexOf(a.mark) - MARKS.indexOf(b.mark) : a.mark ? -1 : b.mark ? 1 : a.at - b.at));
}

export function useBookmarks(repoId: string | null | undefined): Bookmark[] {
  return useSyncExternalStore(
    (l) => {
      listeners.add(l);
      return () => listeners.delete(l);
    },
    () => (repoId ? bookmarks(repoId) : NONE),
  );
}
