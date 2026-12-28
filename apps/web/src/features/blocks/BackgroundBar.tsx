// Faint status strip directly above the Composer showing running background commands for this chat:
// unifies Turnout's own `bg_*` MCP commands (`detail.bg_commands`) and active harness-native background
// shell calls (`status === "background"` in the timeline). Collapsed it is one quiet line; expanded it
// shows each command, its elapsed time, expandable output, and a Stop button for `bg_*` commands.
import { useEffect, useMemo, useState } from "react";
import type { BgCommand, BlockId } from "../../bindings";
import { api } from "../../api/client";
import { NEEDS_HUB, useHubLink } from "../../api/hub";
import { IconChevron, IconStop } from "../../components/icons";
import { cx, Spinner } from "../../components/ui";
import type { ItemOf, TimelineItem } from "../../lib/timeline";
import { describeTool } from "../../lib/tools";
import { Elapsed } from "./ToolCall";

type NativeBg = {
  id: string;
  command: string;
  output: string;
};

function nativeRunning(timeline: TimelineItem[]): NativeBg[] {
  const out: NativeBg[] = [];
  for (const it of timeline) {
    if (it.kind === "tool" && it.payload.status === "background" && it.live?.output !== undefined) {
      const line = describeTool(it as ItemOf<"tool">, true);
      out.push({
        id: it.payload.tool_call_id,
        command: line.target || it.payload.title || "Background command",
        output: it.live.output,
      });
    }
  }
  return out;
}

export function BackgroundBar({
  blockId,
  commands,
  timeline,
}: {
  blockId: BlockId;
  commands: BgCommand[];
  timeline: TimelineItem[];
}) {
  const offline = useHubLink().state === "offline";
  const [open, setOpen] = useState(false);
  const [stopping, setStopping] = useState<string | null>(null);

  const runningBg = useMemo(() => commands.filter((c) => c.status === "running"), [commands]);
  const finishedBg = useMemo(() => commands.filter((c) => c.status !== "running"), [commands]);
  const native = useMemo(() => nativeRunning(timeline), [timeline]);

  const activeCount = runningBg.length + native.length;
  // Close automatically once nothing is running anymore.
  useEffect(() => {
    if (activeCount === 0 && open) setOpen(false);
  }, [activeCount, open]);

  if (activeCount === 0) return null;

  const previewNames = [
    ...runningBg.map((c) => c.command),
    ...native.map((n) => n.command),
  ];
  const summary =
    activeCount === 1
      ? "1 background command"
      : `${activeCount} background commands`;

  const stop = async (id: string) => {
    if (offline || stopping) return;
    setStopping(id);
    await api.bgStop(blockId, id).catch(() => {});
    setStopping(null);
  };

  return (
    <section aria-label="Background commands" className="chat shrink-0">
      <div className="chat-col">
        <div className="flex items-center gap-1">
          <button
            type="button"
            aria-expanded={open}
            onClick={() => setOpen((v) => !v)}
            className="flex h-7 min-w-0 flex-1 items-center gap-1.5 px-1.5 text-left text-xs text-faint hover:text-muted focus-visible:text-muted pointer-coarse:h-10"
          >
            <Spinner size={10} className="shrink-0 opacity-70" />
            <span className="shrink-0">{summary}</span>
            <span aria-hidden className="shrink-0 opacity-60">
              ·
            </span>
            <span className="min-w-0 truncate font-mono text-[11.5px] opacity-85">
              {previewNames.join(", ")}
            </span>
            {offline ? <span className="shrink-0 text-[11px] opacity-70">· Offline</span> : null}
            <IconChevron
              size={11}
              className={cx("ml-auto shrink-0 opacity-70 transition-transform duration-150", open && "rotate-90")}
            />
          </button>
          {open && runningBg.length > 1 ? (
            <button
              type="button"
              disabled={offline || stopping !== null}
              title={offline ? NEEDS_HUB : "Stop all background commands"}
              onClick={() => void stop("all")}
              className="shrink-0 rounded px-1.5 py-0.5 text-[11px] text-faint hover:text-fg disabled:opacity-40"
            >
              Stop all
            </button>
          ) : null}
        </div>

        {open ? (
          <ul className="mb-1.5 max-h-60 divide-y divide-line overflow-y-auto rounded-lg border border-line bg-surface/70">
            {runningBg.map((cmd) => (
              <BgRow
                key={cmd.id}
                blockId={blockId}
                cmd={cmd}
                offline={offline}
                stopping={stopping === cmd.id || stopping === "all"}
                onStop={() => void stop(cmd.id)}
              />
            ))}
            {native.map((n) => (
              <NativeRow key={n.id} item={n} />
            ))}
            {finishedBg.slice(-3).reverse().map((cmd) => (
              <BgRow
                key={cmd.id}
                blockId={blockId}
                cmd={cmd}
                offline={offline}
                stopping={false}
              />
            ))}
          </ul>
        ) : null}
      </div>
    </section>
  );
}

function BgRow({
  blockId,
  cmd,
  offline,
  stopping,
  onStop,
}: {
  blockId: BlockId;
  cmd: BgCommand;
  offline: boolean;
  stopping: boolean;
  onStop?: () => void;
}) {
  const [showOut, setShowOut] = useState(false);
  const [output, setOutput] = useState<string | null>(null);
  const [err, setErr] = useState<string | null>(null);
  const running = cmd.status === "running";

  useEffect(() => {
    if (!showOut || offline) return;
    let alive = true;
    const load = () => {
      api
        .bgOutput(blockId, cmd.id, 120)
        .then((r) => {
          if (alive) {
            setOutput(r.output);
            setErr(null);
          }
        })
        .catch(() => {
          if (alive) setErr("Could not read output");
        });
    };
    load();
    if (!running) return () => { alive = false; };
    const t = setInterval(load, 2000);
    return () => {
      alive = false;
      clearInterval(t);
    };
  }, [showOut, offline, blockId, cmd.id, running]);

  const statusText = running
    ? null
    : cmd.status === "stopped"
      ? "stopped"
      : cmd.exit_code != null
        ? `exit ${cmd.exit_code}`
        : cmd.signal != null
          ? `signal ${cmd.signal}`
          : "exited";

  return (
    <li className="px-2.5 py-1.5 text-xs">
      <div className="flex min-w-0 items-center gap-2">
        {running ? (
          <Spinner size={10} className="shrink-0 text-muted" />
        ) : (
          <span aria-hidden className="size-1.5 shrink-0 rounded-full bg-faint/60" />
        )}
        <span
          className={cx("min-w-0 flex-1 truncate font-mono text-[11.5px]", running ? "text-fg/90" : "text-faint")}
          title={cmd.cwd ? `${cmd.command} (${cmd.cwd})` : cmd.command}
        >
          {cmd.command}
        </span>
        {cmd.cwd ? <span className="max-w-28 shrink-0 truncate text-[11px] text-faint">{cmd.cwd}</span> : null}
        {running ? (
          <span aria-hidden className="shrink-0 text-[11px] text-faint tabular-nums">
            <Elapsed since={cmd.started_at} />
          </span>
        ) : statusText ? (
          <span className="shrink-0 text-[11px] text-faint">{statusText}</span>
        ) : null}
        <button
          type="button"
          disabled={offline && output === null}
          title={offline ? NEEDS_HUB : showOut ? "Hide output" : "Show output"}
          onClick={() => setShowOut((v) => !v)}
          className="shrink-0 rounded px-1.5 py-0.5 text-[11px] text-muted hover:text-fg disabled:opacity-40"
        >
          {showOut ? "Hide" : "Output"}
        </button>
        {running && onStop ? (
          <button
            type="button"
            disabled={offline || stopping}
            title={offline ? NEEDS_HUB : `Stop ${cmd.id}`}
            onClick={onStop}
            className="inline-flex shrink-0 items-center gap-1 rounded px-1.5 py-0.5 text-[11px] text-muted hover:text-err disabled:opacity-40"
          >
            <IconStop size={10} />
            Stop
          </button>
        ) : null}
      </div>
      {showOut ? (
        <pre className="mt-1.5 max-h-44 overflow-auto rounded bg-bg/70 px-2.5 py-1.5 font-mono text-[11px] leading-[1.55] wrap-anywhere whitespace-pre-wrap text-muted">
          {err ? err : output === null ? "Loading…" : output || "(no output yet)"}
        </pre>
      ) : null}
    </li>
  );
}

function NativeRow({ item }: { item: NativeBg }) {
  const [showOut, setShowOut] = useState(false);
  return (
    <li className="px-2.5 py-1.5 text-xs">
      <div className="flex min-w-0 items-center gap-2">
        <Spinner size={10} className="shrink-0 text-muted" />
        <span className="min-w-0 flex-1 truncate font-mono text-[11.5px] text-fg/90" title={item.command}>
          {item.command}
        </span>
        <span className="shrink-0 text-[11px] text-faint">in background</span>
        <button
          type="button"
          onClick={() => setShowOut((v) => !v)}
          className="shrink-0 rounded px-1.5 py-0.5 text-[11px] text-muted hover:text-fg"
        >
          {showOut ? "Hide" : "Output"}
        </button>
      </div>
      {showOut ? (
        <pre className="mt-1.5 max-h-44 overflow-auto rounded bg-bg/70 px-2.5 py-1.5 font-mono text-[11px] leading-[1.55] wrap-anywhere whitespace-pre-wrap text-muted">
          {item.output || "(no output yet)"}
        </pre>
      ) : null}
    </li>
  );
}
