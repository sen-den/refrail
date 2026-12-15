import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { isWindows } from "./format";
import { open } from "./github";
import type { TokenHost } from "./types";

const KEYCHAIN = isWindows ? "Windows Credential Manager" : navigator.userAgent.includes("Mac") ? "the macOS Keychain" : "the system keyring";

/** A Woodpecker server's token: saved (checked with the server first) or forgotten. */
export default function WoodpeckerDialog({ server, onSaved, onClose }: { server: TokenHost; onSaved: () => void; onClose: () => void }) {
  const [saved, setSaved] = useState<boolean | null>(null);
  const [token, setToken] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [note, setNote] = useState<string | null>(null);

  useEffect(() => {
    invoke<boolean>("woodpecker_token_saved", { host: server.host })
      .then(setSaved)
      .catch(() => setSaved(false));
  }, [server.host]);

  const save = () => {
    if (!token.trim()) return;
    setBusy(true);
    setError(null);
    setNote(null);
    invoke<string>("woodpecker_save_token", { base: server.base, token })
      .then((login) => {
        setSaved(true);
        setToken("");
        setNote(`Saved: the token is ${login}'s.`);
        onSaved();
      })
      .catch((e) => setError(String(e)))
      .finally(() => setBusy(false));
  };

  const forget = () => {
    setBusy(true);
    setError(null);
    invoke("woodpecker_forget_token", { host: server.host })
      .then(() => {
        setSaved(false);
        setNote("Forgotten: no token is saved for this server.");
      })
      .catch((e) => setError(String(e)))
      .finally(() => setBusy(false));
  };

  const tokenPage = `${server.base}/user/cli-and-api`;
  return (
    <div className="modal-backdrop" onMouseDown={() => !busy && onClose()}>
      <div className="modal op-dialog github-dialog" role="dialog" aria-label="Woodpecker" aria-busy={busy} onMouseDown={(e) => e.stopPropagation()}>
        <header className="op-title">Woodpecker: {server.host}</header>
        <div className="op-body">
          <p>{saved === null ? "Looking for a saved token…" : saved ? `A token is saved for ${server.host}.` : `No token is saved for ${server.host}.`}</p>
          <p className="muted">
            refrail reads pipelines, their steps and their logs from {server.host}, for check logs and the CI tab. It runs, restarts, cancels,
            approves or declines a pipeline only when you click and confirm, after showing the exact request. The token is sent only to{" "}
            {server.base}, and kept in {KEYCHAIN}.
          </p>
          <label className="github-token">
            <span>Save a personal access token for {server.host}:</span>
            <input
              type="password"
              value={token}
              placeholder="The token from Woodpecker's CLI & API page"
              autoComplete="off"
              spellCheck={false}
              disabled={busy}
              onChange={(e) => setToken(e.target.value)}
              onKeyDown={(e) => e.key === "Enter" && save()}
            />
          </label>
          <p className="muted">
            Woodpecker shows your token under your avatar, CLI & API:{" "}
            <button className="link" title={tokenPage} onClick={() => open(tokenPage)}>
              open it ↗
            </button>
            . refrail asks {server.host} whose token it is before saving it.
          </p>
          {note && <p>{note}</p>}
          {error && <p className="op-error">{error}</p>}
        </div>
        <footer className="op-buttons">
          {saved && (
            <button className="apply secondary" disabled={busy} onClick={forget}>
              Forget the saved token
            </button>
          )}
          <span className="toolbar-gap" />
          <button className="apply secondary" disabled={busy} onClick={onClose}>
            Close
          </button>
          <button className="apply" disabled={busy || !token.trim()} onClick={save}>
            {busy ? "Checking…" : "Check and save"}
          </button>
        </footer>
      </div>
    </div>
  );
}
