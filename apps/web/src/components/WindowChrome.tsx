// Title bar replacement for the frameless desktop window: drag handling plus the
// minimize / maximize / close buttons. Renders nothing in a browser.
import type { MouseEvent, ReactNode } from "react";
import { isMac, isTauri, windowControls } from "../lib/tauri";
import { cx } from "./ui";

const INTERACTIVE = "a,button,input,textarea,select,label,[role=menu],[role=dialog],[data-no-drag]";

/** Spread on a bar to make its empty space move the window (double click maximizes). */
export function dragRegion() {
  if (!isTauri()) return {};
  return {
    onMouseDown: (e: MouseEvent) => {
      if (e.button !== 0 || (e.target as Element).closest(INTERACTIVE)) return;
      e.preventDefault();
      if (e.detail === 2) windowControls.toggleMaximize();
      else windowControls.startDragging();
    },
  };
}

/** macOS keeps its traffic lights; whatever sits in the top-left corner makes room for them. */
export const trafficLightInset = () => isTauri() && isMac();

export function WindowControls({ className }: { className?: string }) {
  if (!isTauri() || isMac()) return null;
  return (
    <div role="group" aria-label="Window" className={cx("flex shrink-0 items-center self-stretch", className)}>
      <ControlButton label="Minimize" onClick={windowControls.minimize}>
        <path d="M1 5.5h9" />
      </ControlButton>
      <ControlButton label="Maximize" onClick={windowControls.toggleMaximize}>
        <rect x="1.5" y="1.5" width="8" height="8" rx="1.5" />
      </ControlButton>
      <ControlButton label="Close window" onClick={windowControls.close} danger>
        <path d="m1.5 1.5 8 8m0-8-8 8" />
      </ControlButton>
    </div>
  );
}

function ControlButton({ label, onClick, danger, children }: { label: string; onClick: () => void; danger?: boolean; children: ReactNode }) {
  return (
    <button
      type="button"
      aria-label={label}
      tabIndex={-1}
      onClick={onClick}
      className={cx(
        "grid h-full w-10 place-items-center text-faint transition-colors hover:text-fg",
        danger ? "hover:bg-err/80" : "hover:bg-white/[0.06]",
      )}
    >
      <svg width="11" height="11" viewBox="0 0 11 11" fill="none" stroke="currentColor" strokeWidth="1.1" strokeLinecap="round" aria-hidden>
        {children}
      </svg>
    </button>
  );
}

/** Bar for screens without the app shell (sign-in). */
export function BareTitleBar() {
  if (!isTauri()) return null;
  return (
    <div {...dragRegion()} className="fixed inset-x-0 top-0 z-50 flex h-[var(--header-h)] justify-end">
      <WindowControls />
    </div>
  );
}

/**
 * The webview's own right-click menu (Back, Reload, …) is a native toolkit menu that makes no
 * sense here. Keep it where it is useful: text fields and selected text.
 */
export function suppressNativeContextMenu() {
  if (!isTauri()) return;
  window.addEventListener("contextmenu", (e) => {
    const editable = (e.target as Element | null)?.closest?.("input,textarea,[contenteditable],.xterm");
    if (!editable && !window.getSelection()?.toString()) e.preventDefault();
  });
}
