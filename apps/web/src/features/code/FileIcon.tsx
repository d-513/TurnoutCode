// The icon of a file or folder, as VS Code's Material Icon Theme draws it. The table is loaded with
// the first icon and every SVG on its own, so only what is on screen is fetched. Until then the
// place is kept free, so nothing moves.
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
function useIcon(path: string, kind: IconKind, open: boolean): string | null {
  return useSyncExternalStore(subscribe, () => (theme ? iconUrl(theme, iconFor(theme, path, kind, open, !dark?.matches)) : null));
}

export function FileIcon({ path, kind = "file", open = false, size = 16, className }: { path: string; kind?: IconKind; open?: boolean; size?: number; className?: string }) {
  const src = useIcon(path, kind, open);
  const box = cx("shrink-0 select-none", className);
  if (!src) return <span aria-hidden className={box} style={{ width: size, height: size }} />;
  return <img aria-hidden alt="" src={src} width={size} height={size} draggable={false} decoding="async" className={box} />;
}
