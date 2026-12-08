import type { GithubRepo } from "./types";

// Links in a commit message, as GitLens's autolinks and the JetBrains log's issue navigation
// make them: addresses, #123 on GitHub, and ids of the repo's own commits. The message stays
// plain text; the details pane wraps these pieces in elements of its own.

export type Piece =
  | { kind: "text"; text: string }
  | { kind: "url"; text: string; url: string }
  | { kind: "commit"; text: string; oid: string };

/** An address, #123, or a run of 7 to 40 hex digits that is a word of its own. */
const FIND = /(https?:\/\/[^\s<>"'`]+)|(?<![\w&/#])#(\d{1,7})\b|(?<![\w/.-])([0-9a-fA-F]{7,40})(?![\w/-])/g;

/** Hex runs worth looking up: with a digit, so words such as "defaced" are left alone. */
export function commitCandidates(text: string): string[] {
  const found = new Set<string>();
  for (const m of text.matchAll(FIND)) if (m[3] && /\d/.test(m[3])) found.add(m[3].toLowerCase());
  return [...found];
}

/** An address without the punctuation that ends the sentence around it. */
function trimUrl(url: string): string {
  let u = url;
  for (;;) {
    const last = u[u.length - 1];
    if (".,;:!?'\"".includes(last)) u = u.slice(0, -1);
    else if (last === ")" && (u.match(/\(/g)?.length ?? 0) < (u.match(/\)/g)?.length ?? 0)) u = u.slice(0, -1);
    else if (last === "]" && !u.includes("[")) u = u.slice(0, -1);
    else return u;
  }
}

/**
 * The message's text cut into plain text and links. `commits` maps the hex runs looked up to
 * the full ids of the repo's commits; runs not in it stay text.
 */
export function splitMessage(text: string, github: GithubRepo | null, commits: Map<string, string>): Piece[] {
  const pieces: Piece[] = [];
  let at = 0;
  const plain = (to: number) => {
    if (to > at) pieces.push({ kind: "text", text: text.slice(at, to) });
  };
  for (const m of text.matchAll(FIND)) {
    const start = m.index ?? 0;
    if (m[1]) {
      const url = trimUrl(m[1]);
      plain(start);
      pieces.push({ kind: "url", text: url, url });
      at = start + url.length;
    } else if (m[2]) {
      if (!github) continue;
      plain(start);
      pieces.push({ kind: "url", text: m[0], url: `https://github.com/${github.owner}/${github.name}/issues/${m[2]}` });
      at = start + m[0].length;
    } else if (m[3]) {
      const oid = commits.get(m[3].toLowerCase());
      if (!oid) continue;
      plain(start);
      pieces.push({ kind: "commit", text: m[3], oid });
      at = start + m[3].length;
    }
  }
  plain(text.length);
  return pieces;
}

/** `Co-authored-by:` trailers: each co-author's name and email, in the message's order. */
export function coAuthors(message: string): { name: string; email: string }[] {
  const found: { name: string; email: string }[] = [];
  for (const m of message.matchAll(/^co-authored-by:[ \t]*(.*?)[ \t]*<([^>\n]*)>[ \t]*$/gim)) {
    const name = m[1].trim() || m[2];
    if (!found.some((f) => f.email.toLowerCase() === m[2].toLowerCase())) found.push({ name, email: m[2] });
  }
  return found;
}
