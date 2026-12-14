// The conversation, drawn as one track (`.track` in index.css): prompts are stops, agent text runs alongside,
// tool calls are ticks, approvals hold the line. OWNER: W5 (Team B — session workspace).
import { useEffect, useLayoutEffect, useRef, useState, type ReactNode } from "react";
import type { BlockId } from "../../bindings";
import { blockAction } from "../../store/app";
import { harnessLabel, relativeTime } from "../../lib/format";
import { diffLineClass, splitInlineCode, splitMessage, toolOutput, type TimelineItem } from "../../lib/timeline";
import { AgentLogo } from "../../components/AgentLogo";
import { Button, cx } from "../../components/ui";
import { IconArrowDown, IconBranch, IconChevron, IconServer, IconSwap } from "../../components/icons";
import { CodeBlock, Markdown } from "./Markdown";

type Of<K extends TimelineItem["kind"]> = Extract<TimelineItem, { kind: K }>;

export function EventStream({
  blockId,
  items,
  thought = "",
  running,
  tail,
}: {
  blockId: BlockId;
  items: TimelineItem[];
  /** What the agent is thinking right now. */
  thought?: string;
  running: boolean;
  /** Rendered after the last item (session-level gates). */
  tail?: ReactNode;
}) {
  const end = useRef<HTMLDivElement>(null);
  const stick = useRef(true);
  const [detached, setDetached] = useState(false);

  useEffect(() => {
    if (stick.current) end.current?.scrollIntoView?.({ block: "end" });
  }, [items, running, thought]);

  const jump = () => {
    stick.current = true;
    setDetached(false);
    end.current?.scrollIntoView?.({ block: "end", behavior: "smooth" });
  };

  const turnStart = items.filter((i) => i.kind === "user").at(-1)?.at ?? items[0]?.at;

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
        // Read out when it is finished, not word by word.
        aria-busy={running}
        aria-label="Conversation"
      >
        <div className="mx-auto max-w-[47rem] px-4 pt-8 pb-10 text-[15px] leading-6 md:px-6">
          {items.length === 0 && !tail && !running ? (
            <p className="text-muted">No messages yet. Write the first one below.</p>
          ) : (
            <ol className="track">
              {items.map((it, i) => (
                <li key={it.seq} className={gap(it, items[i - 1])}>
                  <Item blockId={blockId} it={it} running={running} speaker={speakerBefore(items, i)} />
                </li>
              ))}
              {tail ? <li className="[--gap:1.25rem]">{tail}</li> : null}
              {running ? (
                <li className="[--gap:1rem]">
                  <Working since={turnStart} thought={thought} />
                </li>
              ) : null}
            </ol>
          )}
        </div>
        <div ref={end} />
      </div>
      {detached ? (
        <div className="absolute bottom-3 left-1/2 -translate-x-1/2">
          <Button size="sm" onClick={jump} icon={<IconArrowDown size={12} />}>
            Jump to latest
          </Button>
        </div>
      ) : null}
    </div>
  );
}

/** Space above an item: a new prompt starts a new section, consecutive tool calls form one list. */
function gap(it: TimelineItem, prev: TimelineItem | undefined): string {
  if (!prev) return "[--gap:0px]";
  if (it.kind === "user") return "[--gap:2.5rem]";
  if (it.kind === "tool" && prev.kind === "tool") return "[--gap:0px]";
  if (it.kind === "tool" || prev.kind === "tool") return "[--gap:0.75rem]";
  return "[--gap:1.25rem]";
}

/** Who spoke last, as far as the reader knows: null at the start of a turn, so the agent is marked again. */
function speakerBefore(items: TimelineItem[], i: number): { harness: string | null; sameTurn: boolean } {
  let sameTurn = true;
  for (let j = i - 1; j >= 0; j--) {
    const p = items[j];
    if (p.kind === "agent") return { harness: p.payload.harness, sameTurn };
    if (p.kind === "user") sameTurn = false;
  }
  return { harness: null, sameTurn: false };
}

/** Sits on the line, level with the first line of text. `bg-bg` interrupts the line behind it. */
function Mark({ children, className }: { children?: ReactNode; className?: string }) {
  return (
    <span aria-hidden className={cx("track-mark", className)}>
      {children}
    </span>
  );
}
const Stop = ({ className }: { className: string }) => <span className={cx("size-[7px] outline-4 outline-bg", className)} />;

function Item({
  blockId,
  it,
  running,
  speaker,
}: {
  blockId: BlockId;
  it: TimelineItem;
  running: boolean;
  speaker: { harness: string | null; sameTurn: boolean };
}) {
  switch (it.kind) {
    case "user":
      return (
        <div className="relative rounded-md bg-raised px-3.5 py-2.5">
          <Mark className="-left-8">
            <Stop className="bg-fg" />
          </Mark>
          <span className="sr-only">You: </span>
          <time className="float-right ml-4 text-xs leading-6 text-faint">{relativeTime(it.at)}</time>
          <MessageText text={it.payload.text} />
        </div>
      );
    case "agent": {
      const who = it.payload.harness;
      const changed = speaker.harness !== who;
      return (
        <>
          {changed || !speaker.sameTurn ? (
            <Mark>
              <span className="bg-bg py-1">
                <AgentLogo agent={who} size={15} />
              </span>
            </Mark>
          ) : null}
          <span className={changed ? "mb-0.5 block text-sm leading-6 text-muted" : "sr-only"}>{harnessLabel(who)}</span>
          <Markdown text={it.payload.text} />
        </>
      );
    }
    case "tool":
      return <ToolCall it={it} running={running} />;
    case "diff":
      return <Changes it={it} />;
    case "handoff":
      return <Handoff it={it} />;
    case "moved":
      return <Moved it={it} />;
    case "approval":
      return <Approval blockId={blockId} it={it} />;
  }
}

/** The open end of the track, and how long this turn has taken. */
function Working({ since, thought }: { since: number | undefined; thought: string }) {
  const [now, setNow] = useState(Date.now);
  useEffect(() => {
    const t = setInterval(() => setNow(Date.now()), 1000);
    return () => clearInterval(t);
  }, []);
  return (
    <div className="pb-4 text-sm leading-6 text-muted">
      <span aria-hidden className="track-end" />
      {thought ? "Thinking" : "Working"}
      {/* Hidden from the live region, which would read every second aloud. */}
      {since ? (
        <span aria-hidden className="ml-2 text-faint tabular-nums">
          {elapsed(now - since)}
        </span>
      ) : null}
      {thought ? <Tail className="mt-1 max-h-24 text-faint">{thought}</Tail> : null}
    </div>
  );
}

/** A text that grows: its end stays in view. */
function Tail({ className, children }: { className?: string; children: string }) {
  const ref = useRef<HTMLPreElement>(null);
  useLayoutEffect(() => {
    if (ref.current) ref.current.scrollTop = ref.current.scrollHeight;
  }, [children]);
  return (
    <pre ref={ref} className={cx("scrollbar-none overflow-y-auto font-sans wrap-anywhere whitespace-pre-wrap", className)}>
      {children}
    </pre>
  );
}

export function elapsed(ms: number): string {
  const s = Math.max(0, Math.floor(ms / 1000));
  const m = Math.floor(s / 60);
  if (m < 1) return `${s}s`;
  return m < 60 ? `${m}m ${s % 60}s` : `${Math.floor(m / 60)}h ${m % 60}m`;
}

/** What the user typed, as typed: only code is set apart. */
export function MessageText({ text }: { text: string }) {
  return (
    <div className="flex flex-col gap-2">
      {splitMessage(text).map((s, i) =>
        s.kind === "code" ? (
          <CodeBlock key={i} code={s.text} lang={s.lang} />
        ) : (
          <p key={i} className="wrap-anywhere whitespace-pre-wrap">
            {splitInlineCode(s.text.replace(/^\n+|\n+$/g, "")).map((t, j) =>
              j % 2 ? (
                <code key={j} className="inline-code">
                  {t}
                </code>
              ) : (
                t
              ),
            )}
          </p>
        ),
      )}
    </div>
  );
}

// --- tool calls -------------------------------------------------------------------------

const OUTPUT = "overflow-auto rounded-md border border-line bg-surface px-3.5 py-2.5 font-mono text-xs leading-[1.6]";

function ToolCall({ it, running }: { it: Of<"tool">; running: boolean }) {
  const p = it.payload;
  // Turnout's own entries (setup, why an agent stopped): `SessionEmitter::note` in the daemon.
  const note = p.raw as { turnout?: string; output?: string } | null;
  const own = typeof note?.turnout === "string";
  const [toggled, setOpen] = useState<boolean | null>(null);
  const open = toggled ?? (own && p.status === "failed");
  const failed = p.status === "failed";
  const unfinished = p.status === "pending" || p.status === "in_progress";
  const command = !own && it.toolKind === "execute";
  // No title yet: the agent is still writing what it wants to do.
  const title = p.title || it.live?.input || (running ? "" : "Stopped before it began");
  const output = unfinished && running ? it.live?.output : undefined;
  // Some agents never move a call past `pending`, so whether it runs depends on the chat.
  const state = failed ? "Failed" : unfinished ? (running ? "Running" : "No result") : null;

  return (
    <>
      <Mark className="h-7">
        {failed ? (
          <Stop className="bg-err" />
        ) : unfinished && running ? (
          <Stop className="bg-bg ring-1 ring-fg ring-inset" />
        ) : (
          <span className="ml-[7px] h-px w-[7px] bg-faint" />
        )}
      </Mark>
      <button
        type="button"
        onClick={() => setOpen(!(open || (output && toggled !== false)))}
        aria-expanded={open || !!(output && toggled !== false)}
        className="group/tool flex h-7 w-full items-center gap-2 text-left text-[13px] text-muted transition-colors hover:text-fg pointer-coarse:h-9"
      >
        <span className={cx("min-w-0 truncate", !own && "font-mono", failed && "text-fg")}>
          {command ? (
            <span aria-hidden className="text-faint">
              ${" "}
            </span>
          ) : null}
          {/* The title on its own, so it can be found and selected as is. */}
          <span>{title}</span>
        </span>
        <IconChevron size={11} className={cx("shrink-0 text-ghost transition-transform duration-150 group-hover/tool:text-muted", open && "rotate-90")} />
        {state ? <span className={cx("ml-auto shrink-0 text-xs", failed ? "text-err" : "text-faint")}>{state}</span> : <span className="sr-only">Done</span>}
      </button>
      {output && toggled !== false ? (
        <Tail className="mt-0.5 mb-2 max-h-60 rounded-md border border-line bg-surface px-3.5 py-2.5 font-mono! text-xs leading-[1.6] text-muted">{output}</Tail>
      ) : open ? <ToolDetails it={it} own={own} command={command} running={running && unfinished} /> : null}
    </>
  );
}

function ToolDetails({ it, own, command, running }: { it: Of<"tool">; own: boolean; command: boolean; running: boolean }) {
  const { raw, title } = it.payload;
  const json = JSON.stringify(raw, null, 2);
  const out = own ? (raw as { output?: string }).output : (toolOutput(raw) ?? (running || !json || json === "{}" || json === "null" ? null : json));
  // The row cuts long commands off; here they are whole.
  const whole = command && (title.length > 70 || title.includes("\n"));
  return (
    <pre className={cx(OUTPUT, "mt-0.5 mb-2 max-h-80 wrap-anywhere whitespace-pre-wrap text-muted")}>
      {whole ? <span className="mb-2 block text-fg">$ {title}</span> : null}
      {out || <span className="text-faint">{running ? "Still running" : "The agent reported no output"}</span>}
    </pre>
  );
}

// --- diffs ------------------------------------------------------------------------------

export function DiffView({ patch }: { patch: string }) {
  return (
    <pre className="max-h-[28rem] overflow-auto rounded-md border border-line bg-surface py-2 font-mono text-xs leading-[1.6]">
      {patch.split("\n").map((l, i) => {
        const c = diffLineClass(l);
        return (
          <div
            key={i}
            className={cx(
              "min-w-fit px-3.5",
              c === "add" && "bg-ok/[0.08] text-ok",
              c === "del" && "bg-err/[0.08] text-err",
              c === "hunk" && "text-faint",
              c === "meta" && "text-fg",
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

function Changes({ it }: { it: Of<"diff"> }) {
  const p = it.payload;
  const [open, setOpen] = useState(false);
  return (
    <div className="text-sm leading-6">
      <Mark>
        <Stop className="bg-bg ring-1 ring-muted ring-inset" />
      </Mark>
      <div className="flex items-baseline gap-2.5">
        <span className="text-fg">
          {p.files_changed} file{p.files_changed === 1 ? "" : "s"} changed
        </span>
        <span className="tabular-nums">
          <span className="text-ok">+{p.lines_added}</span> <span className="text-err">−{p.lines_deleted}</span>
        </span>
        {p.patch ? (
          <button type="button" aria-expanded={open} onClick={() => setOpen((o) => !o)} className="ml-auto text-xs text-muted hover:text-fg">
            {open ? "Hide patch" : "Show patch"}
          </button>
        ) : null}
      </div>
      {p.stat ? <pre className="overflow-x-auto font-mono text-xs leading-5 text-muted">{p.stat.replace(/^ +/gm, "")}</pre> : null}
      {open && p.patch ? (
        <div className="mt-2">
          <DiffView patch={p.patch} />
        </div>
      ) : null}
    </div>
  );
}

// --- handoffs ---------------------------------------------------------------------------

function Handoff({ it }: { it: Of<"handoff"> }) {
  const p = it.payload;
  return (
    <Switched icon={<IconSwap size={13} />} context={p.context}>
      Handed off from {harnessLabel(p.from)} to {harnessLabel(p.to)}
    </Switched>
  );
}

/** The chat went on somewhere else. */
function Moved({ it }: { it: Of<"moved"> }) {
  const p = it.payload;
  const branch = p.from_branch !== p.to_branch;
  const node = !!p.to_node && p.from_node !== p.to_node;
  return (
    <>
      <Switched icon={branch ? <IconBranch size={13} /> : <IconServer size={13} />} context={p.context}>
        {branch ? (
          <>
            Switched from <span className="font-mono">{p.from_branch}</span> to <span className="font-mono text-fg">{p.to_branch}</span>
            {node ? `, on ${p.to_node}` : null}
          </>
        ) : (
          <>
            Moved {p.from_node ? `from ${p.from_node} ` : null}to <span className="text-fg">{p.to_node ?? "any node"}</span>
          </>
        )}
      </Switched>
      {p.note ? <p className="text-sm leading-5 text-pretty text-muted">{p.note}</p> : null}
    </>
  );
}

/** A break in the conversation that a new agent session was briefed for. */
function Switched({ icon, context, children }: { icon: ReactNode; context: string; children: ReactNode }) {
  const [open, setOpen] = useState(false);
  const mark = (
    <Mark>
      <span className="bg-bg py-1 text-muted">{icon}</span>
    </Mark>
  );
  if (!context) {
    return (
      <div className="text-sm leading-6 text-muted">
        {mark}
        {children}
      </div>
    );
  }
  return (
    <>
      {mark}
      <button
        type="button"
        aria-expanded={open}
        onClick={() => setOpen((o) => !o)}
        title="What the agent was told"
        className="flex items-center gap-2 text-left text-sm leading-6 text-muted transition-colors hover:text-fg"
      >
        <span>{children}</span>
        <IconChevron size={11} className={cx("text-ghost transition-transform duration-150", open && "rotate-90")} />
      </button>
      {open ? <pre className={cx(OUTPUT, "mt-1 wrap-anywhere whitespace-pre-wrap text-muted")}>{context}</pre> : null}
    </>
  );
}

// --- approvals --------------------------------------------------------------------------

/** Turn ACP option ids (`allow_once`) into readable labels while keeping the id visible. */
function optionLabel(opt: string): string {
  const s = opt.replace(/[_-]+/g, " ").trim();
  return s ? s.charAt(0).toUpperCase() + s.slice(1) : opt;
}

/** The line stops here until the user decides. Used for agent requests and for session-level gates. */
export function Gate({ label, title, children, actions }: { label: string; title: string; children?: ReactNode; actions: ReactNode }) {
  return (
    <div role="group" aria-label={label}>
      <Mark>
        <Stop className="bg-warn" />
      </Mark>
      <p className="text-sm leading-6 text-warn">{label}</p>
      <p className="wrap-anywhere whitespace-pre-wrap text-fg">{title}</p>
      {children ? <p className="text-sm leading-5 text-muted">{children}</p> : null}
      <div className="mt-3 flex flex-wrap items-center gap-2">{actions}</div>
    </div>
  );
}

function Approval({ blockId, it }: { blockId: BlockId; it: Of<"approval"> }) {
  const [busy, setBusy] = useState<string | null>(null);
  const p = it.payload;
  const act = async (key: string, run: () => Promise<unknown>) => {
    setBusy(key);
    await run().catch(() => {});
    setBusy(null);
  };

  if (it.resolution) {
    const rejected = it.resolution.choice === "reject";
    return (
      <div className="flex items-baseline gap-4 text-sm leading-6">
        <Mark>
          <span className="ml-[7px] h-px w-[7px] bg-faint" />
        </Mark>
        <span className="min-w-0 truncate text-muted" title={p.title}>
          {p.title}
        </span>
        <span className={cx("ml-auto shrink-0 text-xs", rejected ? "text-err" : "text-faint")}>{rejected ? "Rejected" : optionLabel(it.resolution.choice)}</span>
      </div>
    );
  }

  const options = p.options.length ? p.options : ["approve"];
  return (
    <Gate
      label="Approval requested"
      title={p.title}
      actions={
        <>
          {options.map((opt, i) => (
            <Button
              key={opt}
              variant={i === 0 ? "primary" : "secondary"}
              busy={busy === opt}
              title={opt}
              onClick={() => act(opt, () => blockAction(blockId, { action: "approve", request_id: p.request_id, choice: opt }))}
            >
              {optionLabel(opt)}
              <span className="sr-only"> ({opt})</span>
            </Button>
          ))}
          <Button variant="ghost" busy={busy === "__reject"} onClick={() => act("__reject", () => blockAction(blockId, { action: "reject", request_id: p.request_id }))}>
            Reject
          </Button>
        </>
      }
    />
  );
}
