// Session event timeline: prompts, agent messages, tool calls, diffs, handoffs, approvals.
// OWNER: W5.
import { useEffect, useRef, useState } from "react";
import type { BlockId } from "../../bindings";
import { blockAction } from "../../store/app";
import { harnessLabel, relativeTime } from "../../lib/format";
import { diffLineClass, type TimelineItem } from "../../lib/timeline";
import { Badge, Button, cx, Spinner } from "../../components/ui";
import { IconCheck, IconChevron, IconSwap, IconTool, IconX } from "../../components/icons";

export function EventStream({ blockId, items, running }: { blockId: BlockId; items: TimelineItem[]; running: boolean }) {
  const end = useRef<HTMLDivElement>(null);
  const box = useRef<HTMLDivElement>(null);
  const stick = useRef(true);

  useEffect(() => {
    if (stick.current) end.current?.scrollIntoView?.({ block: "end" });
  }, [items]);

  return (
    <div
      ref={box}
      onScroll={(e) => {
        const el = e.currentTarget;
        stick.current = el.scrollHeight - el.scrollTop - el.clientHeight < 80;
      }}
      className="min-h-0 flex-1 overflow-y-auto"
      aria-live="polite"
    >
      <ol className="mx-auto flex max-w-3xl flex-col gap-3 px-3 py-4 md:px-6">
        {items.length === 0 ? (
          <li className="py-10 text-center text-xs text-muted">No session events yet.</li>
        ) : (
          items.map((it) => (
            <li key={it.seq}>
              <Item blockId={blockId} it={it} />
            </li>
          ))
        )}
        {running ? (
          <li className="flex items-center gap-2 text-xs text-muted">
            <Spinner className="text-info" /> Agent working…
          </li>
        ) : null}
      </ol>
      <div ref={end} />
    </div>
  );
}

function Item({ blockId, it }: { blockId: BlockId; it: TimelineItem }) {
  switch (it.kind) {
    case "user":
      return (
        <div className="flex justify-end">
          <div className="max-w-[85%] rounded-lg rounded-br-sm border border-accent/20 bg-accent/10 px-3 py-2 text-[13px] whitespace-pre-wrap">
            {it.payload.text}
          </div>
        </div>
      );
    case "agent":
      return (
        <div>
          <div className="mb-1 text-[11px] text-muted">{harnessLabel(it.payload.harness)}</div>
          <MessageText text={it.payload.text} />
        </div>
      );
    case "tool":
      return <ToolCall it={it} />;
    case "diff":
      return <DiffCard it={it} />;
    case "handoff":
      return <Handoff it={it} />;
    case "approval":
      return <ApprovalCard blockId={blockId} it={it} />;
  }
}

/** Plain text with fenced code blocks rendered as <pre>. */
export function MessageText({ text }: { text: string }) {
  const parts = text.split(/```[^\n]*\n?/);
  return (
    <div className="text-[13px] leading-relaxed">
      {parts.map((p, i) =>
        i % 2 ? (
          <pre key={i} className="my-2 overflow-x-auto rounded-md border border-line bg-bg p-2.5 font-mono text-xs">
            {p.replace(/\n$/, "")}
          </pre>
        ) : p ? (
          <p key={i} className="whitespace-pre-wrap">
            {p}
          </p>
        ) : null,
      )}
    </div>
  );
}

const TOOL_TONE: Record<string, "info" | "ok" | "err" | "muted"> = {
  pending: "muted",
  in_progress: "info",
  completed: "ok",
  failed: "err",
};

function ToolCall({ it }: { it: Extract<TimelineItem, { kind: "tool" }> }) {
  const [open, setOpen] = useState(false);
  const p = it.payload;
  const tone = TOOL_TONE[p.status] ?? "muted";
  return (
    <div className="rounded-md border border-line bg-surface">
      <button
        type="button"
        onClick={() => setOpen((o) => !o)}
        aria-expanded={open}
        className="flex w-full items-center gap-2 px-2.5 py-1.5 text-left text-xs"
      >
        <IconChevron size={12} className={cx("shrink-0 text-faint transition-transform", open && "rotate-90")} />
        <IconTool size={13} className="shrink-0 text-muted" />
        <span className="min-w-0 flex-1 truncate font-mono">{p.title}</span>
        {p.status === "in_progress" ? <Spinner className="text-info" /> : null}
        <Badge tone={tone}>{p.status.replace("_", " ")}</Badge>
      </button>
      {open ? (
        <pre className="max-h-72 overflow-auto border-t border-line px-2.5 py-2 font-mono text-[11px] text-muted">
          {JSON.stringify(p.raw, null, 2)}
        </pre>
      ) : null}
    </div>
  );
}

export function DiffView({ patch }: { patch: string }) {
  const lines = patch.split("\n");
  return (
    <pre className="max-h-[28rem] overflow-auto font-mono text-[11px] leading-[1.5]">
      {lines.map((l, i) => {
        const c = diffLineClass(l);
        return (
          <div
            key={i}
            className={cx(
              "px-2.5",
              c === "add" && "bg-ok/10 text-ok",
              c === "del" && "bg-err/10 text-err",
              c === "hunk" && "bg-info/5 text-info",
              c === "meta" && "font-semibold text-fg",
              c === "ctx" && "text-muted",
            )}
          >
            {l || " "}
          </div>
        );
      })}
    </pre>
  );
}

function DiffCard({ it }: { it: Extract<TimelineItem, { kind: "diff" }> }) {
  const p = it.payload;
  const [open, setOpen] = useState(false);
  return (
    <div className="rounded-md border border-line bg-surface">
      <div className="flex items-center gap-2 px-2.5 py-1.5 text-xs">
        <span className="font-medium">Diff</span>
        <span className="text-muted">
          {p.files_changed} file{p.files_changed === 1 ? "" : "s"}
        </span>
        <span className="font-mono">
          <span className="text-ok">+{p.lines_added}</span> <span className="text-err">−{p.lines_deleted}</span>
        </span>
        <span className="ml-auto text-[11px] text-faint">{relativeTime(it.at)}</span>
      </div>
      <pre className="overflow-x-auto border-t border-line px-2.5 py-2 font-mono text-[11px] text-muted">{p.stat}</pre>
      {p.patch ? (
        <>
          <button
            type="button"
            onClick={() => setOpen((o) => !o)}
            className="w-full border-t border-line px-2.5 py-1 text-left text-[11px] text-muted hover:text-fg"
          >
            {open ? "Hide patch" : "Show patch"}
          </button>
          {open ? (
            <div className="border-t border-line">
              <DiffView patch={p.patch} />
            </div>
          ) : null}
        </>
      ) : null}
    </div>
  );
}

function Handoff({ it }: { it: Extract<TimelineItem, { kind: "handoff" }> }) {
  const [open, setOpen] = useState(false);
  const p = it.payload;
  return (
    <div className="flex flex-col items-center gap-1 py-1">
      <button
        type="button"
        onClick={() => setOpen((o) => !o)}
        className="flex items-center gap-2 rounded-full border border-merge/30 bg-merge/10 px-3 py-1 text-[11px] text-merge"
      >
        <IconSwap size={12} />
        Handoff {harnessLabel(p.from)} → {harnessLabel(p.to)}
      </button>
      {open ? (
        <pre className="mt-1 w-full overflow-x-auto rounded-md border border-line bg-surface p-2.5 font-mono text-[11px] whitespace-pre-wrap text-muted">
          {p.context}
        </pre>
      ) : null}
    </div>
  );
}

function ApprovalCard({ blockId, it }: { blockId: BlockId; it: Extract<TimelineItem, { kind: "approval" }> }) {
  const [busy, setBusy] = useState<string | null>(null);
  const p = it.payload;
  const resolved = it.resolution;
  const act = async (key: string, run: () => Promise<unknown>) => {
    setBusy(key);
    await run().catch(() => {});
    setBusy(null);
  };
  return (
    <div className={cx("rounded-lg border px-3 py-2.5", resolved ? "border-line bg-surface" : "border-warn/50 bg-warn/5")}>
      <div className="mb-2 flex items-center gap-2 text-xs">
        <span className={cx("font-medium", resolved ? "text-muted" : "text-warn")}>Approval requested</span>
        {resolved ? (
          <Badge tone={resolved.choice === "reject" ? "err" : "ok"}>{resolved.choice}</Badge>
        ) : null}
      </div>
      <p className="text-[13px] whitespace-pre-wrap">{p.title}</p>
      {!resolved ? (
        <div className="mt-2.5 flex flex-wrap gap-1.5">
          {(p.options.length ? p.options : ["approve"]).map((opt, i) => (
            <Button
              key={opt}
              size="sm"
              variant={i === 0 ? "primary" : "secondary"}
              busy={busy === opt}
              onClick={() => act(opt, () => blockAction(blockId, { action: "approve", request_id: p.request_id, choice: opt }))}
            >
              <IconCheck size={13} /> {opt}
            </Button>
          ))}
          <Button
            size="sm"
            variant="danger"
            busy={busy === "__reject"}
            onClick={() => act("__reject", () => blockAction(blockId, { action: "reject", request_id: p.request_id }))}
          >
            <IconX size={13} /> Reject
          </Button>
        </div>
      ) : null}
    </div>
  );
}
