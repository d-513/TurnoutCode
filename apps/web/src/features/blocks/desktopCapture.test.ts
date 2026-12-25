import { describe, expect, it } from "vitest";
import {
  captureFilename,
  clampActionBar,
  clientToFramebuffer,
  framebufferToOverlay,
  selectionFromDrag,
} from "./desktopCapture";

describe("desktopCapture geometry", () => {
  const fb = { width: 1280, height: 800 };

  it("maps pointer coordinates accurately in fit mode with horizontal letterboxing (wide box)", () => {
    // Container is 1000×400; 1280×800 scales by 0.5 to 640×400 centered horizontally (180px margin each side).
    const canvasRect = { left: 280, top: 60, width: 640, height: 400 };
    const overlayRect = { left: 100, top: 60, width: 1000, height: 400 };

    // Top-left of canvas -> (0, 0)
    expect(clientToFramebuffer({ x: 280, y: 60 }, canvasRect, fb)).toEqual({ x: 0, y: 0 });
    // Center of canvas -> (640, 400)
    expect(clientToFramebuffer({ x: 600, y: 260 }, canvasRect, fb)).toEqual({ x: 640, y: 400 });
    // Dragging inside the letterbox margin clamps cleanly to canvas edge.
    expect(clientToFramebuffer({ x: 120, y: 500 }, canvasRect, fb)).toEqual({ x: 0, y: 800 });

    const sel = selectionFromDrag({ x: 380, y: 110 }, { x: 600, y: 260 }, canvasRect, fb);
    expect(sel).toEqual({ x: 200, y: 100, width: 440, height: 300 });
    expect(framebufferToOverlay(sel!, canvasRect, overlayRect, fb)).toEqual({
      left: 280,
      top: 50,
      width: 220,
      height: 150,
    });
  });

  it("maps pointer coordinates accurately in fit mode with vertical letterboxing (tall box)", () => {
    // 640×800 box -> 1280×800 scales by 0.5 to 640×400 centered vertically (200px top/bottom bars).
    const canvasRect = { left: 50, top: 240, width: 640, height: 400 };
    const overlayRect = { left: 50, top: 40, width: 640, height: 800 };

    // Reverse drag (bottom-right to top-left) produces normalized positive width/height.
    const sel = selectionFromDrag({ x: 370, y: 440 }, { x: 150, y: 340 }, canvasRect, fb);
    expect(sel).toEqual({ x: 200, y: 200, width: 440, height: 200 });
    expect(framebufferToOverlay(sel!, canvasRect, overlayRect, fb)).toEqual({
      left: 100,
      top: 300,
      width: 220,
      height: 100,
    });
  });

  it("maps pointer coordinates accurately in actual (1:1 scrolled) zoom mode", () => {
    // 1280×800 canvas at 1:1 scrolled 300px right and 150px down inside an overlay starting at (100, 50).
    const overlayRect = { left: 100, top: 50, width: 600, height: 400 };
    const canvasRect = { left: 100 - 300, top: 50 - 150, width: 1280, height: 800 };

    // Viewport point (200, 150) corresponds to (100, 100) inside overlay -> (400, 250) in framebuffer!
    expect(clientToFramebuffer({ x: 200, y: 150 }, canvasRect, fb)).toEqual({ x: 400, y: 250 });

    const sel = selectionFromDrag({ x: 200, y: 150 }, { x: 450, y: 350 }, canvasRect, fb);
    expect(sel).toEqual({ x: 400, y: 250, width: 250, height: 200 });
    expect(framebufferToOverlay(sel!, canvasRect, overlayRect, fb)).toEqual({
      left: 100,
      top: 100,
      width: 250,
      height: 200,
    });
  });

  it("ignores accidental tiny drags and clamps the floating action bar inside the panel", () => {
    const canvasRect = { left: 0, top: 0, width: 1280, height: 800 };
    expect(selectionFromDrag({ x: 10, y: 10 }, { x: 12, y: 12 }, canvasRect, fb)).toBeNull();
    expect(captureFilename({ width: 640, height: 400 })).toBe("screen-640x400.png");

    // Near bottom edge -> flips above the selection.
    const pos = clampActionBar({ left: 400, top: 440, width: 200, height: 140 }, { width: 800, height: 600 }, { width: 300, height: 36 });
    expect(pos.top).toBe(440 - 36 - 8);
    expect(pos.left).toBe(300);

    // Full screen selection -> tucks safely inside bounds.
    const full = clampActionBar({ left: 0, top: 0, width: 800, height: 600 }, { width: 800, height: 600 }, { width: 300, height: 36 });
    expect(full.left).toBeGreaterThanOrEqual(8);
    expect(full.top).toBeGreaterThanOrEqual(8);
    expect(full.top + 36).toBeLessThanOrEqual(600);
  });
});
