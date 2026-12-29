// Select text in the conversation and a small "Quote" appears at its end.
import { useEffect, useState, type RefObject } from "react";
import { Button } from "../../components/ui";

const W = 64;
const H = 28;

type Found = { text: string; left: number; top: number };

export function SelectionQuote({ within, onQuote }: { within: RefObject<HTMLElement | null>; onQuote: (text: string) => void }) {
  const [found, setFound] = useState<Found | null>(null);

  useEffect(() => {
    let timer: ReturnType<typeof setTimeout> | undefined;
    let pressed = false;
    const look = () => {
      clearTimeout(timer);
      // The end is where the pointer lets go; phones move it with handles, so wait until it rests.
      timer = setTimeout(() => setFound(pressed ? null : read(within.current)), pressed ? 0 : 150);
    };
    const down = (e: PointerEvent) => {
      pressed = e.pointerType === "mouse";
    };
    const up = () => {
      if (pressed) {
        pressed = false;
        look();
      }
    };
    document.addEventListener("selectionchange", look);
    document.addEventListener("pointerdown", down);
    document.addEventListener("pointerup", up);
    return () => {
      clearTimeout(timer);
      document.removeEventListener("selectionchange", look);
      document.removeEventListener("pointerdown", down);
      document.removeEventListener("pointerup", up);
    };
  }, [within]);

  const active = found !== null;
  useEffect(() => {
    if (!active) return;
    const gone = () => setFound(null);
    window.addEventListener("scroll", gone, { capture: true, passive: true });
    window.addEventListener("resize", gone, { passive: true });
    return () => {
      window.removeEventListener("scroll", gone, true);
      window.removeEventListener("resize", gone);
    };
  }, [active]);

  if (!found) return null;
  return (
    <div className="fixed z-40 animate-fade-in rounded-md bg-overlay shadow-pop" style={{ left: found.left, top: found.top }}>
      <Button
        size="sm"
        variant="ghost"
        className="text-fg!"
        // At once: a click would come after the press has cleared the selection.
        onPointerDown={(e) => {
          e.preventDefault();
          getSelection()?.removeAllRanges();
          setFound(null);
          onQuote(found.text);
        }}
      >
        Quote
      </Button>
    </div>
  );
}

function read(root: HTMLElement | null): Found | null {
  const sel = getSelection();
  if (!root || !sel || sel.isCollapsed || !sel.rangeCount) return null;
  const range = sel.getRangeAt(0);
  if (!root.contains(range.commonAncestorContainer)) return null;
  const text = selected(sel, range);
  if (!text) return null;
  const rects = [...range.getClientRects()].filter((r) => r.width > 0);
  const end = rects.at(-1) ?? range.getBoundingClientRect();
  const below = end.bottom + 6 + H < innerHeight - 8;
  return {
    text,
    left: Math.max(8, Math.min(end.right - W / 2, innerWidth - W - 8)),
    top: below ? end.bottom + 6 : end.top - H - 6,
  };
}

/** Formulas as their source: drawn, they are a heap of single characters. */
function selected(sel: Selection, range: Range): string {
  const part = range.cloneContents();
  const formulas = part.querySelectorAll(".katex");
  if (!formulas.length) return sel.toString().trim();
  for (const f of formulas) {
    const tex = f.querySelector("annotation")?.textContent ?? f.textContent;
    f.replaceWith(f.closest(".katex-display") ? `$$${tex}$$` : `$${tex}$`);
  }
  const box = document.createElement("div");
  box.style.cssText = "position:fixed;left:-9999px;width:40rem";
  box.append(part);
  document.body.append(box);
  const text = box.innerText.trim();
  box.remove();
  return text;
}
