// The repo's check (`.turnout.toml` `check_cmd`), which the node runs after a turn: a quiet stop on the track,
// its output folded away. A failed one can go back to the agent as a quote in the message bar.
import { useEffect, useLayoutEffect, useRef, useState } from "react";
import type { BlockId, CheckState } from "../../bindings";
import type { ItemOf } from "../../lib/timeline";
import { Button, CopyButton, cx, Spinner } from "../../components/ui";
import { IconCheck, IconChevron, IconX } from "../../components/icons";
import { quote } from "./drafts";

const WORDS: Record<CheckState, string> = {
  running: "Checking",
  passed: "Check passed",
  failed: "Check failed",
  timed_out: "Check took too long",
  stopped: "Check stopped",
};

/** "42s", "3m 5s", "25m", like the rest of the app. */
export function took(ms: number): string {
  const s = Math.max(0, Math.round(ms / 1000));
  const m = Math.floor(s / 60);
  if (m < 1) return `${s}s`;
  return m < 10 && s % 60 ? `${m}m ${s % 60}s` : `${m}m`;
}

type Check = ItemOf<"check">["payload"];

/** What goes to the agent: the command, how it ended and the end of what it printed. */
export function checkQuote(p: Check): string {
  const how = p.state === "timed_out" ? `stopped after ${took(p.duration_ms)}` : p.exit_code != null ? `exit code ${p.exit_code}` : "";
  const lines = p.output.trimEnd().split("\n");
  let tail = lines.slice(-60).join("\n");
  if (tail.length > 4000) tail = `…${tail.slice(-4000)}`;
  const fence = "`".repeat(Math.max(3, ...[...tail.matchAll(/`+/g)].map((m) => m[0].length + 1)));
  const head = `The check failed: \`${p.command}\`${how ? ` (${how})` : ""}`;
  return tail ? `${head}\n\n${fence}\n${tail}\n${fence}` : head;
}

export function CheckRun({ blockId, it, readOnly }: { blockId: BlockId; it: ItemOf<"check">; readOnly: boolean }) {
  const p = it.payload;
  const running = p.state === "running";
  const bad = p.state === "failed" || p.state === "timed_out";
  // While it runs, what it prints is shown; afterwards only on request.
  const [toggled, setOpen] = useState<boolean | null>(null);
  const open = toggled ?? running;
  const live = running ? (it.live ?? "") : "";

  return (
    <div role="group" aria-label={`${WORDS[p.state]}: ${p.command}`}>
      <span aria-hidden className="track-mark h-7 pointer-coarse:h-10">
        <span className="flex bg-bg py-1">
          {running ? (
            <Spinner size={11} className="text-fg" />
          ) : p.state === "passed" ? (
            <IconCheck size={12} className="text-ok" />
          ) : bad ? (
            <IconX size={12} className="text-err" />
          ) : (
            <span className="h-px w-[7px] bg-faint" />
          )}
        </span>
      </span>
      <button
        type="button"
        aria-expanded={open}
        onClick={() => setOpen(!open)}
        className="group/check flex h-7 w-full min-w-0 items-center gap-1.5 text-left text-[13px] text-muted transition-colors hover:text-fg pointer-coarse:h-10"
      >
        <span className={cx("shrink-0", p.state === "passed" ? "text-ok" : bad ? "text-err" : "")}>{WORDS[p.state]}</span>
        <span aria-hidden className="shrink-0 text-faint">
          ·
        </span>
        <span className="min-w-0 truncate font-mono">{p.command}</span>
        <span aria-hidden className="shrink-0 text-faint">
          ·
        </span>
        <span className="shrink-0 text-faint tabular-nums">{running ? <Since at={it.at} /> : took(p.duration_ms)}</span>
        <IconChevron size={11} className={cx("shrink-0 text-ghost transition-transform duration-150 group-hover/check:text-muted", open && "rotate-90")} />
      </button>
      {open && running ? (
        live ? (
          <Growing className="mt-0.5 mb-2 max-h-48">{live}</Growing>
        ) : (
          <p className="mb-1 text-[13px] leading-6 text-faint">Nothing printed yet</p>
        )
      ) : open ? (
        <div className="mt-0.5 mb-2">
          <Growing className="max-h-80">{p.output || "It printed nothing."}</Growing>
          <div className="mt-1.5 flex flex-wrap items-center gap-1">
            {bad && !readOnly ? (
              <Button size="sm" variant="secondary" title="Put the end of its output into the message bar" onClick={() => quote(blockId, checkQuote(p))}>
                Send to agent
              </Button>
            ) : null}
            {p.output ? <CopyButton text={p.output} label="Copy output" /> : null}
            {p.commit ? (
              <span className="ml-1 font-mono text-2xs text-faint" title={`Commit ${p.commit}${p.snapshot != null ? ", with uncommitted changes" : ""}`}>
                {p.commit.slice(0, 7)}
                {p.snapshot != null ? " + uncommitted" : ""}
              </span>
            ) : null}
          </div>
        </div>
      ) : null}
    </div>
  );
}

/** Output that may grow: its end stays in view. */
function Growing({ className, children }: { className?: string; children: string }) {
  const ref = useRef<HTMLPreElement>(null);
  useLayoutEffect(() => {
    if (ref.current) ref.current.scrollTop = ref.current.scrollHeight;
  }, [children]);
  return (
    <pre
      ref={ref}
      className={cx("overflow-auto rounded-md border border-line bg-surface px-3.5 py-2.5 font-mono text-xs leading-[1.6] wrap-anywhere whitespace-pre-wrap text-muted", className)}
    >
      {children}
    </pre>
  );
}

function Since({ at }: { at: number }) {
  const [now, setNow] = useState(Date.now);
  useEffect(() => {
    const t = setInterval(() => setNow(Date.now()), 1000);
    return () => clearInterval(t);
  }, []);
  return <>{took(now - at)}</>;
}
