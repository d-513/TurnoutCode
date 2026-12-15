// The conversation, drawn as one track (`.track` in index.css): prompts are stops, agent text runs alongside,
// tool calls are ticks, approvals hold the line. OWNER: W5 (Team B — session workspace).
import { memo, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, type ReactNode } from "react";
import type { ApprovalKind, BlockId, HarnessKind, ProjectId, Round, SessionEventId, StepKind, Task } from "../../bindings";
import { STEP_LABEL, STEPS } from "../../lib/steps";
import { blockAction } from "../../store/app";
import { harnessLabel, relativeTime } from "../../lib/format";
import { splitInlineCode, splitMessage, toolOutput, type ItemOf, type TimelineItem } from "../../lib/timeline";
import { AgentLogo } from "../../components/AgentLogo";
import { Button, cx } from "../../components/ui";
import { Question } from "./Question";
import { IconBranch, IconChevron, IconFile, IconServer, IconSwap } from "../../components/icons";
import { CodeBlock, Markdown } from "./Markdown";
import { MessageActions, type Revising } from "./MessageActions";
import { Pins, type Pin } from "./Pins";
import { ConfirmDelete, EditMessage, type Cut } from "./Revise";
import { SelectionQuote } from "./SelectionQuote";
import { quote } from "./drafts";
import { Chips, openArtifact } from "./Attachments";
import { Wrote } from "./Wrote";
import { RoundLabel } from "../tasks/Task";
import { roundOf } from "../../lib/tasks";
import { CheckRun } from "./CheckRun";
import { CredentialRequest } from "./CredentialRequest";

export function EventStream({
  projectId,
  blockId,
  items,
  thought = "",
  running,
  working,
  since,
  waiting,
  waitingFor,
  readOnly,
  pins,
  revising,
  onRevise,
  tail,
  task,
}: {
  projectId: ProjectId;
  blockId: BlockId;
  items: TimelineItem[];
  /** What the agent is thinking right now. */
  thought?: string;
  running: boolean;
  /** The agent is in the middle of a turn, also while it waits for an answer. */
  working: boolean;
  /** When this turn began. */
  since: number | undefined;
  /** So many messages at the end are for after this turn. */
  waiting: number;
  /** What to say about them. */
  waitingFor: string;
  /** Nothing can be said here any more. */
  readOnly: boolean;
  pins: SessionEventId[];
  /** The message being edited or deleted. */
  revising: Revising | null;
  onRevise: (r: Revising | null) => void;
  /** Rendered after the last item (session-level gates). */
  tail?: ReactNode;
  /** The chat is a task: its messages start rounds. */
  task?: Task | null;
}) {
  const view = useRef<HTMLDivElement>(null);
  const list = useRef<HTMLOListElement>(null);
  const end = useRef<HTMLDivElement>(null);
  const stick = useRef(true);
  const [detached, setDetached] = useState(false);

  const changed = useRef(0);
  useEffect(() => {
    changed.current = Date.now();
    if (stick.current) end.current?.scrollIntoView?.({ block: "end" });
  }, [items, running, thought]);

  // A growing composer or a smaller window must not push the last thing said (or asked) out of sight. Text is drawn
  // a little after it came (`Markdown`), so it counts for a moment; a tool call you open does not scroll.
  useEffect(() => {
    if (!view.current || typeof ResizeObserver === "undefined") return;
    const ro = new ResizeObserver((sizes) => {
      const ours = sizes.some((s) => s.target === view.current) || Date.now() - changed.current < 2000;
      if (stick.current && ours) end.current?.scrollIntoView({ block: "end" });
    });
    ro.observe(view.current);
    ro.observe(view.current.firstElementChild!);
    return () => ro.disconnect();
  }, []);

  const toEnd = () => {
    stick.current = true;
    setDetached(false);
    end.current?.scrollIntoView?.({ block: "end", behavior: "smooth" });
  };

  const rows = useMemo(() => layout(items), [items]);
  const pinned = useMemo(() => {
    const at = new Map<SessionEventId, number>();
    items.forEach((it, i) => it.ids.forEach((id) => at.set(id, i)));
    return pins
      .filter((event) => at.has(event))
      .sort((a, b) => at.get(a)! - at.get(b)!)
      .map((event) => ({ event, it: items[at.get(event)!] }))
      .filter((p): p is Pin => p.it.kind === "user" || p.it.kind === "agent");
  }, [items, pins]);
  const pinOf = useMemo(() => new Map(pinned.map((p) => [p.it.id, p.event])), [pinned]);

  const jumpTo = (p: Pin) => {
    const el = [...(list.current?.children ?? [])].find((c) => (c as HTMLElement).dataset.id === p.it.id) as HTMLElement | undefined;
    if (!el) return;
    stick.current = false;
    el.scrollIntoView({ block: "start" });
    el.dataset.flash = "";
    setTimeout(() => delete el.dataset.flash, 900);
  };

  const finish = useCallback(() => {
    onRevise(null);
    document.querySelector<HTMLElement>("[data-message-bar] textarea")?.focus({ preventScroll: true });
  }, [onRevise]);
  const onQuote = useCallback((text: string) => quote(blockId, text), [blockId]);

  const cutAt = revising ? items.findIndex((i) => i.id === revising.id) : -1;
  const now = items.length - waiting;
  const lines = rows.map((r, i) => (
    <Row
      key={r.it.id}
      projectId={projectId}
      blockId={blockId}
      {...r}
      round={task ? roundOf(task, r.it.id) : undefined}
      limit={task?.limit ?? 0}
      running={running && r.it.kind === "tool"}
      pin={pinOf.get(r.it.id)}
      readOnly={readOnly}
      waitingFor={i >= now ? waitingFor : undefined}
      revise={i === cutAt ? revising!.mode : undefined}
      more={i === cutAt && i < items.length - 1}
      working={i === cutAt && working}
      onRevise={onRevise}
      onDone={finish}
    />
  ));
  // One list, so that a message that has waited stays the same element when its turn comes.
  const ends = [
    tail ? (
      <li key="tail" className="[--gap:1.25rem]">
        {tail}
      </li>
    ) : null,
    running ? (
      <li key="working" className="[--gap:1rem]">
        <Working since={since} thought={thought} />
      </li>
    ) : null,
  ];

  return (
    <div className="chat relative flex min-h-0 flex-1 flex-col">
      <Pins blockId={blockId} pins={pinned} onJump={jumpTo} />
      <div
        ref={view}
        onScroll={(e) => {
          const el = e.currentTarget;
          const near = el.scrollHeight - el.scrollTop - el.clientHeight < 80;
          stick.current = near;
          if (near === detached) setDetached(!near);
        }}
        className="min-h-0 flex-1 overflow-x-hidden overflow-y-auto"
        aria-live="polite"
        // Read out when it is finished, not word by word.
        aria-busy={running}
        aria-label="Conversation"
      >
        <div className="mx-auto max-w-[47rem] px-4 pt-8 pb-10 text-[15px] leading-6 md:px-6">
          {items.length === 0 && !tail && !running ? (
            <p className="text-muted">No messages yet. Write the first one below.</p>
          ) : (
            <ol ref={list} className="track">
              {[...lines.slice(0, now), ...ends, ...lines.slice(now)]}
            </ol>
          )}
        </div>
        <div ref={end} />
      </div>
      {readOnly ? null : <SelectionQuote within={list} onQuote={onQuote} />}
      {detached ? (
        <div className="pointer-events-none absolute inset-x-0 bottom-3 flex justify-center">
          <Button size="sm" onClick={toEnd} className="pointer-events-auto bg-overlay shadow-pop outline-none!">
            Jump to latest
          </Button>
        </div>
      ) : null}
    </div>
  );
}

/** What a row needs to know about its neighbours. Strings and booleans, so that `memo` sees when nothing changed. */
type Placed = {
  it: TimelineItem;
  gap: string;
  /** The agent's logo: where it begins to speak. */
  logo: boolean;
  /** Its name too: where another one spoke before. */
  named: boolean;
  /** Part of a step: from a message that starts one up to the next message. */
  step: StepKind | null;
};

function layout(items: TimelineItem[]): Placed[] {
  let who: HarnessKind | null = null;
  let fresh = true;
  let step: StepKind | null = null;
  return items.map((it, i) => {
    if (it.kind === "user") step = it.payload.step ?? null;
    const placed: Placed = { it, gap: gap(it, items[i - 1]), logo: false, named: false, step };
    if (it.kind === "user") fresh = true;
    else if (it.kind === "handoff") {
      who = it.payload.to;
      fresh = true;
    } else if (it.kind === "agent") {
      placed.named = who !== it.payload.harness;
      placed.logo = placed.named || fresh;
      who = it.payload.harness;
      fresh = false;
    }
    return placed;
  });
}

/** Space above an item: a new prompt starts a new section, consecutive tool calls form one list. */
function gap(it: TimelineItem, prev: TimelineItem | undefined): string {
  if (!prev) return "[--gap:0px]";
  if (it.kind === "user") return "[--gap:2.5rem]";
  if (it.kind === "tool" && prev.kind === "tool") return "[--gap:0px]";
  if (it.kind === "tool" || prev.kind === "tool" || it.kind === "check") return "[--gap:0.75rem]";
  return "[--gap:1.25rem]";
}

type RowProps = Placed & {
  projectId: ProjectId;
  /** The round of a task this message starts. */
  round: Round | undefined;
  limit: number;
  blockId: BlockId;
  running: boolean;
  /** The pinned event in this message. */
  pin: SessionEventId | undefined;
  readOnly: boolean;
  /** No agent has got it yet: what to say about that. */
  waitingFor: string | undefined;
  revise: Revising["mode"] | undefined;
  onRevise: (r: Revising | null) => void;
  onDone: () => void;
} & Omit<Cut, "waits">;

/** Memoised: while text streams in, only its own row is drawn again. */
const Row = memo(function Row({ projectId, blockId, it, gap, logo, named, step, running, pin, readOnly, waitingFor, revise, more, working, onRevise, onDone, round, limit }: RowProps) {
  const [hover, setHover] = useState(false);
  const message = it.kind === "user" || it.kind === "agent";
  const cut = { more, working, waits: !!waitingFor };
  if (!message) {
    return (
      <li data-id={it.id} data-step={step ?? undefined} className={gap}>
        <Item projectId={projectId} blockId={blockId} it={it} running={running} readOnly={readOnly} />
      </li>
    );
  }
  return (
    <li
      data-id={it.id}
      data-cut={revise}
      data-step={step ?? undefined}
      className={cx("msg", gap)}
      onPointerEnter={(e) => {
        if (e.pointerType === "mouse") setHover(true);
      }}
      onPointerLeave={() => setHover(false)}
    >
      {it.kind === "agent" ? (
        <>
          {logo ? (
            <Mark>
              <span className="bg-bg py-1">
                <AgentLogo agent={it.payload.harness} size={15} />
              </span>
            </Mark>
          ) : null}
          <span className={named ? "mb-0.5 block text-sm leading-6 text-muted" : "sr-only"}>{harnessLabel(it.payload.harness)}</span>
          <Markdown text={it.payload.text} />
        </>
      ) : revise === "edit" ? (
        <>
          <Mark className="h-11!">
            <Stop className={waitingFor ? OPEN : "bg-fg"} />
          </Mark>
          <EditMessage projectId={projectId} blockId={blockId} it={it} cut={cut} onDone={onDone} />
        </>
      ) : (
        <>
          {round ? <RoundLabel round={round} limit={limit} /> : null}
          <UserMessage projectId={projectId} blockId={blockId} it={it} waits={!!waitingFor} bare={!!round} turnout={round?.automatic} />
          {revise === "delete" ? (
            <ConfirmDelete blockId={blockId} it={it} cut={cut} onDone={onDone} />
          ) : waitingFor ? (
            <p className="mt-1.5 text-[13px] leading-5 text-muted">{waitingFor}</p>
          ) : null}
        </>
      )}
      {revise ? null : <MessageActions blockId={blockId} it={it} pin={pin} hover={hover} readOnly={readOnly} onRevise={onRevise} />}
    </li>
  );
});

/** Sits on the line, level with the first line of text. `bg-bg` interrupts the line behind it. */
export function Mark({ children, className }: { children?: ReactNode; className?: string }) {
  return (
    <span aria-hidden className={cx("track-mark", className)}>
      {children}
    </span>
  );
}
export const Stop = ({ className }: { className: string }) => <span className={cx("size-[7px] outline-4 outline-bg", className)} />;

const OPEN = "bg-bg border border-fg";

function UserMessage({
  projectId,
  blockId,
  it,
  waits,
  bare,
  turnout,
}: {
  projectId: ProjectId;
  blockId: BlockId;
  it: ItemOf<"user">;
  waits: boolean;
  /** Its round says what it is. */
  bare?: boolean;
  /** Written by Turnout for a task. */
  turnout?: boolean;
}) {
  const files = it.payload.attachments;
  return (
    <div className="msg-sent relative rounded-md bg-raised px-3.5 py-2.5">
      <Mark className="-left-8">
        <Stop className={waits ? OPEN : "bg-fg"} />
      </Mark>
      <span className="sr-only">{turnout ? "Turnout: " : "You: "}</span>
      <time className="float-right ml-4 text-xs leading-6 text-faint select-none">{relativeTime(it.at)}</time>
      {it.payload.step ? <StepText step={it.payload.step} text={it.payload.text} bare={bare} /> : <MessageText text={it.payload.text} />}
      {files.length ? <Chips projectId={projectId} paths={files} onOpen={(p) => openArtifact(blockId, p)} className={it.payload.text ? "mt-2" : "pt-0.5"} /> : null}
    </div>
  );
}

function Item({
  projectId,
  blockId,
  it,
  running,
  readOnly,
}: {
  projectId: ProjectId;
  blockId: BlockId;
  it: Exclude<TimelineItem, { kind: "user" | "agent" }>;
  running: boolean;
  readOnly: boolean;
}) {
  switch (it.kind) {
    case "check":
      return <CheckRun blockId={blockId} it={it} readOnly={readOnly} />;
    case "tool":
      return <ToolCall it={it} running={running} />;
    case "handoff":
      return <Took icon={<IconSwap size={13} />}>{harnessLabel(it.payload.to)} took over</Took>;
    case "moved":
      return <Moved it={it} />;
    case "approval":
      return <Approval blockId={blockId} it={it} />;
    case "credential":
      return <CredentialRequest blockId={blockId} it={it} />;
    case "artifact":
      return (
        <Took icon={<IconFile size={13} />}>
          <Wrote projectId={projectId} files={it.files} onOpen={(p) => openArtifact(blockId, p)} />
        </Took>
      );
    case "question":
      return <Question blockId={blockId} it={it} />;
    case "verdict":
      return <Verdict it={it} />;
  }
}

/** A message that starts a step: its name, the prepared instruction quietly, then what the user added. */
function StepText({ step, text, bare }: { step: StepKind; text: string; bare?: boolean }) {
  const [open, setOpen] = useState(false);
  const instruction = STEPS.find((s) => s.kind === step)?.instruction;
  const own = instruction && text.startsWith(instruction) ? text.slice(instruction.length).replace(/^\n+/, "") : null;
  return (
    <>
      {bare ? null : <p className="text-xs leading-6 font-medium text-fg">{STEP_LABEL[step]}</p>}
      {own === null ? (
        <MessageText text={text} />
      ) : (
        <>
          <Button variant="ghost" size="xs" className="-ml-1.5 text-faint" aria-expanded={open} onClick={() => setOpen(!open)}>
            {open ? "Hide the instruction" : "Instruction"}
          </Button>
          {open ? <p className="mb-2 text-[13px] leading-5 text-muted">{instruction}</p> : null}
          {own ? <MessageText text={own} /> : null}
        </>
      )}
    </>
  );
}

/** The end of a review step. */
function Verdict({ it }: { it: ItemOf<"verdict"> }) {
  const { ok, problems } = it.payload;
  return (
    <div className="text-sm leading-6">
      <Mark>
        <Stop className={ok ? "bg-ok" : "bg-err"} />
      </Mark>
      <p className="font-medium text-fg">{ok ? "Review: good" : `Review: ${problems.length === 1 ? "1 problem" : `${problems.length} problems`}`}</p>
      {problems.length ? (
        <ol className="mt-1 list-decimal space-y-1 pl-5 text-muted">
          {problems.map((p, i) => (
            <li key={i} className="wrap-anywhere">
              {p}
            </li>
          ))}
        </ol>
      ) : null}
    </div>
  );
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

/** What the user typed, as typed: only code and quotes are set apart. */
export function MessageText({ text }: { text: string }) {
  return (
    <div className="space-y-2">
      {splitMessage(text).map((s, i) =>
        s.kind === "code" ? (
          <CodeBlock key={i} code={s.text} lang={s.lang} />
        ) : s.kind === "quote" ? (
          <Quoted key={i} text={s.text} />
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

/** A reminder of what is answered to, not the message itself: long ones are cut short until you press them. */
function Quoted({ text }: { text: string }) {
  const [whole, setWhole] = useState(false);
  const long = text.length > 320 || text.split("\n").length > 4;
  return (
    <blockquote className="border-l border-ghost pl-3 text-sm leading-5 text-muted">
      <div className={cx(long && !whole && "max-h-15 overflow-hidden")}>
        <Markdown text={text} />
      </div>
      {long ? (
        <button type="button" onClick={() => setWhole((w) => !w)} className="mt-0.5 text-xs text-faint select-none hover:text-fg pointer-coarse:min-h-10">
          {whole ? "Show less" : "Show all"}
        </button>
      ) : null}
    </blockquote>
  );
}

// --- tool calls -------------------------------------------------------------------------

const OUTPUT = "overflow-auto rounded-md border border-line bg-surface px-3.5 py-2.5 font-mono text-xs leading-[1.6]";

function ToolCall({ it, running }: { it: ItemOf<"tool">; running: boolean }) {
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
          <Stop className={OPEN} />
        ) : (
          <span className="ml-[7px] w-[7px] border-t border-faint" />
        )}
      </Mark>
      <button
        type="button"
        onClick={() => setOpen(!(open || (output && toggled !== false)))}
        aria-expanded={open || !!(output && toggled !== false)}
        className="group/tool flex h-7 w-full items-center gap-2 text-left text-[13px] text-muted transition-colors hover:text-fg pointer-coarse:h-10"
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

function ToolDetails({ it, own, command, running }: { it: ItemOf<"tool">; own: boolean; command: boolean; running: boolean }) {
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

// --- where and by whom the chat goes on ---------------------------------------------------

/** The chat went on somewhere else. */
function Moved({ it }: { it: ItemOf<"moved"> }) {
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

/** A quiet line of its own: from here on somebody or somewhere else. */
function Took({ icon, children }: { icon: ReactNode; children: ReactNode }) {
  return (
    <div className="text-sm leading-6 text-muted">
      <Mark>
        <span className="bg-bg py-1 text-muted">{icon}</span>
      </Mark>
      {children}
    </div>
  );
}

/** The same, for a new agent session that was briefed for it. */
function Switched({ icon, context, children }: { icon: ReactNode; context: string; children: ReactNode }) {
  const [open, setOpen] = useState(false);
  if (!context) return <Took icon={icon}>{children}</Took>;
  return (
    <>
      <Took icon={icon}>
        <button
          type="button"
          aria-expanded={open}
          onClick={() => setOpen((o) => !o)}
          title="What the agent was told"
          className="flex items-center gap-2 text-left transition-colors hover:text-fg"
        >
          <span>{children}</span>
          <IconChevron size={11} className={cx("text-ghost transition-transform duration-150", open && "rotate-90")} />
        </button>
      </Took>
      {open ? <pre className={cx(OUTPUT, "mt-1 wrap-anywhere whitespace-pre-wrap text-muted")}>{context}</pre> : null}
    </>
  );
}

// --- approvals --------------------------------------------------------------------------

/** The line stops here until the user decides. Used for agent requests and for session-level gates. */
export function Gate({ label, title, children, actions }: { label: string; title: string; children?: ReactNode; actions: ReactNode }) {
  return (
    <div role="group" aria-label={label}>
      <Mark>
        <Stop className="bg-warn" />
      </Mark>
      <p className="text-sm leading-6 text-warn">{label}</p>
      <p className="text-pretty text-fg">{title}</p>
      {children}
      <div className="mt-3 flex flex-wrap items-center gap-2">{actions}</div>
    </div>
  );
}

/** The agent writes these labels, and they can be long: wrap them. */
const ANSWER = "h-auto! min-h-8 max-w-full py-1 text-left whitespace-normal! pointer-coarse:min-h-10";

function Approval({ blockId, it }: { blockId: BlockId; it: ItemOf<"approval"> }) {
  const [busy, setBusy] = useState<string | null>(null);
  const p = it.payload;
  const act = async (key: string, run: () => Promise<unknown>) => {
    setBusy(key);
    await run().catch(() => {});
    setBusy(null);
  };

  const answered = it.resolution?.choice;
  if (answered) {
    const option = p.options.find((o) => o.id === answered);
    const kind = option?.kind ?? (answered === "reject" ? "reject_once" : "allow_once");
    const rejected = kind.startsWith("reject");
    return (
      <div className="flex items-baseline gap-4 text-sm leading-6">
        <Mark>
          <span className="ml-[7px] w-[7px] border-t border-faint" />
        </Mark>
        <span className="min-w-0 truncate font-mono text-[13px] text-muted" title={p.title}>
          {p.title}
        </span>
        <span className={cx("ml-auto shrink-0 text-xs", rejected ? "text-err" : "text-faint")}>{OUTCOME[kind]}</span>
      </div>
    );
  }

  const allow = ORDER.flatMap((k) => p.options.filter((o) => o.kind === k));
  const reject = p.options.filter((o) => o.kind.startsWith("reject"));
  const approve = (choice: string | null) => act(choice ?? "allow", () => blockAction(blockId, { action: "approve", request_id: p.request_id, choice }));
  return (
    <Gate
      label="Needs you"
      title="The agent asks before it does this:"
      actions={
        <>
          {allow.length ? (
            allow.map((o, i) => (
              <Button key={o.id} className={ANSWER} variant={i ? "secondary" : "primary"} busy={busy === o.id} onClick={() => approve(o.id)}>
                {o.name}
              </Button>
            ))
          ) : (
            <Button variant="primary" busy={busy === "allow"} onClick={() => approve(null)}>
              Allow
            </Button>
          )}
          {reject.length ? (
            reject.map((o) => (
              <Button key={o.id} variant="ghost" busy={busy === o.id} onClick={() => approve(o.id)}>
                {o.name}
              </Button>
            ))
          ) : (
            <Button variant="ghost" busy={busy === "reject"} onClick={() => act("reject", () => blockAction(blockId, { action: "reject", request_id: p.request_id }))}>
              Reject
            </Button>
          )}
        </>
      }
    >
      <pre className={cx(OUTPUT, "mt-2 max-h-60 wrap-anywhere whitespace-pre-wrap text-fg")}>{p.title}</pre>
    </Gate>
  );
}

/** Allowing once is the main button: it decides the least. */
const ORDER: ApprovalKind[] = ["allow_once", "allow_always"];
const OUTCOME: Record<ApprovalKind, string> = {
  allow_once: "Allowed",
  allow_always: "Always allowed",
  reject_once: "Rejected",
  reject_always: "Always rejected",
};
