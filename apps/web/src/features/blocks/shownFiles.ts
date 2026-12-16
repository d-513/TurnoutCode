// What agents show in a chat (`SessionPayload` `media`, Rust `protocol::media`), the pure part. Drawn by `Media.tsx`.
import type { ArtifactList, SessionPayload } from "../../bindings";

export type Shown = Extract<SessionPayload, { type: "media" }>;

const base = (mime: string) => mime.split(";")[0].trim().toLowerCase();

/** How the chat shows it: inline when the Hub has the bytes and a browser can show them, else as a line. */
export function looks(f: Shown): "image" | "audio" | "video" | "line" {
  if (!f.hash) return "line";
  const m = base(f.mime);
  // Mirrors `media::shown_inline`: the Hub serves nothing else for the browser to show.
  if (/^image\/(png|jpeg|gif|webp|avif|bmp|svg\+xml|x-icon)$/.test(m)) return "image";
  if (/^audio\/(mpeg|wav|ogg|mp4|flac|webm)$/.test(m)) return "audio";
  if (/^video\/(mp4|webm|quicktime)$/.test(m)) return "video";
  return "line";
}

/**
 * The project's artifact that a Markdown image or link of an agent points at: a path in the artifacts folder
 * (`…/.artifacts/x.png`, `$TURNOUT_ARTIFACTS/x.png`), or a relative path the artifacts have. `null`: anything else,
 * which is never loaded.
 */
export function artifactPath(src: string, list: ArtifactList | null): string | null {
  let s = src.trim();
  if (!s || /^[a-z][a-z0-9+.-]*:/i.test(s.replace(/^file:\/\//i, ""))) return null;
  s = s.replace(/^file:\/\//i, "");
  try {
    s = decodeURIComponent(s);
  } catch {
    /* as it is */
  }
  s = s.split(/[?#]/)[0];
  const marked = /(?:^|\/)\.artifacts\/(.+)$/.exec(s)?.[1] ?? /^\$\{?TURNOUT_ARTIFACTS\}?\/(.+)$/.exec(s)?.[1];
  const path = (marked ?? (s.startsWith("/") ? null : s.replace(/^(\.\/)+/, "")))?.replace(/\/{2,}/g, "/");
  if (!path || path.split("/").includes("..")) return null;
  // Only what the artifacts have: a relative path may as well be a file of the branch.
  return list?.files.some((f) => f.path === path) ? path : null;
}
