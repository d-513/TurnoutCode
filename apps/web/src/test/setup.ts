import { afterEach, vi } from "vitest";
import { cleanup } from "@testing-library/react";
import { clearSettled } from "../store/settled";

afterEach(() => {
  cleanup();
  // Settled flags live in a module-level snapshot too, not just localStorage.
  clearSettled();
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
Element.prototype.scrollIntoView ??= function () {};
