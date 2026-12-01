import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import FileTree from "./FileTree";
import { detailDate } from "./format";
import type { CommitDetails, FileChange, Repo } from "./types";

// The details pane under the JetBrains log: the files the selection changes as a folder tree,
// then each selected commit's message in monospace, its hash, author and dates, and the
// branches that contain it.

/** Commits whose message the pane shows; the file tree covers up to 100. */
const SHOWN_COMMITS = 10;
/** Commits whose containing branches are looked up. */
const BRANCH_LOOKUPS = 3;
const DELAY = 120;

type Props = {
  repo: Repo;
  oids: string[];
  /** Opens a file of the selection in a Diff tab. */
  onOpenDiff: (file: FileChange, label: string) => void;
};

/** What a Diff tab of this selection compares: "4654de16 subject" or "3 commits, a1b2c3d4…e5f6a7b8". */
function selectionLabel(oids: string[], details: CommitDetails[] | null): string {
  if (oids.length === 1) {
    const subject = details?.find((d) => d.oid === oids[0])?.message.split("\n")[0];
    return subject ? `${oids[0].slice(0, 8)} ${subject}` : oids[0].slice(0, 8);
  }
  return `${oids.length} commits, ${oids[oids.length - 1].slice(0, 8)}…${oids[0].slice(0, 8)}`;
}

export default function Details({ repo, oids, onOpenDiff }: Props) {
  const [files, setFiles] = useState<FileChange[] | null>(null);
  const [details, setDetails] = useState<CommitDetails[] | null>(null);
  const [branches, setBranches] = useState<Record<string, string[] | null>>({});
  const [error, setError] = useState<string | null>(null);

  const joined = oids.join(",");
  useEffect(() => {
    let cancelled = false;
    setError(null);
    if (oids.length === 0) {
      setFiles(null);
      setDetails(null);
      setBranches({});
      return;
    }
    // Wait for the selection to settle while the user walks the log with the keyboard.
    const timer = setTimeout(() => {
      const path = repo.path;
      invoke<FileChange[]>("commit_files", { path, oids })
        .then((f) => !cancelled && setFiles(f))
        .catch((e) => !cancelled && setError(String(e)));
      invoke<CommitDetails[]>("commit_details", { path, oids: oids.slice(0, SHOWN_COMMITS) })
        .then((d) => !cancelled && setDetails(d))
        .catch((e) => !cancelled && setError(String(e)));
      setBranches({});
      for (const oid of oids.slice(0, BRANCH_LOOKUPS)) {
        invoke<string[]>("commit_branches", { path, oid })
          .then((b) => !cancelled && setBranches((prev) => ({ ...prev, [oid]: b })))
          .catch(() => !cancelled && setBranches((prev) => ({ ...prev, [oid]: null })));
      }
    }, DELAY);
    return () => {
      cancelled = true;
      clearTimeout(timer);
    };
    // oids is compared by value through `joined`.
  }, [repo.path, joined]); // eslint-disable-line react-hooks/exhaustive-deps

  if (oids.length === 0) {
    return (
      <aside className="pane details">
        <p className="placeholder">Select a commit.</p>
      </aside>
    );
  }

  return (
    <aside className="pane details">
      <div className="details-files">
        {error && <p className="placeholder warn">{error}</p>}
        {files && <FileTree files={files} onOpen={(f) => onOpenDiff(f, selectionLabel(oids, details))} />}
      </div>
      <div className="details-commits">
        {details?.map((d) => {
          const [subject, ...body] = d.message.split("\n");
          const list = branches[d.oid];
          const committedBy = d.committer !== d.author || d.committerEmail !== d.email ? ` by ${d.committer}` : "";
          return (
            <div key={d.oid} className="commit-detail">
              <pre className="message">
                <b>{subject}</b>
                {body.length > 0 && `\n${body.join("\n")}`}
              </pre>
              <div className="meta">
                <span className="hash" title={d.oid}>
                  {d.oid.slice(0, 8)}
                </span>{" "}
                {d.author} <span className="email">&lt;{d.email}&gt;</span> on {detailDate(d.authorTime)}
              </div>
              {(d.commitTime !== d.authorTime || committedBy) && (
                <div className="meta muted">
                  committed{committedBy} on {detailDate(d.commitTime)}
                </div>
              )}
              {d.parents.length > 1 && (
                <div className="meta muted">merge of {d.parents.map((p) => p.slice(0, 8)).join(", ")}</div>
              )}
              {d.oid in branches && (
                <div className="meta branches-line">
                  {list === null
                    ? "Could not read the branches."
                    : list && list.length > 0
                      ? `In ${list.length} ${list.length === 1 ? "branch" : "branches"}: ${list.join(", ")}`
                      : "In no branch"}
                </div>
              )}
            </div>
          );
        })}
        {details && oids.length > SHOWN_COMMITS && (
          <p className="placeholder">and {oids.length - SHOWN_COMMITS} more commits</p>
        )}
      </div>
    </aside>
  );
}
