// The chat's screen (`docs/Computer_Use.md`): noVNC on `WS /blocks/{id}/vnc`, loaded only when the panel opens.
// View only until "Take over" (the node also drops input until then); the agent waits while the user drives.
import { useEffect, useRef, useState } from "react";
import type RFB from "@novnc/novnc";
import type { BlockId, DesktopState } from "../../bindings";
import { api, wsUrl } from "../../api/client";
import { NEEDS_HUB, useHubLink } from "../../api/hub";
import { Button, ErrorLine, IconButton } from "../../components/ui";
import { IconX } from "../../components/icons";
import { screenFacts, windowName } from "./desktopView";

type Phase = "connecting" | "open" | "closed";

/** One RFB connection while the panel is shown. */
function useScreen(blockId: BlockId, el: HTMLDivElement | null, enabled: boolean, viewOnly: boolean) {
  const [phase, setPhase] = useState<Phase>("connecting");
  const rfb = useRef<RFB | null>(null);

  useEffect(() => {
    if (!enabled || !el) return;
    let gone = false;
    setPhase("connecting");
    void import("@novnc/novnc").then(({ default: Rfb }) => {
      if (gone) return;
      const r = new Rfb(el, wsUrl(`/blocks/${encodeURIComponent(blockId)}/vnc`), { wsProtocols: ["binary"] });
      r.scaleViewport = true;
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

  useEffect(() => {
    const r = rfb.current;
    if (!r) return;
    r.viewOnly = viewOnly;
    if (!viewOnly) r.focus();
  }, [viewOnly, phase]);

  return phase;
}

export function DesktopPanel({ blockId, desktop, onClose }: { blockId: BlockId; desktop: DesktopState; onClose(): void }) {
  const offline = useHubLink().state === "offline";
  const [el, setEl] = useState<HTMLDivElement | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const taken = desktop.taken_over;
  const phase = useScreen(blockId, el, !offline, !taken);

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
    <div className="flex h-full min-h-0 flex-col bg-bg" role="region" aria-label="Screen">
      <header className="flex shrink-0 items-center gap-2 border-b border-line py-2 pr-2 pl-4">
        <div className="min-w-0 flex-1">
          <h2 className="truncate text-sm font-semibold text-fg">The agent's screen</h2>
          <p className="truncate text-xs text-faint">{screenFacts(desktop)}</p>
        </div>
        <Button
          size="sm"
          variant="ghost"
          disabled={offline || busy || phase !== "open"}
          title={offline ? NEEDS_HUB : taken ? "The agent can use the screen again" : "The agent waits while you use it"}
          onClick={() => void take(!taken)}
        >
          {taken ? "Give back" : "Take over"}
        </Button>
        <IconButton label="Close" onClick={onClose}>
          <IconX size={14} />
        </IconButton>
      </header>
      {desktop.windows.length > 0 ? (
        <nav aria-label="Windows" className="scrollbar-none flex shrink-0 gap-3 overflow-x-auto border-b border-line px-4 py-1.5 text-xs">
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
      ) : null}
      <ErrorLine error={error} className="px-4 pt-2" />
      <div className="relative flex min-h-0 flex-1 p-4">
        {offline ? (
          <p className="text-sm text-muted">The screen needs the Hub, which can't be reached right now.</p>
        ) : (
          <>
            <div
              ref={setEl}
              data-testid="screen"
              className={taken ? "min-h-0 flex-1 border border-fg" : "min-h-0 flex-1 border border-line"}
              style={{ touchAction: taken ? "none" : undefined }}
            />
            {phase !== "open" ? (
              <p className="absolute inset-x-0 top-1/2 text-center text-sm text-muted">
                {phase === "connecting" ? "Connecting." : "The screen closed the connection."}
              </p>
            ) : null}
          </>
        )}
      </div>
    </div>
  );
}
