// File icons from Catppuccin Icons (Latte in light mode, Mocha in dark mode), paired with quiet
// monochrome folder outlines so git status colours stand out cleanly. The table is loaded with the
// first file icon and every SVG on its own; folders render inline with no fetch.
import { useSyncExternalStore } from "react";
import { cx } from "../../components/ui";
import { expandTheme, iconFor, iconUrl, type IconKind, type IconTheme } from "./iconTheme";

let theme: IconTheme | null = null;
let loading: Promise<void> | null = null;
const listeners = new Set<() => void>();
const dark = typeof window !== "undefined" && window.matchMedia ? window.matchMedia("(prefers-color-scheme: dark)") : null;

function subscribe(l: () => void) {
  listeners.add(l);
  loading ??= import("virtual:file-icons").then(
    (m) => {
      theme = expandTheme(m.theme, m.base);
      listeners.forEach((f) => f());
    },
    () => {
      loading = null;
    },
  );
  dark?.addEventListener("change", l);
  return () => {
    listeners.delete(l);
    dark?.removeEventListener("change", l);
  };
}

/** `null` while the table loads. */
function useFileIcon(path: string, enabled: boolean): string | null {
  return useSyncExternalStore(
    (l) => (enabled ? subscribe(l) : () => {}),
    () => (enabled && theme ? iconUrl(theme, iconFor(theme, path), !dark?.matches) : null),
  );
}

/** Monochrome folder outline matching Catppuccin's 16px rounded stroke geometry. */
function FolderSvg({ open, size, className }: { open: boolean; size: number; className?: string }) {
  return (
    <svg
      aria-hidden
      width={size}
      height={size}
      viewBox="0 0 16 16"
      fill="none"
      stroke="currentColor"
      strokeWidth={1.1}
      strokeLinecap="round"
      strokeLinejoin="round"
      className={cx("shrink-0 text-faint select-none", className)}
    >
      {open ? (
        <path d="m1.87 8 .7-2.74a1 1 0 01.96-.76h10.94a1 1 0 01.97 1.24l-1.75 7a1 1 0 01-.97.76H2A1.5 1.5 0 01.5 12V3.5a1 1 0 011-1h5a1 1 0 011 1v1" />
      ) : (
        <path d="M4.5 4.5H12c.83 0 1.5.67 1.5 1.5v6c0 .83-.67 1.5-1.5 1.5H2A1.5 1.5 0 01.5 12V3.5a1 1 0 011-1h5a1 1 0 011 1v1" />
      )}
    </svg>
  );
}

export function FileIcon({ path, kind = "file", open = false, size = 16, className }: { path: string; kind?: IconKind; open?: boolean; size?: number; className?: string }) {
  const src = useFileIcon(path, kind === "file");
  if (kind === "folder") return <FolderSvg open={open} size={size} className={className} />;
  const box = cx("shrink-0 select-none", className);
  if (!src) return <span aria-hidden className={box} style={{ width: size, height: size }} />;
  return <img aria-hidden alt="" src={src} width={size} height={size} draggable={false} decoding="async" className={box} />;
}
