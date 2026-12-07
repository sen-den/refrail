import { useEffect, useLayoutEffect, useRef, useState } from "react";
import type { FileDiff, ReviewAnswer, ReviewThread } from "../types";
import { logDate } from "../format";
import { open } from "../github";

// A pull request's review threads in a compare tab: a marker on each line a thread is on, a card
// with its comments as plain text, and a list above the file for the threads that are not at a
// line of this diff. Read only: replies are written on GitHub.

/** The threads at their lines, by "left:4" or "right:12", the lines of their ranges, and what opens a card. */
export type ReviewMarks = {
  at: Map<string, ReviewThread[]>;
  range: Set<string>;
  onOpen: (threads: ReviewThread[], x: number, y: number) => void;
};

/** A thread not at a line of this diff, and why. */
export type Unplaced = { thread: ReviewThread; why: string };

export type Placed = { at: Map<string, ReviewThread[]>; range: Set<string>; unplaced: Unplaced[] };

/** The lines a diff shows, as "left:4" (the base's numbering) and "right:12" (the head's). */
function shownLines(diff: FileDiff): Set<string> {
  const shown = new Set<string>();
  if (diff.sections.length !== 1) return shown;
  for (const patch of diff.sections[0].patches)
    for (const hunk of patch.hunks)
      for (const line of hunk.lines) {
        if (line.kind === "\\") continue;
        if (line.kind !== "+" && line.old !== null) shown.add(`left:${line.old}`);
        if (line.kind !== "-" && line.new !== null) shown.add(`right:${line.new}`);
      }
  return shown;
}

/** Where `path`'s threads go: at their lines when the tab shows the pull request's head and the line is in the diff, otherwise into the list. */
export function placeThreads(answer: ReviewAnswer, path: string, diff: FileDiff | null): Placed {
  const at = new Map<string, ReviewThread[]>();
  const range = new Set<string>();
  const unplaced: Unplaced[] = [];
  const shown = diff ? shownLines(diff) : new Set<string>();
  for (const thread of answer.threads) {
    if (thread.path !== path) continue;
    const key = thread.line !== null ? `${thread.side}:${thread.line}` : null;
    if (!answer.atHead) unplaced.push({ thread, why: lines(thread) });
    else if (thread.outdated || key === null) unplaced.push({ thread, why: `outdated, was ${lines(thread, true)}` });
    else if (!shown.has(key)) unplaced.push({ thread, why: `${lines(thread)}, not in this diff` });
    else {
      at.set(key, [...(at.get(key) ?? []), thread]);
      if (thread.startLine !== null && thread.line !== null)
        for (let n = thread.startLine; n <= thread.line; n++) range.add(`${thread.side}:${n}`);
    }
  }
  return { at, range, unplaced };
}

/** "line 12", "lines 6–9", "base line 4": where a thread is, or was. */
export function lines(thread: ReviewThread, original = false): string {
  const end = original ? thread.originalLine : thread.line;
  const start = original ? thread.originalStartLine : thread.startLine;
  const base = thread.side === "left" ? "base " : "";
  if (end === null) return "no line";
  return start !== null && start !== end ? `${base}lines ${start}–${end}` : `${base}line ${end}`;
}

function comments(threads: ReviewThread[]): number {
  return threads.reduce((n, t) => n + t.total, 0);
}

/** A line's marker: its threads' comments, dimmed when every thread is resolved. */
export function ReviewMark({ threads, onOpen }: { threads: ReviewThread[]; onOpen: ReviewMarks["onOpen"] }) {
  const resolved = threads.every((t) => t.resolved);
  const n = comments(threads);
  return (
    <button
      className={resolved ? "rv-mark resolved" : "rv-mark"}
      title={`${n} review ${n === 1 ? "comment" : "comments"}${resolved ? ", resolved" : ""}: click to read`}
      onClick={(e) => {
        e.stopPropagation();
        onOpen(threads, e.clientX, e.clientY);
      }}
    >
      💬 {n}
    </button>
  );
}

/** A thread's first comment in one line, for the list. */
function firstWords(thread: ReviewThread): string {
  const c = thread.comments[0];
  if (!c) return "";
  const text = c.body.replace(/\s+/g, " ").trim();
  return `${c.author ?? "someone"}: ${text.length > 90 ? `${text.slice(0, 90)}…` : text}`;
}

/** The threads of the shown file that are not at a line of this diff. */
export function ReviewList({ answer, unplaced, onOpen }: { answer: ReviewAnswer; unplaced: Unplaced[]; onOpen: ReviewMarks["onOpen"] }) {
  if (unplaced.length === 0) return null;
  const n = unplaced.length;
  return (
    <div className="rv-list">
      <div className="rv-list-head">
        <button className="link" title={answer.url} onClick={() => open(answer.url)}>
          #{answer.number} ↗
        </button>{" "}
        {n} review {n === 1 ? "thread" : "threads"} on this file {answer.atHead ? "not at a line of this diff" : `for ${answer.headOid.slice(0, 8)}; the branch has moved since`}
      </div>
      {unplaced.map(({ thread, why }, i) => (
        <button key={i} className={thread.resolved ? "rv-item resolved" : "rv-item"} onClick={(e) => onOpen([thread], e.clientX, e.clientY)}>
          <span className="rv-why">{why}</span>
          <span className="rv-first">{firstWords(thread)}</span>
          <span className="rv-count">💬 {thread.total}</span>
        </button>
      ))}
    </div>
  );
}

/** The comments of a line's threads, as plain text, with a way to GitHub for replying. */
export function ThreadCard({ answer, threads, x, y, onClose }: { answer: ReviewAnswer; threads: ReviewThread[]; x: number; y: number; onClose: () => void }) {
  const card = useRef<HTMLDivElement>(null);
  const [place, setPlace] = useState<{ left: number; top: number }>({ left: x, top: y + 12 });
  useLayoutEffect(() => {
    const box = card.current?.getBoundingClientRect();
    if (!box) return;
    const left = Math.max(8, Math.min(x, window.innerWidth - box.width - 12));
    const below = y + 12;
    const top = below + box.height > window.innerHeight - 8 ? Math.max(8, y - box.height - 12) : below;
    setPlace({ left, top });
  }, [x, y, threads]);
  useEffect(() => {
    const escape = (e: KeyboardEvent) => e.key === "Escape" && onClose();
    const outside = () => onClose();
    document.addEventListener("keydown", escape);
    document.addEventListener("mousedown", outside);
    return () => {
      document.removeEventListener("keydown", escape);
      document.removeEventListener("mousedown", outside);
    };
  }, [onClose]);
  return (
    <div className="rv-card" ref={card} style={place} onMouseDown={(e) => e.stopPropagation()} role="dialog" aria-label="Review thread">
      {threads.map((thread, t) => {
        const url = thread.comments[0]?.url || answer.url;
        return (
          <div key={t} className={thread.resolved ? "rv-thread resolved" : "rv-thread"}>
            <div className="rv-thread-head">
              <span>
                {thread.path}, {thread.line !== null ? lines(thread) : `was ${lines(thread, true)}`}
              </span>
              {thread.resolved && <span className="rv-badge">Resolved</span>}
              {thread.outdated && <span className="rv-badge">Outdated</span>}
            </div>
            {thread.comments.map((c, i) => (
              <div key={i} className="rv-comment">
                <div className="rv-comment-head">
                  <b>{c.author ?? "someone"}</b> <span className="muted">{c.created ? logDate(c.created) : ""}</span>
                </div>
                <div className="rv-body">{c.body}</div>
              </div>
            ))}
            {thread.total > thread.comments.length && (
              <p className="muted rv-more">and {thread.total - thread.comments.length} more on GitHub</p>
            )}
            <button className="link" title={url} onClick={() => open(url)}>
              Open on GitHub to reply ↗
            </button>
          </div>
        );
      })}
    </div>
  );
}
