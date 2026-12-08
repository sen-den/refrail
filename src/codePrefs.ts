import { useSyncExternalStore } from "react";

// How code is drawn in the diffs and the Files tab, set in Appearance: syntax colors (on unless
// turned off) and whitespace shown as dots and arrows (off unless turned on). Kept in this
// window's storage; every viewer redraws when one changes.

export type CodePrefs = { syntax: boolean; whitespace: boolean };

const SYNTAX_KEY = "code.syntax";
const WHITESPACE_KEY = "code.whitespace";

let prefs: CodePrefs = {
  syntax: localStorage.getItem(SYNTAX_KEY) !== "0",
  whitespace: localStorage.getItem(WHITESPACE_KEY) === "1",
};
const listeners = new Set<() => void>();

export function setCodePrefs(change: Partial<CodePrefs>) {
  prefs = { ...prefs, ...change };
  localStorage.setItem(SYNTAX_KEY, prefs.syntax ? "1" : "0");
  localStorage.setItem(WHITESPACE_KEY, prefs.whitespace ? "1" : "0");
  for (const l of listeners) l();
}

export function useCodePrefs(): CodePrefs {
  return useSyncExternalStore(
    (l) => {
      listeners.add(l);
      return () => listeners.delete(l);
    },
    () => prefs,
  );
}
