import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import type { GraphRow, GraphSummary, Repo } from "./types";

// Phase 1 preview of the layout coming from Rust: the first rows drawn as plain SVG.
// Phase 2 replaces this with the virtualized canvas log.

const PREVIEW_ROWS = 60;
const LANE = 12;
const ROW_HEIGHT = 22;
const PALETTE = ["#3574f0", "#5fb865", "#e5a03b", "#c94f4f", "#a571e6", "#2fb4b4", "#d26cb4", "#8f9a3a"];

const laneX = (lane: number) => 8 + lane * LANE;
const paint = (color: number) => PALETTE[((color % PALETTE.length) + PALETTE.length) % PALETTE.length];

function GraphCell({ row, width }: { row: GraphRow; width: number }) {
  const mid = ROW_HEIGHT / 2;
  return (
    <svg width={8 + width * LANE} height={ROW_HEIGHT} className="graph-cell">
      {row.lines.map((l, i) => (
        <line
          key={`l${i}`}
          x1={laneX(l.from)}
          y1={mid}
          x2={(laneX(l.from) + laneX(l.to)) / 2}
          y2={l.up ? 0 : ROW_HEIGHT}
          stroke={paint(l.color)}
          strokeWidth={1.5}
        />
      ))}
      {row.arrows.map((a, i) => {
        const x = laneX(a.lane);
        const tip = a.up ? 3 : ROW_HEIGHT - 3;
        const back = a.up ? tip + 4 : tip - 4;
        return (
          <g key={`a${i}`} stroke={paint(a.color)} strokeWidth={1.5} fill="none">
            <title>{a.target === null ? "parent not in the log" : `jumps to row ${a.target}`}</title>
            <line x1={x} y1={mid} x2={x} y2={tip} />
            <polyline points={`${x - 3},${back} ${x},${tip} ${x + 3},${back}`} />
          </g>
        );
      })}
      <circle cx={laneX(row.lane)} cy={mid} r={3.5} fill={paint(row.color)} />
    </svg>
  );
}

export default function LogPreview({ repo, version }: { repo: Repo; version: number }) {
  const [summary, setSummary] = useState<GraphSummary | null>(null);
  const [rows, setRows] = useState<GraphRow[]>([]);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    let cancelled = false;
    setError(null);
    invoke<GraphSummary>("graph_load", { path: repo.path })
      .then((s) => {
        if (cancelled) return;
        setSummary(s);
        return invoke<GraphRow[]>("graph_rows", { path: repo.path, offset: 0, count: PREVIEW_ROWS });
      })
      .then((r) => {
        if (!cancelled && r) setRows(r);
      })
      .catch((e) => {
        if (!cancelled) setError(String(e));
      });
    return () => {
      cancelled = true;
    };
  }, [repo.path, version]);

  if (error) return <p className="placeholder warn">{error}</p>;
  if (!summary) return <p className="placeholder">Reading the history of {repo.name}…</p>;

  const width = Math.max(1, ...rows.map((r) => r.width));
  return (
    <div className="log-preview">
      <p className="summary">
        {summary.rows.toLocaleString()} commits · {summary.heads} heads · git log {summary.logMs} ms · layout{" "}
        {summary.layoutMs} ms · showing the first {Math.min(PREVIEW_ROWS, summary.rows)} rows (the full log view
        arrives in phase 2)
      </p>
      <table className="rows">
        <tbody>
          {rows.map((row) => (
            <tr key={row.oid}>
              <td className="graph">
                <GraphCell row={row} width={width} />
              </td>
              <td className="subject">
                {row.refs.map((r) => (
                  <span key={`${r.kind}:${r.name}`} className={`ref ${r.kind}${r.current ? " current" : ""}`}>
                    {r.name}
                  </span>
                ))}
                {row.subject}
              </td>
              <td className="author">{row.author}</td>
              <td className="date">{new Date(row.time * 1000).toLocaleString()}</td>
              <td className="hash">{row.oid.slice(0, 8)}</td>
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  );
}
