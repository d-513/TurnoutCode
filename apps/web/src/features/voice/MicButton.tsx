// The mic in a message bar. Click to start and click again to stop, or hold to talk (button or Ctrl+Shift+Space);
// Escape drops the recording and whatever has not been put in yet. While it records: the time and a line as loud as the
// voice, in ink, and a quiet "…" after them while text is on its way into the field (live dictation puts it in at every
// pause, `live.ts`). Nothing blinks.
import { useEffect, useRef, useState, type RefObject } from "react";
import { cx, IconButton, Spinner } from "../../components/ui";
import { clock } from "./select";
import { useDictation } from "./useDictation";

/** A press held at least this long is push-to-talk: letting go stops. */
const HOLD_MS = 400;
export const DICTATE_SHORTCUT = "Ctrl+Shift+Space";

export function isDictateKey(e: KeyboardEvent): boolean {
  return e.code === "Space" && e.ctrlKey && e.shiftKey && !e.altKey && !e.metaKey;
}

export function MicButton({
  field,
  value,
  onValue,
  disabled,
  className,
}: {
  field: RefObject<HTMLTextAreaElement | null>;
  value: string;
  onValue: (value: string) => void;
  disabled?: boolean;
  className?: string;
}) {
  const d = useDictation({ field, value, onValue });
  const { state, choice } = d;
  const pressed = useRef<{ at: number; started: boolean } | null>(null);
  const keyAt = useRef<number | null>(null);
  const live = state.phase === "recording" || state.phase === "starting";

  // The shortcut and Escape, while the cursor is in the field.
  useEffect(() => {
    const el = field.current;
    if (!el || disabled) return;
    const down = (e: KeyboardEvent) => {
      if (isDictateKey(e)) {
        e.preventDefault();
        if (e.repeat) return;
        if (d.state.phase === "idle") keyAt.current = Date.now();
        d.toggle();
      } else if (e.key === "Escape" && d.state.phase !== "idle") {
        // Ours, not the message bar's (which would stop the agent or close the composer).
        e.preventDefault();
        e.stopPropagation();
        d.cancel();
      }
    };
    const up = (e: KeyboardEvent) => {
      if (e.code !== "Space" || keyAt.current === null) return;
      const held = Date.now() - keyAt.current >= HOLD_MS;
      keyAt.current = null;
      if (held) void d.stop();
    };
    el.addEventListener("keydown", down);
    el.addEventListener("keyup", up);
    return () => {
      el.removeEventListener("keydown", down);
      el.removeEventListener("keyup", up);
    };
  }, [field, disabled, d]);

  // A press that started dictating is a click (keep recording) unless it was held: then letting go stops. A release
  // while the microphone is still being asked for is a click too: the permission prompt needed the hand.
  // A press on a recording button stops it, or gives up while it is starting.
  const release = (mine: boolean) => {
    const p = pressed.current;
    pressed.current = null;
    if (!p) return;
    if (p.started) {
      if (d.state.phase === "recording" && Date.now() - p.at >= HOLD_MS) void d.stop();
    } else if (mine) d.toggle();
  };

  const label =
    state.phase === "transcribing"
      ? "Writing down what you said"
      : live
        ? "Stop dictating"
        : choice.engine
          ? `Dictate (${DICTATE_SHORTCUT}, or hold to talk)`
          : `Dictate: ${choice.why}`;

  return (
    <span className={cx("inline-flex items-center gap-1.5", className)}>
      {state.phase === "recording" ? <Recording since={state.since} level={d.level} pending={d.pending > 0} /> : null}
      <IconButton
        label={label}
        size="sm"
        variant="ghost"
        aria-pressed={live}
        disabled={disabled || state.phase === "transcribing"}
        className={cx(live && "bg-fg text-bg hover:bg-fg hover:text-bg")}
        // Hold-to-talk needs the button to keep the press: no long-press menu, text selection or scrolling on touch.
        style={{ touchAction: "none", WebkitTouchCallout: "none" }}
        onContextMenu={(e) => e.preventDefault()}
        onPointerDown={(e) => {
          if (e.button !== 0 || pressed.current) return;
          // The release counts wherever it happens, also off the button.
          try {
            e.currentTarget.setPointerCapture(e.pointerId);
          } catch {
            // Not an active pointer (synthetic events): the release on the button still works.
          }
          const started = d.state.phase === "idle";
          pressed.current = { at: Date.now(), started };
          if (started) void d.start();
        }}
        onPointerUp={() => release(true)}
        onPointerCancel={() => release(false)}
        onClick={(e) => {
          // Pointer presses are handled on release; only the keyboard (Enter, Space on the button) clicks here.
          if (e.detail === 0) d.toggle();
        }}
      >
        {state.phase === "transcribing" ? <Spinner /> : <MicGlyph />}
      </IconButton>
    </span>
  );
}

function Recording({ since, level, pending }: { since: number; level: () => number; pending: boolean }) {
  const [now, setNow] = useState(() => Date.now());
  const bar = useRef<HTMLSpanElement>(null);
  useEffect(() => {
    const t = setInterval(() => setNow(Date.now()), 500);
    let frame = 0;
    let last = 0;
    const draw = (time: number) => {
      // About 15 times a second: enough to follow a voice, calm enough to look at.
      if (time - last > 66 && bar.current) {
        last = time;
        bar.current.style.width = `${Math.round(level() * 100)}%`;
      }
      frame = requestAnimationFrame(draw);
    };
    frame = requestAnimationFrame(draw);
    return () => {
      clearInterval(t);
      cancelAnimationFrame(frame);
    };
  }, [level]);
  return (
    <span role="status" aria-label="Recording" className="flex items-center gap-1.5 text-xs text-fg tabular-nums">
      <span aria-hidden className="relative flex h-3 w-8 items-center">
        <span className="absolute inset-x-0 border-t border-ghost" />
        <span ref={bar} className="relative border-t-2 border-fg" style={{ width: 0 }} />
      </span>
      {clock(now - since)}
      {/* Its room is always there, so the line doesn't move when text is on its way. */}
      <span aria-hidden className="inline-block w-[1.2ch] text-faint">
        {pending ? "…" : ""}
      </span>
    </span>
  );
}

function MicGlyph({ size = 14 }: { size?: number }) {
  return (
    <svg width={size} height={size} viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.6} strokeLinecap="round" strokeLinejoin="round" aria-hidden>
      <rect x="9" y="3" width="6" height="11" rx="3" />
      <path d="M5.5 11a6.5 6.5 0 0 0 13 0M12 17.5V21" />
    </svg>
  );
}
