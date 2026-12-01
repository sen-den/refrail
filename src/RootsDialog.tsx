import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";

type Roots = { roots: string[]; source: "env" | "saved" | "default"; default: string[] };

/** The folders refrail scans for repos, one per line, kept in its store. */
export default function RootsDialog({ onClose, onSaved }: { onClose: () => void; onSaved: () => void }) {
  const [info, setInfo] = useState<Roots | null>(null);
  const [text, setText] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    invoke<Roots>("roots_info")
      .then((r) => {
        setInfo(r);
        setText(r.roots.join("\n"));
      })
      .catch((e) => setError(String(e)));
  }, []);

  const save = (roots: string[]) => {
    setBusy(true);
    setError(null);
    invoke<Roots>("set_roots", { roots })
      .then(() => {
        onSaved();
        onClose();
      })
      .catch((e) => setError(String(e)))
      .finally(() => setBusy(false));
  };

  const fixed = info?.source === "env";
  return (
    <div className="modal-backdrop" onMouseDown={() => !busy && onClose()}>
      <div className="modal op-dialog github-dialog" role="dialog" aria-label="Root folders" onMouseDown={(e) => e.stopPropagation()}>
        <header className="op-title">Root folders</header>
        <div className="op-body">
          <p className="muted">
            refrail looks for repositories in these folders, three levels deep, and lists their worktrees under each. One folder per line.
          </p>
          {fixed && <p className="op-warning">REFRAIL_ROOTS sets them for this run; unset it to choose them here.</p>}
          <textarea
            className="roots-text"
            value={text}
            rows={6}
            spellCheck={false}
            disabled={fixed || busy}
            placeholder={info?.default.join("\n")}
            onChange={(e) => setText(e.target.value)}
          />
          {info && !fixed && (
            <p className="muted">
              {info.source === "default" ? "This is the default" : "Saved"}; the default is {info.default.join(", ")}.
            </p>
          )}
          {error && <p className="op-error">{error}</p>}
        </div>
        <footer className="op-buttons">
          {info?.source === "saved" && (
            <button className="apply secondary" disabled={busy} onClick={() => save([])}>
              Back to the default
            </button>
          )}
          <span className="toolbar-gap" />
          <button className="apply secondary" disabled={busy} onClick={onClose}>
            Cancel
          </button>
          <button className="apply" disabled={busy || fixed} onClick={() => save(text.split("\n"))}>
            Save and scan
          </button>
        </footer>
      </div>
    </div>
  );
}
