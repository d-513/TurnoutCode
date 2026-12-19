// What a run wrote, as the Hub keeps it (the end, stdout and stderr together). Kept up to date by `app_output` events
// (`store/reducer.ts`) while it is shown; a gap asks the Hub again. Follows the end unless the user scrolled up.
import { useEffect, useRef } from "react";
import type { AppRun } from "../../bindings";
import { dropAppOutput, loadAppOutput, useApp } from "../../store/app";
import { runOver } from "../../lib/apps";

export function RunOutput({ run }: { run: Pick<AppRun, "id" | "state" | "output_len"> }) {
  const out = useApp((s) => s.appOutputs[run.id]);
  const box = useRef<HTMLPreElement>(null);
  const following = useRef(true);

  // Asked for when shown, and again when an event left a gap (the kept output was dropped).
  useEffect(() => {
    if (!out) void loadAppOutput(run.id).catch(() => {});
  }, [run.id, out === undefined]);
  useEffect(() => () => dropAppOutput(run.id), [run.id]);

  useEffect(() => {
    const el = box.current;
    if (el && following.current) el.scrollTop = el.scrollHeight;
  }, [out?.text]);

  const text = out?.text ?? "";
  return (
    <div>
      <pre
        ref={box}
        tabIndex={0}
        aria-label="Output"
        onScroll={(e) => {
          const el = e.currentTarget;
          following.current = el.scrollHeight - el.scrollTop - el.clientHeight < 24;
        }}
        className="max-h-80 min-h-16 overflow-auto border-y border-line bg-surface px-3 py-2 font-mono text-xs break-words whitespace-pre-wrap text-fg"
      >
        {out === undefined ? "" : text || (runOver(run.state) ? "It wrote nothing." : "Nothing written yet.")}
      </pre>
      {out && out.start > 0 ? <p className="mt-1 text-xs text-faint">The start was cut off; the Hub keeps the last 128 KiB.</p> : null}
    </div>
  );
}
