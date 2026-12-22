import { useEffect } from "react";

// The shortcut sheet (F1, or ? outside a text box): every key refrail has, by where it works.

type Key = [keys: string, what: string];

export const SHORTCUTS: { place: string; keys: Key[] }[] = [
  {
    place: "Anywhere",
    keys: [
      ["Ctrl+K", "Go to anything: repos, branches, tags, files, commits"],
      ["Ctrl+Shift+P, or > in Go to anything", "Commands"],
      ["F1, or ?", "This sheet"],
      ["Alt+← / Alt+→, Ctrl+O / Ctrl+I, the mouse's side buttons", "Back and Forward"],
      ["Ctrl+Tab / Ctrl+Shift+Tab", "Next and previous tab"],
      ["Ctrl+W, a middle click on a tab", "Close the diff, history or log tab"],
      ["Ctrl+Shift+F12, a double click on a tab", "Maximize the tabs, and back"],
      ["Ctrl+= / Ctrl+− / Ctrl+0", "Interface size up, down, back to 13"],
    ],
  },
  {
    place: "The Log",
    keys: [
      ["↑ ↓, j k", "Previous and next commit; Shift with the arrows extends the selection"],
      ["Page Up / Page Down", "A page"],
      ["Ctrl+U / Ctrl+D", "Half a page"],
      ["Home / End, g g / G", "The first and the last commit"],
      ["← / →", "The selected commit's parent and child"],
      ["/, Ctrl+L", "The search box"],
      ["Ctrl+A", "Select every commit shown"],
      ["F11 / Ctrl+F11, m then a letter", "Bookmark the commit, with a letter or digit"],
      ["Ctrl+1 … Ctrl+9, ' then the letter", "Go to that bookmark"],
      ["Shift+F11", "The repo's bookmarks"],
    ],
  },
  {
    place: "Diffs",
    keys: [
      ["Ctrl+F", "Find, with the selected text"],
      ["Enter, F3 / Shift+Enter, Shift+F3", "Next and previous match"],
      ["Alt+C / Alt+W / Alt+R", "Match case, whole word, regular expression"],
      ["F7 / Shift+F7", "Next and previous change"],
      ["Alt+↓ / Alt+↑", "Next and previous file"],
      ["Ctrl+Shift+Alt+C", "Copy the path of the clicked file or folder, else of the shown file (also in the right-click menu)"],
      ["Esc", "Close the find bar"],
    ],
  },
  {
    place: "The Files tab",
    keys: [
      ["Ctrl+P", "Filter the paths"],
      ["Ctrl+Shift+F", "Find in files at the revision, with the selected text"],
      ["↑ ↓, Home / End, Enter", "Move in the tree or the results, open"],
      ["← / →", "Fold and unfold a folder"],
      ["Ctrl+Shift+Alt+C", "Copy the path from the repo root (also in the right-click menu)"],
      ["Ctrl+F, F3", "Find in the file"],
      ["Alt+, / Alt+.", "The file's previous and next revision"],
    ],
  },
  {
    place: "Histories",
    keys: [
      ["↑ ↓, j k, Page Up / Page Down", "Previous and next revision"],
      ["Home / End, g g / G", "The newest and the oldest"],
      ["Ctrl+click", "A second revision, to compare the two"],
      ["Ctrl+F", "Find in the diff"],
    ],
  },
];

export default function Shortcuts({ onClose }: { onClose: () => void }) {
  useEffect(() => {
    const key = (e: KeyboardEvent) => {
      if (e.key === "Escape" || e.key === "F1") {
        e.preventDefault();
        e.stopPropagation();
        onClose();
      }
    };
    window.addEventListener("keydown", key, true);
    return () => window.removeEventListener("keydown", key, true);
  }, [onClose]);
  return (
    <div className="modal-backdrop" onMouseDown={onClose}>
      <div className="modal op-dialog shortcuts" role="dialog" aria-label="Keyboard shortcuts" onMouseDown={(e) => e.stopPropagation()}>
        <header className="op-title">Keyboard shortcuts</header>
        <div className="op-body shortcuts-body">
          {SHORTCUTS.map((s) => (
            <section key={s.place}>
              <h3>{s.place}</h3>
              <dl>
                {s.keys.map(([k, what]) => (
                  <div key={k} className="shortcut">
                    <dt>{k}</dt>
                    <dd>{what}</dd>
                  </div>
                ))}
              </dl>
            </section>
          ))}
        </div>
        <footer className="op-buttons">
          <span className="muted">Every command, with its key where it has one: Ctrl+Shift+P.</span>
          <span className="toolbar-gap" />
          <button className="apply" onClick={onClose}>
            Close
          </button>
        </footer>
      </div>
    </div>
  );
}
