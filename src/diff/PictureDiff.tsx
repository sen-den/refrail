import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import type { DiffSpec, Patch, SectionFile } from "../types";

// A changed picture's two versions side by side, on a checkerboard, with their sizes and pixel
// dimensions. The bytes come from git (`diff_picture`) and are shown through <img> from a blob
// URL, never inlined into the page, so an svg's scripts never run.

const TYPES: Record<string, string> = {
  png: "image/png",
  jpg: "image/jpeg",
  jpeg: "image/jpeg",
  gif: "image/gif",
  webp: "image/webp",
  bmp: "image/bmp",
  ico: "image/x-icon",
  svg: "image/svg+xml",
};

function extension(path: string): string {
  const name = path.slice(path.lastIndexOf("/") + 1);
  const dot = name.lastIndexOf(".");
  return dot >= 0 ? name.slice(dot + 1).toLowerCase() : "";
}

/** A picture's MIME type by its extension. */
export function pictureType(path: string): string | undefined {
  return TYPES[extension(path)];
}

/** A file shown as a picture, by its extension (as `picture::is_picture`). */
export function isPicture(path: string | null): boolean {
  return !!path && Object.prototype.hasOwnProperty.call(TYPES, extension(path));
}

/** A patch drawn as two pictures: a binary picture instead of "Binary file", or an svg (text to git) above its text. */
export function isPicturePatch(patch: Patch): boolean {
  const path = patch.newPath ?? patch.oldPath;
  return isPicture(path) && (patch.binary || extension(path ?? "") === "svg");
}

function bytesText(n: number): string {
  if (n < 1024) return `${n} B`;
  if (n < 1024 * 1024) return `${(n / 1024).toFixed(1)} KB`;
  return `${(n / 1024 / 1024).toFixed(1)} MB`;
}

type Shown =
  | { state: "loading" }
  | { state: "empty" }
  | { state: "error"; message: string }
  | { state: "shown"; url: string; bytes: number; size: [number, number] | null; broken: boolean };

type SideProps = {
  repoPath: string;
  spec: DiffSpec;
  sections: SectionFile[];
  section: number;
  left: boolean;
  /** The file's path on this side; null when the patch has no such side (added or deleted). */
  path: string | null;
};

function PictureSide({ repoPath, spec, sections, section, left, path }: SideProps) {
  const key = JSON.stringify([repoPath, spec, sections, section, left, path]);
  const label = left ? "Before" : "After";
  if (!path)
    return (
      <div className={`pic-side ${left ? "left" : "right"} none`}>
        <div className="pic-label">{label}</div>
        <p className="pic-note">{left ? "Added here" : "Deleted here"}</p>
      </div>
    );
  return (
    <div className={`pic-side ${left ? "left" : "right"}`}>
      <div className="pic-label">{label}</div>
      <Picture id={key} path={path} read={() => invoke<ArrayBuffer | number[]>("diff_picture", { path: repoPath, spec, sections, section, left, file: path })} />
    </div>
  );
}

/** A file's picture at a commit, for the Files tab, in place of "Binary file". */
export function FilePicture({ repoPath, commit, path }: { repoPath: string; commit: string | null; path: string }) {
  // No commit: a picture git ignores, read from the checkout's disk.
  const read = () =>
    commit === null
      ? invoke<ArrayBuffer | number[]>("ignored_picture", { path: repoPath, file: path })
      : invoke<ArrayBuffer | number[]>("file_picture", { path: repoPath, commit, file: path });
  return (
    <div className="pic-side file-pic">
      <Picture id={`${repoPath}:${commit ?? "disk"}:${path}`} path={path} read={read} />
    </div>
  );
}

/** A picture read by `read` (again when `id` changes), on the checkerboard with its size. */
function Picture({ id, path, read }: { id: string; path: string; read: () => Promise<ArrayBuffer | number[]> }) {
  const [shown, setShown] = useState<Shown>({ state: "loading" });

  useEffect(() => {
    let cancelled = false;
    let url: string | null = null;
    setShown({ state: "loading" });
    read()
      .then((body) => {
        if (cancelled) return;
        const bytes = body instanceof ArrayBuffer ? body : new Uint8Array(body).buffer;
        if (bytes.byteLength === 0) return setShown({ state: "empty" });
        url = URL.createObjectURL(new Blob([bytes], { type: TYPES[extension(path)] }));
        setShown({ state: "shown", url, bytes: bytes.byteLength, size: null, broken: false });
      })
      .catch((e) => !cancelled && setShown({ state: "error", message: String(e) }));
    return () => {
      cancelled = true;
      if (url) URL.revokeObjectURL(url);
    };
    // The id holds everything read.
  }, [id]); // eslint-disable-line react-hooks/exhaustive-deps

  return (
    <>
      {shown.state === "loading" && <p className="pic-note">Reading the picture…</p>}
      {shown.state === "empty" && <p className="pic-note">An empty file.</p>}
      {shown.state === "error" && <p className="pic-note warn">{shown.message}</p>}
      {shown.state === "shown" && (
        <>
          {shown.broken ? (
            <p className="pic-note warn">Not a picture the viewer can draw.</p>
          ) : (
            <div className="pic-frame">
              <img
                src={shown.url}
                alt={path}
                onLoad={(e) => {
                  const img = e.currentTarget;
                  setShown((s) => (s.state === "shown" ? { ...s, size: [img.naturalWidth, img.naturalHeight] } : s));
                }}
                onError={() => setShown((s) => (s.state === "shown" ? { ...s, broken: true } : s))}
              />
            </div>
          )}
          <div className="pic-meta">
            {shown.size && shown.size[0] > 0 ? `${shown.size[0]} × ${shown.size[1]} px · ` : ""}
            {bytesText(shown.bytes)}
          </div>
        </>
      )}
    </>
  );
}

type Props = {
  repoPath: string;
  spec: DiffSpec;
  /** The diff's sections as blame and links read them: each side's commit comes from these. */
  sections: SectionFile[];
  section: number;
  patch: Patch;
};

/** The old picture on the left, the new one on the right. */
export default function PictureDiff({ repoPath, spec, sections, section, patch }: Props) {
  return (
    <div className="pic-diff">
      <PictureSide repoPath={repoPath} spec={spec} sections={sections} section={section} left path={patch.oldPath} />
      <PictureSide repoPath={repoPath} spec={spec} sections={sections} section={section} left={false} path={patch.newPath} />
    </div>
  );
}
