import { useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { clock } from "./format";
import type { ConsoleEntry } from "./types";

// The Console tab: every git command refrail ran on its own (fetches for now, operations
// later), the notifications it sent and what went wrong, newest at the bottom, as the IDE's
// Git console shows them.

const KEPT = 500;

function seconds(ms: number) {
  return ms < 1000 ? `${ms} ms` : `${(ms / 1000).toFixed(1)} s`;
}

const KIND_MARK: Record<ConsoleEntry["kind"], string> = { command: "$", notice: "🔔", info: "·", request: "⇄" };

export default function Console() {
  const [entries, setEntries] = useState<ConsoleEntry[]>([]);
  const body = useRef<HTMLDivElement>(null);
  const stick = useRef(true);

  useEffect(() => {
    let cancelled = false;
    const merge = (more: ConsoleEntry[]) =>
      setEntries((prev) => {
        const ids = new Set(prev.map((e) => e.id));
        return [...prev, ...more.filter((e) => !ids.has(e.id))].sort((a, b) => a.id - b.id).slice(-KEPT);
      });
    const unlisten = listen<ConsoleEntry>("console-entry", (event) => merge([event.payload]));
    invoke<ConsoleEntry[]>("console_entries").then((all) => !cancelled && merge(all));
    return () => {
      cancelled = true;
      unlisten.then((stop) => stop());
    };
  }, []);

  // Follow new lines while the view is at the bottom.
  useEffect(() => {
    const el = body.current;
    if (el && stick.current) el.scrollTop = el.scrollHeight;
  }, [entries]);

  return (
    <div
      className="console"
      ref={body}
      onScroll={(e) => {
        const el = e.currentTarget;
        stick.current = el.scrollHeight - el.scrollTop - el.clientHeight < 24;
      }}
    >
      {entries.length === 0 && (
        <p className="placeholder">
          Nothing yet. Fetches (background and by hand) and notifications are logged here with their exact git
          commands.
        </p>
      )}
      {entries.map((e) => (
        <div key={e.id} className={e.ok ? `centry ${e.kind}` : `centry ${e.kind} failed`}>
          <div className="centry-line">
            <span className="centry-time">{clock(new Date(e.time))}</span>
            <span className="centry-mark">{KIND_MARK[e.kind]}</span>
            {e.repo && <span className="centry-repo">{e.repo}</span>}
            <span className="centry-text">{e.text}</span>
            {e.ms !== null && <span className="centry-ms">{seconds(e.ms)}</span>}
          </div>
          {e.output && <pre className="centry-output">{e.output}</pre>}
        </div>
      ))}
    </div>
  );
}
