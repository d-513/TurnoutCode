// What a run wrote, as the Hub keeps it (the end, stdout and stderr together), in a pane that reads like a terminal: the
// command line on top, the terminal's font, lines that report a failure in red. Kept up to date by `app_output` events
// (`store/reducer.ts`) while it is shown; a gap asks the Hub again. Follows the end unless the user scrolled up, and then
// offers the way back down.
import { useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import type { AppRun } from "../../bindings";
import { IconArrowDown, IconCheck, IconCopy, IconTerminal } from "../../components/icons";
import { cx, IconButton, useCopied } from "../../components/ui";
import { dropAppOutput, loadAppOutput, useApp } from "../../store/app";
import { errorLine, runOver } from "../../lib/apps";

export function RunOutput({ run, line, cwd }: { run: Pick<AppRun, "id" | "state" | "output_len"> | null; line: string; cwd?: string | null }) {
  return (
    <div className="overflow-hidden rounded-xl bg-surface outline -outline-offset-1 outline-line">
      {run ? <Output run={run} line={line} cwd={cwd} /> : <Head line={line} cwd={cwd} />}
      {run ? null : <p className="px-3 pb-3 font-code text-xs text-faint">Not started yet. What it writes shows here.</p>}
    </div>
  );
}

function Head({ line, cwd, children }: { line: string; cwd?: string | null; children?: ReactNode }) {
  return (
    <div className="flex min-h-9 items-center gap-2 border-b border-line py-1 pr-1 pl-3">
      <IconTerminal size={14} className="shrink-0 text-faint" />
      <p className="min-w-0 flex-1 truncate font-code text-xs text-muted" title={line}>
        {cwd ? <span className="text-faint">{cwd}/ </span> : null}
        <span className="text-faint select-none">$ </span>
        {line}
      </p>
      {children}
    </div>
  );
}

function Output({ run, line, cwd }: { run: Pick<AppRun, "id" | "state" | "output_len">; line: string; cwd?: string | null }) {
  const out = useApp((s) => s.appOutputs[run.id]);
  const box = useRef<HTMLPreElement>(null);
  const following = useRef(true);
  const [away, setAway] = useState(false);
  const [copied, copy] = useCopied();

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
  const lines = useMemo(() => {
    const all = text.split("\n");
    if (all[all.length - 1] === "") all.pop();
    return all;
  }, [text]);

  const toEnd = () => {
    const el = box.current;
    if (!el) return;
    el.scrollTop = el.scrollHeight;
    following.current = true;
    setAway(false);
  };

  return (
    <>
      <Head line={line} cwd={cwd}>
        {text ? (
          <IconButton label={copied ? "Copied" : "Copy the output"} size="xs" onClick={() => copy(text)}>
            {copied ? <IconCheck size={14} /> : <IconCopy size={14} />}
          </IconButton>
        ) : null}
      </Head>
      {out && out.start > 0 ? <p className="border-b border-line px-3 py-1 text-xs text-faint">The start was cut off: the Hub keeps the last 128 KiB.</p> : null}
      <div className="relative">
        <pre
          ref={box}
          tabIndex={0}
          aria-label="Output"
          onScroll={(e) => {
            const el = e.currentTarget;
            following.current = el.scrollHeight - el.scrollTop - el.clientHeight < 24;
            setAway(!following.current);
          }}
          className="max-h-96 min-h-20 overflow-auto px-3 py-2.5 font-code text-xs leading-[1.6] break-words whitespace-pre-wrap text-fg"
        >
          {out === undefined ? (
            ""
          ) : lines.length ? (
            lines.map((l, i) => (
              <span key={i} className={cx("block min-h-[1.6em]", errorLine(l) && "text-err")}>
                {l}
              </span>
            ))
          ) : (
            <span className="text-faint">{runOver(run.state) ? "It wrote nothing." : "Nothing written yet."}</span>
          )}
        </pre>
        {away ? (
          <button
            type="button"
            onClick={toEnd}
            className="absolute right-3 bottom-2 inline-flex h-7 items-center gap-1.5 rounded-md bg-overlay px-2.5 text-xs text-fg shadow-pop hover:bg-raised pointer-coarse:h-10"
          >
            <IconArrowDown size={14} />
            Latest
          </button>
        ) : null}
      </div>
    </>
  );
}
