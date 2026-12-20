// The chat's screen (`docs/Computer_Use.md`): noVNC on `WS /blocks/{id}/vnc`, loaded only when the panel opens.
// View only until "Take over" (the node also drops input until then); the agent waits while the user drives.
import { useEffect, useRef, useState, type ReactNode } from "react";
import type RFB from "@novnc/novnc";
import type { BlockId, DesktopState } from "../../bindings";
import { api, wsUrl } from "../../api/client";
import { NEEDS_HUB, useHubLink } from "../../api/hub";
import { Button, cx, ErrorLine } from "../../components/ui";
import { screenFacts, windowName } from "./desktopView";
import { useBox, useZoom, zoomWords } from "./fit";

type Phase = "connecting" | "open" | "closed";

/** One RFB connection while the panel is shown. */
function useScreen(blockId: BlockId, el: HTMLDivElement | null, enabled: boolean, viewOnly: boolean, fit: boolean) {
  const [phase, setPhase] = useState<Phase>("connecting");
  const rfb = useRef<RFB | null>(null);
  const fitRef = useRef(fit);
  fitRef.current = fit;

  useEffect(() => {
    if (!enabled || !el) return;
    let gone = false;
    setPhase("connecting");
    void import("@novnc/novnc").then(({ default: Rfb }) => {
      if (gone) return;
      const r = new Rfb(el, wsUrl(`/blocks/${encodeURIComponent(blockId)}/vnc`), { wsProtocols: ["binary"] });
      r.scaleViewport = fitRef.current;
      r.clipViewport = false;
      r.resizeSession = false;
      r.viewOnly = true;
      r.background = "transparent";
      r.qualityLevel = 8;
      r.addEventListener("connect", () => setPhase("open"));
      r.addEventListener("disconnect", () => setPhase("closed"));
      rfb.current = r;
    });
    return () => {
      gone = true;
      rfb.current?.disconnect();
      rfb.current = null;
    };
  }, [blockId, el, enabled]);

  // Whole in its box, or at its own size with the box scrolling (noVNC's screen element scrolls).
  useEffect(() => {
    if (rfb.current) rfb.current.scaleViewport = fit;
  }, [fit, phase]);

  useEffect(() => {
    const r = rfb.current;
    if (!r) return;
    r.viewOnly = viewOnly;
    if (!viewOnly) r.focus();
  }, [viewOnly, phase]);

  return phase;
}

/** The agent's screen, whole: as a tab of its own or beside the chat. `actions` go at the end of its bar. */
export function DesktopPanel({ blockId, desktop, actions }: { blockId: BlockId; desktop: DesktopState; actions?: ReactNode }) {
  const offline = useHubLink().state === "offline";
  const [el, setEl] = useState<HTMLDivElement | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [zoom, toggleZoom] = useZoom("screen");
  const box = useBox(el);
  const taken = desktop.taken_over;
  const phase = useScreen(blockId, el, !offline, !taken, zoom === "fit");
  // noVNC scales the screen to its box, up as well as down.
  const scale = box.width && box.height && desktop.width && desktop.height ? Math.min(box.width / desktop.width, box.height / desktop.height) : 1;

  const take = async (next: boolean, focus?: number) => {
    setBusy(true);
    setError(null);
    try {
      await api.takeDesktop(blockId, { taken: next, focus: focus ?? null });
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="@container/pane flex h-full min-h-0 flex-col bg-bg" role="region" aria-label="Screen">
      <header className="flex min-h-10 shrink-0 items-center gap-2 border-b border-line py-1 pr-2 pl-3">
        {desktop.windows.length > 0 ? (
          <nav aria-label="Windows" className="scrollbar-none flex min-w-0 flex-1 gap-3 overflow-x-auto text-xs">
            {desktop.windows.map((w) => (
              <button
                key={w.id}
                type="button"
                disabled={offline || busy}
                aria-current={w.focused || undefined}
                title={`Focus ${windowName(w)}`}
                onClick={() => void take(taken, w.id)}
                className={
                  w.focused
                    ? "shrink-0 text-fg underline underline-offset-2"
                    : "shrink-0 text-muted underline-offset-2 transition-colors hover:text-fg hover:underline disabled:opacity-50"
                }
              >
                {windowName(w)}
              </button>
            ))}
          </nav>
        ) : (
          <span className="min-w-0 flex-1 truncate text-xs text-faint">No windows</span>
        )}
        <span className="hidden shrink-0 text-xs text-faint tabular-nums @min-[34rem]/pane:inline">{screenFacts(desktop)}</span>
        <Button size="sm" variant="ghost" aria-pressed={zoom === "actual"} title={zoom === "fit" ? "Show the screen at its own size and scroll" : "Show the whole screen"} onClick={toggleZoom}>
          {zoomWords(zoom, scale)}
        </Button>
        <Button
          size="sm"
          variant="ghost"
          disabled={offline || busy || phase !== "open"}
          title={offline ? NEEDS_HUB : taken ? "The agent can use the screen again" : "The agent waits while you use it"}
          onClick={() => void take(!taken)}
        >
          {taken ? "Give back" : "Take over"}
        </Button>
        {actions}
      </header>
      <ErrorLine error={error} className="px-4 pt-2" />
      <div className={cx("relative min-h-0 flex-1 bg-surface", taken && "outline-2 -outline-offset-2 outline-fg")}>
        {offline ? (
          <p className="p-4 text-sm text-muted">The screen needs the Hub, which can't be reached right now.</p>
        ) : (
          <>
            {/* Placed, not stretched: noVNC sizes its picture from this box, which must have a size of its own in every engine. */}
            <div ref={setEl} data-testid="screen" className="absolute inset-0" style={{ touchAction: taken ? "none" : undefined }} />
            {phase !== "open" ? (
              <p className="pointer-events-none absolute inset-x-0 top-1/2 text-center text-sm text-muted">
                {phase === "connecting" ? "Connecting." : "The screen closed the connection."}
              </p>
            ) : null}
          </>
        )}
      </div>
    </div>
  );
}
