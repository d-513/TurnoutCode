import { afterEach, vi } from "vitest";
import { cleanup } from "@testing-library/react";
import { clearSettled } from "../store/settled";
import { resetRecent } from "../store/recent";
import { resetRemembered } from "../store/remembered";
import { drafts } from "../features/blocks/drafts";
import { resetArtifactFiles } from "../features/blocks/artifactFiles";
import { resetHubLink } from "../api/hub";
import { resetSnapshots } from "../api/snapshot";
import { forgetOverview } from "../api/offline";
import { resetDashboards } from "../features/dashboards/data";
import { ReadableStream as NodeReadableStream } from "node:stream/web";

afterEach(() => {
  cleanup();
  // Settled flags live in a module-level snapshot too, not just localStorage.
  clearSettled();
  resetRecent();
  resetRemembered();
  drafts.set({});
  resetArtifactFiles();
  resetHubLink();
  resetSnapshots();
  forgetOverview();
  resetDashboards();
  localStorage.clear();
  location.hash = "";
});

if (!window.matchMedia) {
  window.matchMedia = vi.fn().mockImplementation((query: string) => ({
    matches: false,
    media: query,
    onchange: null,
    addListener: vi.fn(),
    removeListener: vi.fn(),
    addEventListener: vi.fn(),
    removeEventListener: vi.fn(),
    dispatchEvent: vi.fn(),
  }));
}
// vmThreads gives each file a fresh jsdom context, which has no streams of its own.
globalThis.ReadableStream ??= NodeReadableStream as unknown as typeof ReadableStream;
Element.prototype.scrollIntoView ??= function () {};
// CodeMirror measures text, which jsdom can't.
Range.prototype.getClientRects ??= () => [] as unknown as DOMRectList;
Range.prototype.getBoundingClientRect ??= () => new DOMRect();
