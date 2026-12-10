import type { Digest } from "../types";

/**
 * A digest or summary as Claude wrote it: the headline, sections whose cited short hashes jump
 * to their commit, and what needs attention. Shared by the catch-up bar and the AI popup.
 */
export default function SummaryBody({
  digest,
  resolve,
  onJump,
}: {
  digest: Digest;
  /** The full id of a cited short hash, when it is one of the commits covered. */
  resolve: (short: string) => string | undefined;
  onJump: (oid: string, short: string) => void;
}) {
  return (
    <>
      <p className="digest-headline">{digest.headline}</p>
      {(digest.sections ?? []).map((s, i) => (
        <div key={i} className="digest-section">
          <h4>{s.title}</h4>
          <ul>
            {s.points.map((p, j) => (
              <li key={j}>{p}</li>
            ))}
          </ul>
          {s.commits && s.commits.length > 0 && (
            <div className="digest-commits">
              {s.commits.map((c) => {
                const oid = resolve(c);
                return oid ? (
                  <button key={c} className="link mono" title="Show it in the log" onClick={() => onJump(oid, c)}>
                    {c}
                  </button>
                ) : (
                  <span key={c} className="mono muted">
                    {c}
                  </span>
                );
              })}
            </div>
          )}
        </div>
      ))}
      {digest.attention && digest.attention.length > 0 && (
        <div className="digest-attention">
          <h4>⚠ Worth your attention</h4>
          <ul>
            {digest.attention.map((a, i) => (
              <li key={i}>{a}</li>
            ))}
          </ul>
        </div>
      )}
    </>
  );
}
