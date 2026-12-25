// Pure geometry and PNG extraction for region & full-screen captures in `DesktopPanel`.
// Works accurately in both `fit` (scaled + letterboxed) and `actual` (1:1 scrolled) zoom modes
// because coordinates are mapped directly against the noVNC `<canvas>` bounding rect and its
// native framebuffer dimensions (`canvas.width × canvas.height`).

export type Size = { width: number; height: number };
export type Point = { x: number; y: number };
export type Box = { left: number; top: number; width: number; height: number };
/** Integer rectangle in native screen framebuffer pixels. */
export type CaptureRect = { x: number; y: number; width: number; height: number };

/** Minimum selection side in framebuffer pixels to treat a drag as an intentional capture. */
export const MIN_CAPTURE_PX = 4;

/** Map a viewport pointer coordinate `(clientX, clientY)` onto clamped integer framebuffer pixels. */
export function clientToFramebuffer(point: Point, canvasRect: Box, fb: Size): Point {
  if (canvasRect.width <= 0 || canvasRect.height <= 0 || fb.width <= 0 || fb.height <= 0) {
    return { x: 0, y: 0 };
  }
  const cx = Math.min(canvasRect.left + canvasRect.width, Math.max(canvasRect.left, point.x));
  const cy = Math.min(canvasRect.top + canvasRect.height, Math.max(canvasRect.top, point.y));
  const nx = (cx - canvasRect.left) / canvasRect.width;
  const ny = (cy - canvasRect.top) / canvasRect.height;
  return {
    x: Math.min(fb.width, Math.max(0, Math.round(nx * fb.width))),
    y: Math.min(fb.height, Math.max(0, Math.round(ny * fb.height))),
  };
}

/** Compute a clamped framebuffer selection rectangle from two pointer coordinates (`null` if too small). */
export function selectionFromDrag(
  start: Point,
  end: Point,
  canvasRect: Box,
  fb: Size,
  minPx = MIN_CAPTURE_PX,
): CaptureRect | null {
  const a = clientToFramebuffer(start, canvasRect, fb);
  const b = clientToFramebuffer(end, canvasRect, fb);
  const x = Math.min(a.x, b.x);
  const y = Math.min(a.y, b.y);
  const width = Math.abs(b.x - a.x);
  const height = Math.abs(b.y - a.y);
  if (width < minPx || height < minPx) return null;
  return { x, y, width, height };
}

/** Project a framebuffer rectangle back into CSS pixels relative to the overlay container. */
export function framebufferToOverlay(rect: CaptureRect, canvasRect: Box, overlayRect: Box, fb: Size): Box {
  if (fb.width <= 0 || fb.height <= 0 || canvasRect.width <= 0 || canvasRect.height <= 0) {
    return { left: 0, top: 0, width: 0, height: 0 };
  }
  const sx = canvasRect.width / fb.width;
  const sy = canvasRect.height / fb.height;
  return {
    left: canvasRect.left - overlayRect.left + rect.x * sx,
    top: canvasRect.top - overlayRect.top + rect.y * sy,
    width: rect.width * sx,
    height: rect.height * sy,
  };
}

/** Place the compact capture action bar near `selection` without clipping outside `container`. */
export function clampActionBar(selection: Box, container: Size, bar: Size, gap = 8): { left: number; top: number } {
  const pad = 8;
  const maxLeft = Math.max(pad, container.width - bar.width - pad);
  const left = Math.min(maxLeft, Math.max(pad, selection.left + selection.width - bar.width));
  // Prefer below the selection; if that overflows, place above; else tuck inside the top-right.
  const below = selection.top + selection.height + gap;
  const above = selection.top - bar.height - gap;
  let top: number;
  if (below + bar.height + pad <= container.height) {
    top = below;
  } else if (above >= pad) {
    top = above;
  } else {
    top = Math.min(Math.max(pad, container.height - bar.height - pad), Math.max(pad, selection.top + pad));
  }
  return { left: Math.round(left), top: Math.round(top) };
}

/** Deterministic PNG filename for a captured region (`screen-640x400.png`). */
export function captureFilename(rect: Pick<CaptureRect, "width" | "height">): string {
  return `screen-${rect.width}x${rect.height}.png`;
}

/** Crop `rect` from the live noVNC `<canvas>` and return a lossless PNG `Blob`. */
export async function cropCanvasToPng(canvas: HTMLCanvasElement, rect: CaptureRect): Promise<Blob> {
  const out = document.createElement("canvas");
  out.width = Math.max(1, rect.width);
  out.height = Math.max(1, rect.height);
  const ctx = out.getContext("2d");
  if (!ctx) throw new Error("Canvas 2D context is unavailable");
  ctx.drawImage(canvas, rect.x, rect.y, rect.width, rect.height, 0, 0, out.width, out.height);
  return new Promise<Blob>((resolve, reject) => {
    out.toBlob((blob) => {
      if (blob) resolve(blob);
      else reject(new Error("Could not encode screenshot as PNG"));
    }, "image/png");
  });
}
