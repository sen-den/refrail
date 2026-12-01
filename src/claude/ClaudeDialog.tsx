import { useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import type { ClaudeStatus } from "../types";

/** What refrail uses Claude Code for, whether it can, and a way to sign in. */
export default function ClaudeDialog({
  status,
  onStatus,
  onClose,
}: {
  status: ClaudeStatus | null;
  onStatus: (s: ClaudeStatus) => void;
  onClose: () => void;
}) {
  const [busy, setBusy] = useState(false);
  const [note, setNote] = useState<string | null>(null);

  const lookAgain = () => {
    setBusy(true);
    invoke<ClaudeStatus>("claude_status")
      .then((s) => {
        onStatus(s);
        setNote(s.loggedIn ? null : "Still not signed in.");
      })
      .catch((e) => setNote(String(e)))
      .finally(() => setBusy(false));
  };

  const signIn = () => {
    invoke("claude_sign_in")
      .then(() => setNote("A terminal opened with claude auth login. Sign in there, then press Look again."))
      .catch((e) => setNote(String(e)));
  };

  return (
    <div className="modal-backdrop" onMouseDown={() => !busy && onClose()}>
      <div className="modal op-dialog github-dialog" role="dialog" aria-label="Claude Code" aria-busy={busy} onMouseDown={(e) => e.stopPropagation()}>
        <header className="op-title">Claude Code</header>
        <div className="op-body">
          {status?.loggedIn ? (
            <p>
              Ready: Claude Code {status.version}, signed in{status.auth ? ` with ${status.auth}` : ""}.
            </p>
          ) : (
            <p>
              Claude Code {status?.version} is installed but not signed in. refrail uses your own login, so sign in once with{" "}
              <code>claude auth login</code>.
            </p>
          )}
          <p className="muted">
            refrail asks Claude Code for a digest of the commits that arrived since you last opened a repo, and for a review of a branch before
            you finalize it. Both run only when you click, headless and read only: no tool that runs commands, only Read, Grep and Glob in the
            repo, your hooks and settings left out, nothing saved to your session list, and a cost cap per run. A blocked rebase, or a
            review's risks, can also be handed to Claude Code in a terminal window, where you drive it.
          </p>
          {status?.error && <p className="op-error">{status.error}</p>}
          {note && <p className="op-warning">{note}</p>}
        </div>
        <footer className="op-buttons">
          {!status?.loggedIn && (
            <button className="apply secondary" disabled={busy} onClick={signIn}>
              Sign in…
            </button>
          )}
          <button className="apply secondary" disabled={busy} onClick={lookAgain}>
            Look again
          </button>
          <span className="toolbar-gap" />
          <button className="apply" disabled={busy} onClick={onClose}>
            Close
          </button>
        </footer>
      </div>
    </div>
  );
}
