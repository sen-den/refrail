import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import type { ClaudeStatus, Repo, Summary, SummaryMark } from "../types";
import { claudeMeta } from "./meta";
import SummaryBody from "./SummaryBody";
import { asMarkdown, bumpSummaries, coverage } from "./summaries";

/**
 * A kept Claude summary, opened from its AI mark in the Log: what Claude wrote, what it covered
 * and cost, and what can be done with it. Several summaries on one row are stepped through,
 * newest first; the Log tints the commits of the one shown.
 */
export default function SummaryPopup({
  repo,
  marks,
  x,
  y,
  claude,
  running,
  onShow,
  onClose,
  onJump,
  onSelect,
  onAgain,
}: {
  repo: Repo;
  /** The summaries whose mark is on one row, newest first. */
  marks: SummaryMark[];
  /** Where it opens, in the window: below and right of the mark. */
  x: number;
  y: number;
  claude: ClaudeStatus | null;
  /** The commits of a summary being asked for again, so the button waits. */
  running: Set<string>;
  /** The summary shown changed: the Log tints its commits. */
  onShow: (mark: SummaryMark) => void;
  onClose: () => void;
  onJump: (oid: string, short: string) => void;
  onSelect: (mark: SummaryMark) => void;
  onAgain: (summary: Summary) => void;
}) {
  const [index, setIndex] = useState(0);
  const [summary, setSummary] = useState<Summary | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [confirm, setConfirm] = useState(false);
  const [copied, setCopied] = useState(false);
  const box = useRef<HTMLDivElement>(null);
  const [place, setPlace] = useState({ left: x, top: y, maxHeight: 400 });

  const mark = marks[Math.min(index, marks.length - 1)];

  useEffect(() => {
    if (!mark) return;
    onShow(mark);
    setSummary(null);
    setError(null);
    setConfirm(false);
    setCopied(false);
    let cancelled = false;
    invoke<Summary | null>("claude_summary", { id: repo.id, summary: mark.id })
      .then((s) => {
        if (cancelled) return;
        if (s) setSummary(s);
        else setError("This summary was deleted.");
      })
      .catch((e) => !cancelled && setError(String(e)));
    return () => {
      cancelled = true;
    };
    // The marks read again give new objects for the same summary: read it again only when it is
    // another one, or the same one asked again (a new time).
  }, [repo.id, mark?.id, mark?.at]);

  useEffect(() => {
    const close = () => onClose();
    const key = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.stopPropagation();
        onClose();
      }
    };
    document.addEventListener("mousedown", close);
    document.addEventListener("keydown", key, true);
    window.addEventListener("blur", close);
    return () => {
      document.removeEventListener("mousedown", close);
      document.removeEventListener("keydown", key, true);
      window.removeEventListener("blur", close);
    };
  }, [onClose]);

  // Kept inside the window: moved left when it would run off the right edge, and above the mark
  // when there is more room there.
  useLayoutEffect(() => {
    const el = box.current;
    if (!el) return;
    const width = el.offsetWidth;
    const left = Math.max(8, Math.min(x, window.innerWidth - width - 12));
    const below = window.innerHeight - y - 12;
    const above = y - 32;
    if (below >= 320 || below >= above) setPlace({ left, top: y, maxHeight: below });
    else {
      const height = Math.min(el.scrollHeight, above);
      setPlace({ left, top: y - 26 - height, maxHeight: above });
    }
  }, [x, y, summary, error]);

  if (!mark) return null;
  const notShown = mark.count - mark.rows.length;
  const busy = summary ? summary.oids.some((o) => running.has(o)) : false;
  const resolve = (short: string) => summary?.oids.find((o) => o.startsWith(short.toLowerCase()));

  const remove = () => {
    invoke<boolean>("claude_summary_delete", { id: repo.id, summary: mark.id })
      .then(() => {
        bumpSummaries(repo.id);
        if (marks.length > 1) setIndex(0);
        else onClose();
      })
      .catch((e) => setError(String(e)));
  };

  return (
    <div
      ref={box}
      className="summary-popup"
      style={{ left: place.left, top: place.top, maxHeight: place.maxHeight }}
      onMouseDown={(e) => e.stopPropagation()}
    >
      <div className="summary-popup-head">
        <span className="ai-mark">AI</span>
        <span className="summary-popup-what">{coverage(mark)}</span>
        {notShown > 0 && (
          <span className="muted" title="A filter, a collapsed branch or a rewritten history hides them">
            {notShown.toLocaleString("en-US")} not in this view
          </span>
        )}
        <span className="summary-popup-spacer" />
        {marks.length > 1 && (
          <span className="summary-popup-steps">
            <button className="icon-button" disabled={index === 0} title="A newer summary on this commit" onClick={() => setIndex(index - 1)}>
              ‹
            </button>
            <span className="muted">
              {index + 1} of {marks.length}
            </span>
            <button className="icon-button" disabled={index >= marks.length - 1} title="An older summary on this commit" onClick={() => setIndex(index + 1)}>
              ›
            </button>
          </span>
        )}
        <button className="icon-button" title="Close (Esc)" onClick={onClose}>
          ×
        </button>
      </div>
      <div className="digest">
        {summary ? (
          <SummaryBody digest={summary.answer.value} resolve={resolve} onJump={onJump} />
        ) : error ? (
          <p className="warn">{error}</p>
        ) : (
          <p className="digest-headline">{mark.headline || "Reading the summary…"}</p>
        )}
      </div>
      {summary && <div className="summary-popup-meta muted">{claudeMeta(summary.answer)}</div>}
      <div className="summary-popup-actions">
        {confirm ? (
          <>
            <span>Delete this summary? It cannot be read again without asking Claude again.</span>
            <button className="apply danger" onClick={remove}>
              Delete
            </button>
            <button className="apply secondary" onClick={() => setConfirm(false)}>
              Keep
            </button>
          </>
        ) : (
          <>
            <button className="apply secondary" disabled={mark.rows.length === 0} title="Select the commits it covered that this view shows" onClick={() => onSelect(mark)}>
              Select its commits
            </button>
            <button
              className="apply secondary"
              disabled={!summary}
              onClick={() => {
                if (!summary) return;
                navigator.clipboard.writeText(asMarkdown(summary));
                setCopied(true);
              }}
            >
              {copied ? "Copied" : "Copy as Markdown"}
            </button>
            {summary?.kind === "picked" && claude?.installed && (
              <button
                className="apply secondary"
                disabled={busy || !claude.loggedIn}
                title={claude.loggedIn ? "Ask Claude again about the same commits; the new summary replaces this one" : "Sign in to Claude Code first: click Claude in the status bar"}
                onClick={() => summary && onAgain(summary)}
              >
                {busy ? "Claude is reading them…" : "Summarize again"}
              </button>
            )}
            <span className="summary-popup-spacer" />
            <button className="apply secondary" disabled={!summary && !error} onClick={() => setConfirm(true)}>
              Delete…
            </button>
          </>
        )}
      </div>
    </div>
  );
}
