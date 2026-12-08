import type { RefObject } from "react";
import type { FindQuery } from "./find";

/** The find bar of a viewer: the text, Match case and Regular expression, the count, and ↑ ↓ ×. */
export default function FindBar({ q, onQuery, count, bad, total, onStep, onClose, placeholder, input }: {
  q: FindQuery;
  onQuery: (q: FindQuery) => void;
  /** "3 of 12", "no match", or why the expression is not one. */
  count: string;
  /** The expression does not compile: the count is the error. */
  bad: boolean;
  total: number;
  onStep: (by: 1 | -1) => void;
  onClose: () => void;
  placeholder: string;
  input: RefObject<HTMLInputElement | null>;
}) {
  const toggle = (key: "matchCase" | "regex") => {
    onQuery({ ...q, [key]: !q[key] });
    input.current?.focus();
  };
  return (
    <div className="fv-bar">
      <div className={bad ? "search-box fv-find bad" : "search-box fv-find"}>
        <span className="search-icon">⌕</span>
        <input
          ref={input}
          value={q.query}
          placeholder={placeholder}
          spellCheck={false}
          autoFocus
          onChange={(e) => onQuery({ ...q, query: e.target.value })}
          onKeyDown={(e) => {
            if (e.key === "Enter" || e.key === "F3") {
              e.preventDefault();
              onStep(e.shiftKey ? -1 : 1);
            } else if (e.key === "Escape") {
              e.stopPropagation();
              onClose();
            } else if (e.altKey && (e.code === "KeyC" || e.code === "KeyR")) {
              e.preventDefault();
              toggle(e.code === "KeyC" ? "matchCase" : "regex");
            }
          }}
        />
        <span className={bad ? "cl-count warn" : "cl-count"} title={bad ? count : undefined}>
          {count}
        </span>
        <button className={q.matchCase ? "find-opt on" : "find-opt"} aria-pressed={q.matchCase} title="Match case (Alt+C)" onClick={() => toggle("matchCase")}>
          Aa
        </button>
        <button className={q.regex ? "find-opt on" : "find-opt"} aria-pressed={q.regex} title="Regular expression (Alt+R)" onClick={() => toggle("regex")}>
          .*
        </button>
      </div>
      <button className="diff-toggle" title="Previous (Shift+Enter, Shift+F3)" disabled={total === 0} onClick={() => onStep(-1)}>
        ↑
      </button>
      <button className="diff-toggle" title="Next (Enter, F3)" disabled={total === 0} onClick={() => onStep(1)}>
        ↓
      </button>
      <button className="diff-toggle" title="Close (Esc)" onClick={onClose}>
        ×
      </button>
    </div>
  );
}
