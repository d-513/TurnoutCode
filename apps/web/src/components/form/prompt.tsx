// The writing area of a message bar: no frame of its own, grows with the text, Enter sends. A phone's keyboard
// has no Shift+Enter, so there Return starts a new line and the bar's Send button sends, as in a phone's own
// messaging apps.
import { useRef, type ComponentProps } from "react";
import { cx } from "../../lib/cx";
import { useAutoGrow } from "./text";

/** A touch screen without a pointer that hovers: a phone or a tablet, whose Return key can't take Shift. */
export function returnIsNewLine(): boolean {
  return typeof matchMedia === "function" && matchMedia("(hover: none) and (pointer: coarse)").matches;
}

export function PromptArea({
  value,
  onValue,
  onSubmit,
  maxHeight = 240,
  onKeyDown,
  className,
  ref,
  ...rest
}: Omit<ComponentProps<"textarea">, "value" | "onChange" | "onSubmit"> & {
  value: string;
  onValue: (value: string) => void;
  /** Enter, or Ctrl/⌘ + Enter. Shift + Enter starts a new line. */
  onSubmit: () => void;
  maxHeight?: number;
}) {
  const el = useRef<HTMLTextAreaElement>(null);
  useAutoGrow(el, value, maxHeight);
  const newLine = returnIsNewLine();
  return (
    <textarea
      aria-label="Prompt"
      rows={1}
      enterKeyHint={newLine ? "enter" : "send"}
      {...rest}
      ref={(n) => {
        el.current = n;
        if (typeof ref === "function") ref(n);
        else if (ref) ref.current = n;
      }}
      value={value}
      onChange={(e) => onValue(e.target.value)}
      onKeyDown={(e) => {
        onKeyDown?.(e);
        if (e.defaultPrevented || e.key !== "Enter" || e.nativeEvent.isComposing || (e.shiftKey && !e.metaKey && !e.ctrlKey)) return;
        if (newLine && !e.metaKey && !e.ctrlKey) return;
        e.preventDefault();
        onSubmit();
      }}
      className={cx(
        "block w-full resize-none bg-transparent leading-relaxed text-fg caret-accent-soft focus:outline-none disabled:cursor-not-allowed",
        className,
      )}
    />
  );
}
