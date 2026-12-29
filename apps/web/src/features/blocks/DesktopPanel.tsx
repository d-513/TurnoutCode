// The chat's screen (`docs/Computer_Use.md`): noVNC on `WS /blocks/{id}/vnc`, loaded only when the panel opens.
// View only until "Take over" (the node also drops input until then); the agent waits while the user drives.
// While view-only, the cursor is always visible (crosshair) and dragging over the screen captures a region PNG
// to copy, save, or attach directly into the chat composer.
import { useCallback, useEffect, useRef, useState, type PointerEvent, type ReactNode } from "react";
import type RFB from "@novnc/novnc";
import type { BlockId, DesktopState, ProjectId } from "../../bindings";
import { api, wsUrl } from "../../api/client";
import { NEEDS_HUB, useHubLink } from "../../api/hub";
import { notify } from "../../store/app";
import { IconCopy, IconPaperclip, IconScreenshot, IconX } from "../../components/icons";
import { Button, cx, ErrorLine } from "../../components/ui";
import { attachFiles } from "./Attachments";
import {
  captureFilename,
  clampActionBar,
  cropCanvasToPng,
  framebufferToOverlay,
  selectionFromDrag,
  type Box,
  type CaptureRect,
  type Point,
} from "./desktopCapture";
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
      // When wayvnc renders the cursor into the framebuffer and sends an empty cursor image, keep a visible
      // dot cursor while the user has control so the pointer never disappears.
      r.showDotCursor = true;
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
    r.showDotCursor = !viewOnly;
    if (!viewOnly) r.focus();
  }, [viewOnly, phase]);

  return phase;
}

const toBox = (r: DOMRect): Box => ({ left: r.left, top: r.top, width: r.width, height: r.height });

/** The agent's screen, whole: as a tab of its own or beside the chat. `actions` go at the end of its bar. */
export function DesktopPanel({
  blockId,
  projectId,
  desktop,
  actions,
}: {
  blockId: BlockId;
  projectId?: ProjectId;
  desktop: DesktopState;
  actions?: ReactNode;
}) {
  const offline = useHubLink().state === "offline";
  const [el, setEl] = useState<HTMLDivElement | null>(null);
  const stageRef = useRef<HTMLDivElement>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [captureBusy, setCaptureBusy] = useState<"copy" | "save" | "attach" | null>(null);
  const [copied, setCopied] = useState(false);
  const [zoom, toggleZoom] = useZoom("screen");
  const box = useBox(el);
  const taken = desktop.taken_over;
  const phase = useScreen(blockId, el, !offline, !taken, zoom === "fit");
  // noVNC scales the screen to its box, up as well as down.
  const scale = box.width && box.height && desktop.width && desktop.height ? Math.min(box.width / desktop.width, box.height / desktop.height) : 1;

  // Region capture state (only active when `!taken && phase === "open"`).
  const [selection, setSelection] = useState<CaptureRect | null>(null);
  const [dragging, setDragging] = useState(false);
  const dragStart = useRef<Point | null>(null);
  const [, bumpLayout] = useState(0);

  const canCapture = !offline && !taken && phase === "open";
  const canvasOf = useCallback(() => el?.querySelector("canvas") ?? null, [el]);

  // Clear selection whenever control mode, connection phase, or zoom changes.
  useEffect(() => {
    if (!canCapture) {
      setSelection(null);
      setDragging(false);
      dragStart.current = null;
    }
  }, [canCapture, zoom]);

  // Escape cancels an active capture selection.
  useEffect(() => {
    if (!selection) return;
    const onKey = (e: globalThis.KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        setSelection(null);
        setDragging(false);
        dragStart.current = null;
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [selection]);

  // Re-project the overlay box when the user scrolls the noVNC viewport in actual-size mode.
  useEffect(() => {
    if (!selection || !el) return;
    const onScroll = () => bumpLayout((n) => n + 1);
    el.addEventListener("scroll", onScroll, true);
    return () => el.removeEventListener("scroll", onScroll, true);
  }, [selection, el]);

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

  const onPointerDown = (e: PointerEvent<HTMLDivElement>) => {
    if (!canCapture || e.button !== 0) return;
    const canvas = canvasOf();
    if (!canvas || e.target !== canvas) return;
    e.preventDefault();
    try {
      e.currentTarget.setPointerCapture?.(e.pointerId);
    } catch {
      /* synthetic or inactive pointer */
    }
    const start = { x: e.clientX, y: e.clientY };
    dragStart.current = start;
    setDragging(true);
    setSelection(null);
    setCopied(false);
  };

  const onPointerMove = (e: PointerEvent<HTMLDivElement>) => {
    if (!dragging || !dragStart.current) return;
    const canvas = canvasOf();
    if (!canvas) return;
    const fb = { width: canvas.width || desktop.width, height: canvas.height || desktop.height };
    setSelection(selectionFromDrag(dragStart.current, { x: e.clientX, y: e.clientY }, toBox(canvas.getBoundingClientRect()), fb));
  };

  const finishDrag = (e: PointerEvent<HTMLDivElement>) => {
    if (!dragging || !dragStart.current) return;
    const canvas = canvasOf();
    if (canvas) {
      const fb = { width: canvas.width || desktop.width, height: canvas.height || desktop.height };
      setSelection(selectionFromDrag(dragStart.current, { x: e.clientX, y: e.clientY }, toBox(canvas.getBoundingClientRect()), fb));
    }
    dragStart.current = null;
    setDragging(false);
    try {
      e.currentTarget.releasePointerCapture?.(e.pointerId);
    } catch {
      /* capture already released */
    }
  };

  const selectFullScreen = () => {
    const canvas = canvasOf();
    const width = canvas?.width || desktop.width;
    const height = canvas?.height || desktop.height;
    if (width <= 0 || height <= 0) return;
    setSelection({ x: 0, y: 0, width, height });
    setDragging(false);
    setCopied(false);
  };

  const exportSelection = async (mode: "copy" | "save" | "attach") => {
    if (!selection) return;
    const canvas = canvasOf();
    if (!canvas) return;
    setCaptureBusy(mode);
    setError(null);
    try {
      const blob = await cropCanvasToPng(canvas, selection);
      const name = captureFilename(selection);
      if (mode === "copy") {
        if (typeof ClipboardItem === "undefined" || !navigator.clipboard?.write) {
          throw new Error("Image clipboard is not available in this browser; use Save PNG instead.");
        }
        await navigator.clipboard.write([new ClipboardItem({ "image/png": blob })]);
        setCopied(true);
        notify("info", `Copied ${selection.width}×${selection.height} screenshot`);
      } else if (mode === "save") {
        const url = URL.createObjectURL(blob);
        const a = document.createElement("a");
        a.href = url;
        a.download = name;
        document.body.appendChild(a);
        a.click();
        a.remove();
        setTimeout(() => URL.revokeObjectURL(url), 1000);
        setSelection(null);
      } else if (mode === "attach") {
        if (!projectId) throw new Error("Project context unavailable for attaching screenshot");
        const file = new File([blob], name, { type: "image/png" });
        await attachFiles(projectId, blockId, [file]);
        notify("info", `Attached ${name} to chat`);
        setSelection(null);
      }
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    } finally {
      setCaptureBusy(null);
    }
  };

  // Compute CSS overlay geometry for the current selection.
  const canvas = selection ? canvasOf() : null;
  const stageRect = selection && stageRef.current ? toBox(stageRef.current.getBoundingClientRect()) : null;
  const canvasRect = selection && canvas ? toBox(canvas.getBoundingClientRect()) : null;
  const fbSize = canvas ? { width: canvas.width || desktop.width, height: canvas.height || desktop.height } : { width: desktop.width, height: desktop.height };
  const overlayBox = selection && stageRect && canvasRect ? framebufferToOverlay(selection, canvasRect, stageRect, fbSize) : null;
  const barPos =
    overlayBox && stageRect && !dragging
      ? clampActionBar(overlayBox, { width: stageRect.width, height: stageRect.height }, { width: projectId ? 330 : 230, height: 36 })
      : null;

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
                    : "shrink-0 text-muted underline-offset-2 hover:text-fg hover:underline disabled:opacity-50"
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
        {!taken ? (
          <Button
            size="sm"
            variant="ghost"
            icon={<IconScreenshot size={13} />}
            disabled={!canCapture}
            title="Capture full screen (or drag on the screen to capture a region)"
            onClick={selectFullScreen}
          >
            <span className="hidden @min-[26rem]/pane:inline">Screenshot</span>
          </Button>
        ) : null}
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
      <div
        ref={stageRef}
        className={cx("relative min-h-0 flex-1 overflow-hidden bg-surface", taken && "outline-2 -outline-offset-2 outline-fg")}
      >
        {offline ? (
          <p className="p-4 text-sm text-muted">The screen needs the Hub, which can't be reached right now.</p>
        ) : (
          <>
            {/* Placed, not stretched: noVNC sizes its picture from this box, which must have a size of its own in every engine.
                In view-only mode, force a visible cursor (`crosshair` when open, `default` otherwise) so noVNC's `cursor: none`
                never hides the user's pointer. */}
            <div
              ref={setEl}
              data-testid="screen"
              data-cursor={taken ? "remote" : phase === "open" ? "crosshair" : "default"}
              onPointerDown={onPointerDown}
              onPointerMove={onPointerMove}
              onPointerUp={finishDrag}
              onPointerCancel={finishDrag}
              className={cx(
                "absolute inset-0 select-none",
                !taken && phase === "open" && "cursor-crosshair [&_canvas]:cursor-crosshair!",
                !taken && phase !== "open" && "cursor-default [&_canvas]:cursor-default!",
              )}
              style={{ touchAction: taken ? "none" : undefined }}
            />
            {selection && overlayBox ? (
              <div data-testid="capture-overlay" className="pointer-events-none absolute inset-0 z-10">
                {/* 4-panel dim scrim outside the selected region */}
                <div className="absolute inset-x-0 top-0 bg-fg/30" style={{ height: Math.max(0, overlayBox.top) }} />
                <div
                  className="absolute left-0 bg-fg/30"
                  style={{ top: Math.max(0, overlayBox.top), width: Math.max(0, overlayBox.left), height: overlayBox.height }}
                />
                <div
                  className="absolute right-0 bg-fg/30"
                  style={{
                    top: Math.max(0, overlayBox.top),
                    left: Math.max(0, overlayBox.left + overlayBox.width),
                    height: overlayBox.height,
                  }}
                />
                <div
                  className="absolute inset-x-0 bottom-0 bg-fg/30"
                  style={{ top: Math.max(0, overlayBox.top + overlayBox.height) }}
                />
                {/* Crisp ink cutout border + live W×H pixel badge */}
                <div
                  data-testid="capture-rect"
                  className="absolute outline-2 -outline-offset-1 outline-fg"
                  style={{
                    left: overlayBox.left,
                    top: overlayBox.top,
                    width: overlayBox.width,
                    height: overlayBox.height,
                  }}
                >
                  <span
                    data-testid="capture-dimensions"
                    className="absolute top-1.5 left-1.5 rounded bg-fg px-1.5 py-0.5 font-mono text-xs text-bg tabular-nums"
                  >
                    {selection.width}×{selection.height}
                  </span>
                </div>
                {/* Compact floating action bar once drag is released */}
                {barPos ? (
                  <div
                    role="toolbar"
                    aria-label="Screenshot actions"
                    className="pointer-events-auto absolute z-20 flex items-center gap-1 rounded-lg border border-line-strong bg-overlay px-1.5 py-1 shadow-pop"
                    style={{ left: barPos.left, top: barPos.top }}
                  >
                    <Button
                      size="xs"
                      variant="ghost"
                      icon={<IconCopy size={12} />}
                      busy={captureBusy === "copy"}
                      disabled={captureBusy !== null}
                      onClick={() => void exportSelection("copy")}
                    >
                      {copied ? "Copied" : "Copy PNG"}
                    </Button>
                    <Button
                      size="xs"
                      variant="ghost"
                      busy={captureBusy === "save"}
                      disabled={captureBusy !== null}
                      onClick={() => void exportSelection("save")}
                    >
                      Save PNG
                    </Button>
                    {projectId ? (
                      <Button
                        size="xs"
                        variant="primary"
                        icon={<IconPaperclip size={12} />}
                        busy={captureBusy === "attach"}
                        disabled={captureBusy !== null}
                        onClick={() => void exportSelection("attach")}
                      >
                        Attach to chat
                      </Button>
                    ) : null}
                    <Button
                      size="xs"
                      variant="ghost"
                      aria-label="Cancel screenshot"
                      disabled={captureBusy !== null}
                      onClick={() => setSelection(null)}
                    >
                      <IconX size={12} />
                    </Button>
                  </div>
                ) : null}
              </div>
            ) : null}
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
