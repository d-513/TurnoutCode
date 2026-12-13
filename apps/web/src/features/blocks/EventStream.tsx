// Conversation + activity stream: prompts, agent replies, tool calls, diffs, handoffs and
// in-flow approval cards. OWNER: W5 (Team B — session workspace).
import { useEffect, useRef, useState, type ReactNode } from "react";
import type { BlockId } from "../../bindings";
import { blockAction } from "../../store/app";
import { harnessLabel, relativeTime } from "../../lib/format";
import { diffLineClass, splitInlineCode, splitMessage, type TimelineItem } from "../../lib/timeline";
import { Badge, Button, CopyButton, cx, Dot, Spinner } from "../../components/ui";
import {
  IconAlert,
  IconArrowDown,
  IconCheck,
  IconCheckCircle,
  IconChevron,
  IconDiff,
  IconFile,
  IconSparkle,
  IconSwap,
  IconTool,
  IconX,
} from "../../components/icons";

export function EventStream({
  blockId,
  items,
  running,
  tail,
}: {
  blockId: BlockId;
  items: TimelineItem[];
  running: boolean;
  /** Rendered after the last item (session-level gates). */
  tail?: ReactNode;
}) {
  const end = useRef<HTMLDivElement>(null);
  const stick = useRef(true);
  const [detached, setDetached] = useState(false);

  useEffect(() => {
    if (stick.current) end.current?.scrollIntoView?.({ block: "end" });
  }, [items, running]);

  const jump = () => {
    stick.current = true;
    setDetached(false);
    end.current?.scrollIntoView?.({ block: "end", behavior: "smooth" });
  };

  return (
    <div className="relative flex min-h-0 flex-1 flex-col">
      <div
        onScroll={(e) => {
          const el = e.currentTarget;
          const near = el.scrollHeight - el.scrollTop - el.clientHeight < 80;
          stick.current = near;
          if (near === detached) setDetached(!near);
        }}
        className="min-h-0 flex-1 overflow-y-auto"
        aria-live="polite"
        aria-label="Conversation"
      >
        <ol className="mx-auto flex max-w-3xl flex-col gap-4 px-4 pt-6 pb-8 md:px-6">
          {items.length === 0 ? (
            <li className="flex flex-col items-center py-16 text-center">
              <span className="mb-3 flex size-9 items-center justify-center rounded-xl bg-raised text-muted ring-1 ring-line shadow-card">
                <IconSparkle size={16} />
              </span>
              <p className="text-sm font-medium text-fg">Nothing here yet</p>
              <p className="mt-1 max-w-xs text-xs leading-relaxed text-muted">
                Send a message below to start the conversation. Tool calls, diffs and approvals will appear here as the agent works.
              </p>
            </li>
          ) : (
            items.map((it) => (
              <li key={it.seq} className="animate-fade-in">
                <Item blockId={blockId} it={it} />
              </li>
            ))
          )}
          {tail ? <li className="animate-fade-in">{tail}</li> : null}
          {running ? (
            <li className="flex items-center gap-2 pl-0.5 text-xs text-muted">
              <Spinner className="text-accent-soft" />
              <span>Agent is working…</span>
            </li>
          ) : null}
        </ol>
        <div ref={end} />
      </div>
      {detached ? (
        <button
          type="button"
          onClick={jump}
          className="absolute bottom-3 left-1/2 inline-flex h-7 -translate-x-1/2 animate-pop-in items-center gap-1.5 rounded-full bg-overlay px-3 text-2xs font-medium text-muted shadow-pop hover:text-fg"
        >
          <IconArrowDown size={12} /> Jump to latest
        </button>
      ) : null}
    </div>
  );
}

function Item({ blockId, it }: { blockId: BlockId; it: TimelineItem }) {
  switch (it.kind) {
    case "user":
      return (
        <div className="flex justify-end">
          <div className="max-w-[85%] rounded-xl rounded-br-[4px] border border-line-strong bg-raised px-3.5 py-2.5 text-[13px] leading-relaxed text-fg shadow-card">
            <MessageText text={it.payload.text} />
          </div>
        </div>
      );
    case "agent":
      return (
        <div className="group/msg">
          <div className="mb-1.5 flex items-center gap-2 text-2xs text-faint">
            <span className="flex size-4 items-center justify-center rounded-[4px] bg-accent/12 text-accent-soft ring-1 ring-inset ring-accent/25">
              <IconSparkle size={10} />
            </span>
            <span className="font-medium text-muted">{harnessLabel(it.payload.harness)}</span>
            <time className="opacity-0 transition-opacity group-hover/msg:opacity-100">{relativeTime(it.at)}</time>
          </div>
          <div className="pl-6 text-fg">
            <MessageText text={it.payload.text} />
          </div>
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

function Inline({ text }: { text: string }) {
  return (
    <>
      {splitInlineCode(text).map((s, i) =>
        i % 2 ? (
          <code key={i} className="rounded-[4px] bg-white/[0.06] px-1 py-px font-mono text-[0.92em] text-fg ring-1 ring-inset ring-white/[0.06]">
            {s}
          </code>
        ) : (
          s
        ),
      )}
    </>
  );
}

/** Prose with `inline code` and fenced code blocks. */
export function MessageText({ text }: { text: string }) {
  return (
    <div className="flex flex-col gap-2 text-[13px] leading-[1.65]">
      {splitMessage(text).map((s, i) =>
        s.kind === "code" ? (
          <CodeBlock key={i} code={s.text} lang={s.lang} />
        ) : (
          <p key={i} className="break-words whitespace-pre-wrap">
            <Inline text={s.text.replace(/^\n+|\n+$/g, "")} />
          </p>
        ),
      )}
    </div>
  );
}

function CodeBlock({ code, lang }: { code: string; lang: string }) {
  return (
    <div className="group/code overflow-hidden rounded-lg border border-line bg-bg">
      <div className="flex h-7 items-center justify-between border-b border-line-soft pr-1 pl-3 text-2xs text-faint">
        <span className="font-mono">{lang || "code"}</span>
        <span className="opacity-0 transition-opacity group-hover/code:opacity-100 focus-within:opacity-100">
          <CopyButton text={code} />
        </span>
      </div>
      <pre className="overflow-x-auto px-3 py-2.5 font-mono text-xs leading-[1.6] text-fg/90">{code}</pre>
    </div>
  );
}

// --- tool calls -------------------------------------------------------------------------

const TOOL_TONE: Record<string, "info" | "ok" | "err" | "muted"> = {
  pending: "muted",
  in_progress: "info",
  completed: "ok",
  failed: "err",
};
const TOOL_LABEL: Record<string, string> = {
  pending: "Pending",
  in_progress: "Running",
  completed: "Done",
  failed: "Failed",
};

/** Collapsible row shell shared by tool calls and diffs. */
function Accordion({
  open,
  onToggle,
  icon,
  title,
  meta,
  children,
  className,
}: {
  open: boolean;
  onToggle: () => void;
  icon: ReactNode;
  title: ReactNode;
  meta?: ReactNode;
  children?: ReactNode;
  className?: string;
}) {
  return (
    <div className={cx("overflow-hidden rounded-lg border border-line bg-surface transition-colors", open && "border-line-strong", className)}>
      <button
        type="button"
        onClick={onToggle}
        aria-expanded={open}
        className="flex h-8 w-full items-center gap-2 px-2.5 text-left text-xs transition-colors hover:bg-white/[0.025]"
      >
        <IconChevron size={12} className={cx("shrink-0 text-ghost transition-transform duration-150", open && "rotate-90")} />
        <span className="shrink-0 text-faint">{icon}</span>
        <span className="min-w-0 flex-1 truncate font-mono text-[11.5px] text-muted">{title}</span>
        {meta}
      </button>
      {open ? <div className="animate-fade-in border-t border-line">{children}</div> : null}
    </div>
  );
}

function ToolCall({ it }: { it: Extract<TimelineItem, { kind: "tool" }> }) {
  const p = it.payload;
  // Turnout's own entries (setup, why an agent stopped): `SessionEmitter::note` in the daemon.
  const note = p.raw as { turnout?: string; output?: string } | null;
  const own = typeof note?.turnout === "string";
  const [toggled, setOpen] = useState<boolean | null>(null);
  const open = toggled ?? (own && p.status === "failed");
  const tone = TOOL_TONE[p.status] ?? "muted";
  const json = own ? note.output : JSON.stringify(p.raw, null, 2);
  return (
    <Accordion
      open={open}
      onToggle={() => setOpen(!open)}
      icon={<IconTool size={13} />}
      title={p.title}
      meta={
        <span className="inline-flex shrink-0 items-center gap-1.5 text-2xs text-faint">
          {p.status === "in_progress" ? <Spinner size={11} className="text-info" /> : <Dot tone={tone} className="size-1.5" />}
          {TOOL_LABEL[p.status] ?? p.status.replace("_", " ")}
        </span>
      }
    >
      {json && json !== "{}" && json !== "null" ? (
        <pre className="max-h-72 overflow-auto bg-bg/60 px-3 py-2.5 font-mono text-[11px] leading-[1.6] whitespace-pre-wrap text-muted">{json}</pre>
      ) : (
        <p className="px-3 py-2.5 text-2xs text-faint">{own && p.status === "in_progress" ? "Still running…" : "No details reported for this call."}</p>
      )}
    </Accordion>
  );
}

// --- diffs ------------------------------------------------------------------------------

export function DiffView({ patch }: { patch: string }) {
  const lines = patch.split("\n");
  return (
    <pre className="max-h-[28rem] overflow-auto bg-bg/60 py-1.5 font-mono text-[11px] leading-[1.6]">
      {lines.map((l, i) => {
        const c = diffLineClass(l);
        return (
          <div
            key={i}
            className={cx(
              "border-l-2 px-3",
              c === "add" && "border-ok/50 bg-ok/[0.07] text-ok/90",
              c === "del" && "border-rose-400/50 bg-rose-400/[0.07] text-rose-200/90",
              c === "hunk" && "border-transparent bg-white/[0.02] text-faint",
              c === "meta" && "border-transparent font-medium text-muted",
              c === "ctx" && "border-transparent text-muted/80",
            )}
          >
            {l || " "}
          </div>
        );
      })}
    </pre>
  );
}

function DiffStat({ added, deleted }: { added: number; deleted: number }) {
  return (
    <span className="font-mono text-2xs tabular-nums">
      <span className="text-ok/80">+{added}</span> <span className="text-rose-300/80">−{deleted}</span>
    </span>
  );
}

function DiffCard({ it }: { it: Extract<TimelineItem, { kind: "diff" }> }) {
  const p = it.payload;
  const [open, setOpen] = useState(false);
  return (
    <div className="overflow-hidden rounded-lg border border-line bg-surface">
      <div className="flex h-8 items-center gap-2 px-2.5 text-xs">
        <IconDiff size={13} className="shrink-0 text-faint" />
        <span className="font-medium text-fg">Changes</span>
        <span className="text-2xs text-faint">
          {p.files_changed} file{p.files_changed === 1 ? "" : "s"}
        </span>
        <DiffStat added={p.lines_added} deleted={p.lines_deleted} />
        <time className="ml-auto text-2xs text-ghost">{relativeTime(it.at)}</time>
      </div>
      {p.stat ? (
        <pre className="overflow-x-auto border-t border-line-soft bg-bg/40 px-3 py-2 font-mono text-[11px] leading-[1.6] text-muted">{p.stat}</pre>
      ) : null}
      {p.patch ? (
        <>
          <button
            type="button"
            aria-expanded={open}
            onClick={() => setOpen((o) => !o)}
            className="flex h-7 w-full items-center gap-1.5 border-t border-line-soft px-2.5 text-left text-2xs text-faint transition-colors hover:bg-white/[0.025] hover:text-fg"
          >
            <IconChevron size={11} className={cx("transition-transform duration-150", open && "rotate-90")} />
            <IconFile size={11} />
            {open ? "Hide patch" : "Show patch"}
          </button>
          {open ? (
            <div className="animate-fade-in border-t border-line">
              <DiffView patch={p.patch} />
            </div>
          ) : null}
        </>
      ) : null}
    </div>
  );
}

// --- handoffs ---------------------------------------------------------------------------

function Handoff({ it }: { it: Extract<TimelineItem, { kind: "handoff" }> }) {
  const [open, setOpen] = useState(false);
  const p = it.payload;
  return (
    <div className="flex flex-col gap-2 py-1">
      <div className="flex items-center gap-3">
        <span className="h-px flex-1 bg-line" />
        <button
          type="button"
          aria-expanded={open}
          onClick={() => setOpen((o) => !o)}
          className="inline-flex h-6 items-center gap-1.5 rounded-full bg-white/[0.04] px-2.5 text-2xs font-medium text-muted ring-1 ring-inset ring-line transition-colors hover:text-fg hover:ring-line-strong"
        >
          <IconSwap size={11} />
          Handed off {harnessLabel(p.from)} → {harnessLabel(p.to)}
          <IconChevron size={10} className={cx("text-ghost transition-transform", open && "rotate-90")} />
        </button>
        <span className="h-px flex-1 bg-line" />
      </div>
      {open ? (
        <pre className="animate-fade-in overflow-x-auto rounded-lg border border-line bg-surface px-3 py-2.5 font-mono text-[11px] leading-[1.6] whitespace-pre-wrap text-muted">
          {p.context}
        </pre>
      ) : null}
    </div>
  );
}

// --- approvals --------------------------------------------------------------------------

/** Turn ACP option ids (`allow_once`) into readable labels while keeping the id visible. */
function optionLabel(opt: string): string {
  const s = opt.replace(/[_-]+/g, " ").trim();
  return s ? s.charAt(0).toUpperCase() + s.slice(1) : opt;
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

  if (resolved) {
    const rejected = resolved.choice === "reject";
    return (
      <div className="flex items-center gap-2 rounded-lg border border-line bg-surface px-3 py-2 text-xs">
        <IconCheckCircle size={13} className="shrink-0 text-faint" />
        <span className="min-w-0 flex-1 truncate text-muted">{p.title}</span>
        <Badge tone={rejected ? "err" : "ok"}>
          {rejected ? <IconX size={10} /> : <IconCheck size={10} />}
          {optionLabel(resolved.choice)}
        </Badge>
      </div>
    );
  }

  const options = p.options.length ? p.options : ["approve"];
  return (
    <div role="group" aria-label="Approval requested" className="overflow-hidden rounded-xl border border-warn/30 bg-warn/[0.05] shadow-card">
      <div className="flex items-center gap-2 border-b border-warn/15 px-3.5 py-2 text-2xs font-medium text-warn">
        <IconAlert size={13} />
        Approval requested
        <Dot tone="warn" pulse className="ml-auto size-1.5" />
      </div>
      <div className="px-3.5 py-3">
        <p className="text-[13px] leading-relaxed whitespace-pre-wrap text-fg">{p.title}</p>
        <div className="mt-3 flex flex-wrap items-center gap-1.5">
          {options.map((opt, i) => (
            <Button
              key={opt}
              size="sm"
              variant={i === 0 ? "primary" : "secondary"}
              busy={busy === opt}
              icon={<IconCheck size={13} />}
              title={opt}
              onClick={() => act(opt, () => blockAction(blockId, { action: "approve", request_id: p.request_id, choice: opt }))}
            >
              {optionLabel(opt)}
              <span className="sr-only"> ({opt})</span>
            </Button>
          ))}
          <Button
            size="sm"
            variant="danger"
            busy={busy === "__reject"}
            icon={<IconX size={13} />}
            onClick={() => act("__reject", () => blockAction(blockId, { action: "reject", request_id: p.request_id }))}
          >
            Reject
          </Button>
        </div>
      </div>
    </div>
  );
}
