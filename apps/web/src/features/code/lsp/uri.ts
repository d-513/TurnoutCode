// Files are named to a language server by `file://` URIs of the node's own folder (the node rewrites
// nothing), so the page builds them from the root the node reports, and reads them back the same way.
// Pure.

const encode = (path: string) => path.split("/").map(encodeURIComponent).join("/");

/** `rel` is a path in the branch (no leading slash). */
export const fileUri = (root: string, rel: string): string => `file://${encode(root.replace(/\/+$/, ""))}/${encode(rel)}`;

/** The branch path a URI names, or `null` if it is somewhere else (the toolchain's sources, `node_modules` of a parent…). */
export function relativeTo(root: string, uri: string): string | null {
  if (!uri.startsWith("file://")) return null;
  let path: string;
  try {
    path = decodeURIComponent(uri.slice("file://".length));
  } catch {
    return null;
  }
  const base = `${root.replace(/\/+$/, "")}/`;
  if (!path.startsWith(base)) return null;
  const rel = path.slice(base.length);
  return rel && !rel.split("/").includes("..") ? rel : null;
}

/** What is sent to a server as the project's root. */
export const rootUri = (root: string): string => `file://${encode(root.replace(/\/+$/, ""))}`;
