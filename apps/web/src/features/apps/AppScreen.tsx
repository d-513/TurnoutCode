// Live interactive GUI viewer for a `gui = true` command in the Application page: noVNC over
// `WS /apps/runs/{id}/screen`, dynamically imported only when a GUI screen is shown.
// View-only by default (so scrolling the App page never accidentally clicks inside the app, and
// dragging over the screen captures a region PNG); clicking "Take control" enables live mouse
// and keyboard testing with the 2px ink outline (DESIGN.md, "The Whole Picture Rule").
import { useCallback, useEffect, useRef, useState, type PointerEvent } from "react";
import type RFB from "@novnc/novnc";
import type { DesktopState, RunId } from "../../bindings";
import { api, wsUrl } from "../../api/client";
import { NEEDS_HUB } from "../../api/hub";
import { IconCopy, IconMaximize, IconMonitor, IconScreenshot, IconX } from "../../components/icons";
import { Button, cx, ErrorLine, IconButton } from "../../components/ui";
import { appScreenFacts } from "../../lib/apps";
import { notify } from "../../store/app";
import {
  captureFilename,
  clampActionBar,
  cropCanvasToPng,
  framebufferToOverlay,
  selectionFromDrag,
  type Box,
  type CaptureRect,
  type Point,
} from "../blocks/desktopCapture";
import { windowName } from "../blocks/desktopView";
import { useBox, useZoom, zoomWords } from "../blocks/fit";

type Phase = "connecting" | "open" | "closed";

/** One RFB connection to a GUI app run's Sway screen. */
function useAppScreen(runId: RunId, el: HTMLDivElement | null, enabled: boolean, viewOnly: boolean, fit: boolean) {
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
      const r = new Rfb(el, wsUrl(`/apps/runs/${encodeURIComponent(runId)}/screen`), { wsProtocols: ["binary"] });
      r.scaleViewport = fitRef.current;
      r.clipViewport = false;
      r.resizeSession = false;
      r.viewOnly = true;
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
  }, [runId, el, enabled]);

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

export function AppScreen({
  runId,
  command,
  desktop,
  offline,
}: {
  runId: RunId;
  command: string;
  desktop: DesktopState;
  offline: boolean;
}) {
  const [state, setState] = useState<DesktopState>(desktop);
  useEffect(() => {
    setState(desktop);
  }, [desktop]);

  const [el, setEl] = useState<HTMLDivElement | null>(null);
  const stageRef = useRef<HTMLDivElement>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [expanded, setExpanded] = useState(false);
  const [captureBusy, setCaptureBusy] = useState<"copy" | "save" | null>(null);
  const [copied, setCopied] = useState(false);
  const [zoom, toggleZoom] = useZoom("screen");
  const box = useBox(el);
  const taken = state.taken_over;
  const phase = useAppScreen(runId, el, !offline, !taken, zoom === "fit");
  const scale =
    box.width && box.height && state.width && state.height
      ? Math.min(box.width / state.width, box.height / state.height)
      : 1;

  // Region screenshot capture while view-only.
  const [selection, setSelection] = useState<CaptureRect | null>(null);
  const [dragging, setDragging] = useState(false);
  const dragStart = useRef<Point | null>(null);
  const [, bumpLayout] = useState(0);

  const canCapture = !offline && !taken && phase === "open";
  const canvasOf = useCallback(() => el?.querySelector("canvas") ?? null, [el]);

  useEffect(() => {
    if (!canCapture) {
      setSelection(null);
      setDragging(false);
      dragStart.current = null;
    }
  }, [canCapture, zoom, expanded]);

  // Escape cancels a screenshot selection, or exits expanded full-viewport mode when not controlling the app.
  useEffect(() => {
    if (!selection && (!expanded || taken)) return;
    const onKey = (e: globalThis.KeyboardEvent) => {
      if (e.key !== "Escape") return;
      if (selection) {
        e.preventDefault();
        setSelection(null);
        setDragging(false);
        dragStart.current = null;
      } else if (expanded && !taken) {
        e.preventDefault();
        setExpanded(false);
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [selection, expanded, taken]);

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
      const updated = await api.takeAppDesktop(runId, { taken: next, focus: focus ?? null });
      setState(updated);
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
    dragStart.current = { x: e.clientX, y: e.clientY };
    setDragging(true);
    setSelection(null);
    setCopied(false);
  };

  const onPointerMove = (e: PointerEvent<HTMLDivElement>) => {
    if (!dragging || !dragStart.current) return;
    const canvas = canvasOf();
    if (!canvas) return;
    const fb = { width: canvas.width || state.width, height: canvas.height || state.height };
    setSelection(selectionFromDrag(dragStart.current, { x: e.clientX, y: e.clientY }, toBox(canvas.getBoundingClientRect()), fb));
  };

  const finishDrag = (e: PointerEvent<HTMLDivElement>) => {
    if (!dragging || !dragStart.current) return;
    const canvas = canvasOf();
    if (canvas) {
      const fb = { width: canvas.width || state.width, height: canvas.height || state.height };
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
    const width = canvas?.width || state.width;
    const height = canvas?.height || state.height;
    if (width <= 0 || height <= 0) return;
    setSelection({ x: 0, y: 0, width, height });
    setDragging(false);
    setCopied(false);
  };

  const exportSelection = async (mode: "copy" | "save") => {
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
      } else {
        const url = URL.createObjectURL(blob);
        const a = document.createElement("a");
        a.href = url;
        a.download = name;
        document.body.appendChild(a);
        a.click();
        a.remove();
        setTimeout(() => URL.revokeObjectURL(url), 1000);
        setSelection(null);
      }
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    } finally {
      setCaptureBusy(null);
    }
  };

  const canvas = selection ? canvasOf() : null;
  const stageRect = selection && stageRef.current ? toBox(stageRef.current.getBoundingClientRect()) : null;
  const canvasRect = selection && canvas ? toBox(canvas.getBoundingClientRect()) : null;
  const fbSize = canvas ? { width: canvas.width || state.width, height: canvas.height || state.height } : { width: state.width, height: state.height };
  const overlayBox = selection && stageRect && canvasRect ? framebufferToOverlay(selection, canvasRect, stageRect, fbSize) : null;
  const barPos =
    overlayBox && stageRect && !dragging
      ? clampActionBar(overlayBox, { width: stageRect.width, height: stageRect.height }, { width: 224, height: 36 })
      : null;

  const aspect = state.width > 0 && state.height > 0 ? `${state.width} / ${state.height}` : "16 / 10";

  return (
    <div
      role="region"
      aria-label={`${command} screen`}
      className={cx(
        "@container/app-screen flex flex-col overflow-hidden bg-bg",
        expanded
          ? "inset-view fixed z-50"
          : "rounded-xl outline -outline-offset-1 outline-line",
      )}
    >
      <header className="flex min-h-10 shrink-0 items-center gap-2 border-b border-line bg-pane py-1 pr-2 pl-3">
        <IconMonitor size={14} className="shrink-0 text-faint" />
        {state.windows.length > 0 ? (
          <nav aria-label="Windows" className="scrollbar-none flex min-w-0 flex-1 gap-3 overflow-x-auto text-xs">
            {state.windows.map((w) => (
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
          <span className="min-w-0 flex-1 truncate text-xs text-faint">Waiting for window…</span>
        )}
        <span className="hidden shrink-0 text-xs text-faint tabular-nums @min-[36rem]/app-screen:inline">
          {appScreenFacts(state)}
        </span>
        <Button
          size="xs"
          variant="ghost"
          aria-pressed={zoom === "actual"}
          title={zoom === "fit" ? "Show the screen at its own size and scroll" : "Show the whole screen"}
          onClick={toggleZoom}
        >
          {zoomWords(zoom, scale)}
        </Button>
        {!taken ? (
          <Button
            size="xs"
            variant="ghost"
            icon={<IconScreenshot size={13} />}
            disabled={!canCapture}
            title="Capture full screen (or drag on the screen to capture a region)"
            onClick={selectFullScreen}
          >
            <span className="hidden @min-[28rem]/app-screen:inline">Screenshot</span>
          </Button>
        ) : null}
        <Button
          size="xs"
          variant={taken ? "primary" : "secondary"}
          disabled={offline || busy || phase !== "open"}
          title={offline ? NEEDS_HUB : taken ? "Return to view-only mode" : "Enable interactive mouse and keyboard testing"}
          onClick={() => void take(!taken)}
        >
          {taken ? "Stop control" : "Take control"}
        </Button>
        <IconButton
          size="xs"
          label={expanded ? "Exit full screen" : "Full screen"}
          onClick={() => setExpanded((e) => !e)}
        >
          {expanded ? <IconX size={14} /> : <IconMaximize size={14} />}
        </IconButton>
      </header>
      <ErrorLine error={error} className="px-3 pt-2" />
      <div
        ref={stageRef}
        className={cx(
          "relative w-full overflow-hidden bg-surface",
          expanded ? "min-h-0 flex-1" : "min-h-[320px] max-h-[68vh]",
          taken && "outline-2 -outline-offset-2 outline-fg",
        )}
        style={expanded ? undefined : { aspectRatio: aspect }}
      >
        {offline ? (
          <p className="p-4 text-sm text-muted">The screen needs the Hub, which can't be reached right now.</p>
        ) : (
          <>
            <div
              ref={setEl}
              data-testid="app-screen"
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
