import { useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { isWindows } from "./format";
import type { GithubStatus } from "./types";

const KEYCHAIN = isWindows ? "Windows Credential Manager" : navigator.userAgent.includes("Mac") ? "the macOS Keychain" : "the system keyring";

function source(s: string | null): string {
  switch (s) {
    case "gh":
      return "GitHub CLI (gh auth token)";
    case "refrail":
      return `the token saved in refrail (${KEYCHAIN})`;
    case "GH_TOKEN":
    case "GITHUB_TOKEN":
      return `the ${s} environment variable`;
    default:
      return "nowhere";
  }
}

/** Where GitHub's token comes from, and a field to save one when gh has none. */
export default function GithubDialog({
  status,
  onStatus,
  onClose,
}: {
  status: GithubStatus | null;
  onStatus: (s: GithubStatus) => void;
  onClose: () => void;
}) {
  const [token, setToken] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const call = (command: string, args?: Record<string, unknown>) => {
    setBusy(true);
    setError(null);
    invoke<GithubStatus>(command, args)
      .then((s) => {
        onStatus(s);
        setToken("");
      })
      .catch((e) => setError(String(e)))
      .finally(() => setBusy(false));
  };

  return (
    <div className="modal-backdrop" onMouseDown={() => !busy && onClose()}>
      <div className="modal op-dialog github-dialog" role="dialog" aria-label="GitHub" aria-busy={busy} onMouseDown={(e) => e.stopPropagation()}>
        <header className="op-title">GitHub</header>
        <div className="op-body">
          {status?.connected ? (
            <p>
              Connected as <strong>{status.login}</strong>, with {source(status.source)}.
            </p>
          ) : (
            <p>
              Not connected{status?.source ? `: the token from ${source(status.source)} did not work` : ""}.
              {status?.error && <span className="warn"> {status.error}.</span>}
            </p>
          )}
          <p className="muted">
            refrail reads the open pull requests and the CI checks of repos whose origin is on github.com: the check column of the log, the PR
            and CI columns of the branch board, the CI gate on finalize, and a notification when CI fails on your branch. It never writes to
            GitHub.
          </p>
          <p className="muted">
            The token comes from GH_TOKEN or GITHUB_TOKEN, else a token saved here, else <code>gh auth token</code>. With the GitHub CLI signed
            in there is nothing to do.
          </p>
          <label className="github-token">
            <span>Save a personal access token in {KEYCHAIN}:</span>
            <input
              type="password"
              value={token}
              placeholder="github_pat_… or ghp_…"
              autoComplete="off"
              spellCheck={false}
              disabled={busy}
              onChange={(e) => setToken(e.target.value)}
              onKeyDown={(e) => e.key === "Enter" && token.trim() && call("github_save_token", { token })}
            />
          </label>
          <p className="muted">
            A classic token with the <code>repo</code> scope, or a fine-grained one that can read the repositories' contents, pull requests and
            commit statuses. refrail asks GitHub who it belongs to before saving it.
          </p>
          {error && <p className="op-error">{error}</p>}
        </div>
        <footer className="op-buttons">
          {status?.saved && (
            <button className="apply secondary" disabled={busy} onClick={() => call("github_forget_token")}>
              Forget the saved token
            </button>
          )}
          <button className="apply secondary" disabled={busy} onClick={() => call("github_rediscover")} title="After gh auth login, say">
            Look again
          </button>
          <span className="toolbar-gap" />
          <button className="apply secondary" disabled={busy} onClick={onClose}>
            Close
          </button>
          <button className="apply" disabled={busy || !token.trim()} onClick={() => call("github_save_token", { token })}>
            {busy ? "Checking…" : "Check and save"}
          </button>
        </footer>
      </div>
    </div>
  );
}
