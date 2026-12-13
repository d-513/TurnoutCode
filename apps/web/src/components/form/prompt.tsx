// The writing area of a message bar: no frame of its own, grows with the text, Enter sends.
import { useRef, type ComponentProps } from "react";
import { cx } from "../../lib/cx";
import { useAutoGrow } from "./text";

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
  return (
    <textarea
      aria-label="Prompt"
      rows={1}
      enterKeyHint="send"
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
