import { useCallback, useEffect, useState } from "react";
import { displayPath, isWindows } from "./format";

// Copying the path of a file or folder from a tree (the Files tab's, and the changed files' of the
// Diff tabs and the details pane): as the repo names it, from its root ("src/app/run.py"), the way
// git, GitHub and Claude Code read it. On Windows the backslashed form is offered too.

/** Copies a text, and says so (`copied`) for two seconds. */
export function useCopied(): { copied: string | null; copy: (text: string) => void } {
  const [copied, setCopied] = useState<string | null>(null);
  useEffect(() => {
    if (!copied) return;
    const t = setTimeout(() => setCopied(null), 2000);
    return () => clearTimeout(t);
  }, [copied]);
  const copy = useCallback((text: string) => {
    navigator.clipboard.writeText(text);
    setCopied(`Copied ${text}`);
  }, []);
  return { copied, copy };
}

/** JetBrains' Copy Path/Reference key, by the key's place so any layout has it. */
export const isCopyPathKey = (e: { ctrlKey: boolean; metaKey: boolean; shiftKey: boolean; altKey: boolean; code: string }) =>
  (e.ctrlKey || e.metaKey) && e.shiftKey && e.altKey && e.code === "KeyC";

/** The items of a row's right-click menu. */
export function CopyPathItems({ path, folder, onCopy }: { path: string; folder: boolean; onCopy: (text: string) => void }) {
  const name = path.slice(path.lastIndexOf("/") + 1);
  return (
    <>
      <button className="menu-item" title={path} onClick={() => onCopy(path)}>
        Copy path from repo root<span className="menu-key">Ctrl+Shift+Alt+C</span>
      </button>
      {isWindows && (
        <button className="menu-item" title={displayPath(path)} onClick={() => onCopy(displayPath(path))}>
          Copy path with backslashes
        </button>
      )}
      <button className="menu-item" title={name} onClick={() => onCopy(name)}>
        Copy {folder ? "folder" : "file"} name
      </button>
    </>
  );
}
