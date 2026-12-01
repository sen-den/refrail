import { useEffect, useState } from "react";
import { check, type Update } from "@tauri-apps/plugin-updater";
import { relaunch } from "@tauri-apps/plugin-process";

// Self-update from the latest GitHub release: a signed installer the updater checks against the
// public key in tauri.conf.json. Looked for at start and every few hours; nothing is
// downloaded until you choose to install.

const EVERY = 6 * 60 * 60 * 1000;

type Phase = { state: "ask" } | { state: "downloading"; got: number; total: number | null } | { state: "failed"; error: string };

/** In the status bar when a newer version is out. */
export default function UpdateItem() {
  const [update, setUpdate] = useState<Update | null>(null);
  const [open, setOpen] = useState(false);

  useEffect(() => {
    // A dev build has nothing to update.
    if (!import.meta.env.PROD) return;
    const look = () =>
      check()
        .then(setUpdate)
        .catch(() => {});
    look();
    const timer = setInterval(look, EVERY);
    return () => clearInterval(timer);
  }, []);

  if (!update) return null;
  return (
    <>
      <button className="status-item status-button update-ready" title={`refrail ${update.version} is out (this is ${update.currentVersion})`} onClick={() => setOpen(true)}>
        Update {update.version} ready
      </button>
      {open && <UpdateDialog update={update} onClose={() => setOpen(false)} />}
    </>
  );
}

function UpdateDialog({ update, onClose }: { update: Update; onClose: () => void }) {
  const [phase, setPhase] = useState<Phase>({ state: "ask" });
  const busy = phase.state === "downloading";

  const install = async () => {
    let total: number | null = null;
    let got = 0;
    setPhase({ state: "downloading", got, total });
    try {
      await update.downloadAndInstall((e) => {
        if (e.event === "Started") total = e.data.contentLength ?? null;
        if (e.event === "Progress") got += e.data.chunkLength;
        setPhase({ state: "downloading", got, total });
      });
      await relaunch();
    } catch (e) {
      setPhase({ state: "failed", error: String(e) });
    }
  };

  const mb = (n: number) => `${(n / 1_048_576).toFixed(1)} MB`;
  return (
    <div className="modal-backdrop" onMouseDown={() => !busy && onClose()}>
      <div className="modal op-dialog github-dialog" role="dialog" aria-label="Update refrail" aria-busy={busy} onMouseDown={(e) => e.stopPropagation()}>
        <header className="op-title">
          refrail {update.version}
          {update.date && <span className="muted"> · {update.date.slice(0, 10)}</span>}
        </header>
        <div className="op-body">
          <p>
            You have {update.currentVersion}. Installing downloads the new version from its GitHub release, checks its signature, and restarts
            refrail.
          </p>
          {update.body && <pre className="op-message">{update.body}</pre>}
          {phase.state === "downloading" && (
            <p className="muted">
              Downloading… {mb(phase.got)}
              {phase.total ? ` of ${mb(phase.total)}` : ""}
            </p>
          )}
          {phase.state === "failed" && <p className="op-error">{phase.error}</p>}
        </div>
        <footer className="op-buttons">
          <span className="toolbar-gap" />
          <button className="apply secondary" disabled={busy} onClick={onClose}>
            Later
          </button>
          <button className="apply" disabled={busy} onClick={install}>
            {busy ? "Installing…" : "Install and restart"}
          </button>
        </footer>
      </div>
    </div>
  );
}
