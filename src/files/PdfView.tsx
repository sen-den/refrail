import { useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";

// A PDF in WebView2's own viewer: its bytes (at the revision, or from disk for a file git
// ignores) given to a frame as a blob URL, so pages, zoom, find and print are the viewer's.

type State = { state: "reading" } | { state: "shown"; url: string } | { state: "error"; message: string };

export default function PdfView({ repoPath, commit, path, stamp }: { repoPath: string; commit: string | null; path: string; stamp: number }) {
  const [shown, setShown] = useState<State>({ state: "reading" });
  const frame = useRef<HTMLIFrameElement>(null);

  useEffect(() => {
    let cancelled = false;
    let url: string | null = null;
    setShown({ state: "reading" });
    invoke<ArrayBuffer | number[]>("file_bytes", { path: repoPath, commit, file: path, kind: "pdf" })
      .then((body) => {
        if (cancelled) return;
        const bytes = body instanceof ArrayBuffer ? body : new Uint8Array(body).buffer;
        url = URL.createObjectURL(new Blob([bytes], { type: "application/pdf" }));
        setShown({ state: "shown", url });
      })
      .catch((e) => !cancelled && setShown({ state: "error", message: String(e) }));
    return () => {
      cancelled = true;
      if (url) URL.revokeObjectURL(url);
    };
  }, [repoPath, commit, path, stamp]);

  // The frame gets its address once it is laid out: given at once, the viewer may draw clipped.
  const url = shown.state === "shown" ? shown.url : null;
  useEffect(() => {
    if (!url) return;
    let second = 0;
    const first = requestAnimationFrame(() => {
      second = requestAnimationFrame(() => {
        if (frame.current) frame.current.src = url;
      });
    });
    return () => {
      cancelAnimationFrame(first);
      cancelAnimationFrame(second);
    };
  }, [url]);

  if (shown.state === "reading") return <p className="placeholder">Reading the PDF…</p>;
  if (shown.state === "error") return <p className="placeholder">{shown.message}</p>;
  return <iframe ref={frame} className="fv-pdf" title={path} />;
}
