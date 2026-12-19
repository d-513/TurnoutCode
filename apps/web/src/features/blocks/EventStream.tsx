// The conversation, drawn as one track (`.track` in index.css): prompts are stops, agent text runs alongside,
// tool calls are ticks, approvals hold the line. OWNER: W5 (Team B — session workspace).
import { memo, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, type ReactNode } from "react";
import type { ApprovalKind, BlockId, HarnessKind, ProjectId, Round, SessionEventId, StepKind, Task } from "../../bindings";
import { stepName, type Outcome } from "../../lib/steps";
import { blockAction } from "../../store/app";
import { harnessLabel, relativeTime } from "../../lib/format";
import { splitInlineCode, splitMessage, type ItemOf, type TimelineItem } from "../../lib/timeline";
import { foldable } from "../../lib/tools";
import { CHEVRON, Elapsed, ToolCall, ToolGroup } from "./ToolCall";
import { AgentLogo } from "../../components/AgentLogo";
import { Button, cx } from "../../components/ui";
import { Question } from "./Question";
import { IconBranch, IconCamera, IconChevron, IconFile, IconRefresh, IconServer, IconSwap } from "../../components/icons";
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
import { MediaFiles } from "./Media";
import { Subagent } from "./Subagent";
import { AgentMessage } from "./AgentMessage";
import { SendNow } from "./SendNow";
import { PlanLine } from "./Plan";
import { StepResult } from "./StepResult";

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
  canSteer,
  pins,
  revising,
  onRevise,
  tail,
  task,
  outcomes,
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
  /** The running agent takes a waiting message into its turn (Send now). */
  canSteer: boolean;
  /** Nothing can be said here any more. */
  pins: SessionEventId[];
  /** The message being edited or deleted. */
  revising: Revising | null;
  onRevise: (r: Revising | null) => void;
  /** Rendered after the last item (session-level gates). */
  tail?: ReactNode;
  /** The chat is a task: its messages start rounds. */
  task?: Task | null;
  /** What its steps came to, each shown after the last item of its turn. */
  outcomes?: Outcome[];
}) {
  const view = useRef<HTMLDivElement>(null);
  const list = useRef<HTMLOListElement>(null);
  const stick = useRef(true);
  const [detached, setDetached] = useState(false);

  /** To the end of the conversation. Only this list scrolls: `scrollIntoView` would move the page with it, and on a
   *  phone with its keyboard up that is the whole screen jumping. */
  const toBottom = (smooth = false) => {
    const el = view.current;
    if (!el) return;
    if (smooth && el.scrollTo) el.scrollTo({ top: el.scrollHeight, behavior: "smooth" });
    else el.scrollTop = el.scrollHeight;
  };
  const changed = useRef(0);
  useEffect(() => {
    changed.current = Date.now();
    if (stick.current) toBottom();
  }, [items, running, thought]);

  // A growing composer or a smaller window must not push the last thing said (or asked) out of sight. Text is drawn
  // a little after it came (`Markdown`), so it counts for a moment; a tool call you open does not scroll.
  useEffect(() => {
    if (!view.current || typeof ResizeObserver === "undefined") return;
    const ro = new ResizeObserver((sizes) => {
      const ours = sizes.some((s) => s.target === view.current) || Date.now() - changed.current < 2000;
      if (stick.current && ours) toBottom();
    });
    ro.observe(view.current);
    ro.observe(view.current.firstElementChild!);
    return () => ro.disconnect();
  }, []);

  const toEnd = () => {
    stick.current = true;
    setDetached(false);
    toBottom(true);
  };

  const rows = useMemo(() => layout(items, blockId), [items, blockId]);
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

  // The turn runs and the last thing is a call that runs: it carries the open end of the track, "Working" would say it twice.
  const last = items.at(-1);
  const ending = running && !tail && !thought && waiting === 0 && last?.kind === "tool" && (last.payload.status === "pending" || last.payload.status === "in_progress") ? last.id : null;

  const cutAt = revising ? items.findIndex((i) => i.id === revising.id) : -1;
  const now = items.length - waiting;
  const units = useMemo(() => fold(rows), [rows]);
  const results = new Map(outcomes?.map((o) => [o.after, o]));
  // Each line with the first item it shows; a step's result follows the last item of its turn.
  const lines = units.flatMap(({ i, r, group }) => {
    const line = group ? (
      <li key={r.it.id} data-id={r.it.id} data-step={r.step ?? undefined} className={r.gap}>
        <ToolGroup items={group} />
      </li>
    ) : (
    <Row
      key={r.it.id}
      projectId={projectId}
      blockId={blockId}
      {...r}
      round={task ? roundOf(task, r.it.id) : undefined}
      limit={task?.limit ?? 0}
      running={running && r.it.kind === "tool"}
      ending={ending === r.it.id}
      since={ending === r.it.id ? since : undefined}
      pin={pinOf.get(r.it.id)}
      waitingFor={i >= now ? waitingFor : undefined}
      canSteer={i >= now && canSteer}
      revise={i === cutAt ? revising!.mode : undefined}
      more={i === cutAt && i < items.length - 1}
      working={i === cutAt && working}
      onRevise={onRevise}
      onDone={finish}
    />
    );
    const o = results.get(items[i + (group ? group.length - 1 : 0)]?.id);
    if (!o) return [{ i, line }];
    const result = (
      <li key={`result:${o.message}`} className="[--gap:1.25rem]">
        <StepResult projectId={projectId} blockId={blockId} outcome={o} />
      </li>
    );
    return [{ i, line }, { i, line: result }];
  });
  // Where the messages for after this turn begin.
  const later = lines.findIndex((l) => l.i >= now);
  const at = later < 0 ? lines.length : later;
  // One list, so that a message that has waited stays the same element when its turn comes.
  const ends = [
    tail ? (
      <li key="tail" className="[--gap:1.25rem]">
        {tail}
      </li>
    ) : null,
    running && !ending ? (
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
            <div className="flex flex-col items-center gap-1 pt-[12vh] text-center">
              <p className="text-fg">No messages yet</p>
              <p className="text-sm text-muted">Write the first one below.</p>
            </div>
          ) : (
            <ol ref={list} className="track">
              {[...lines.slice(0, at).map((l) => l.line), ...ends, ...lines.slice(at).map((l) => l.line)]}
            </ol>
          )}
        </div>
      </div>
      <SelectionQuote within={list} onQuote={onQuote} />
      {detached ? (
        // The conversation fades out under it, so the button never sits on top of words.
        <div className="pointer-events-none absolute inset-x-0 bottom-0 flex justify-center bg-linear-to-t from-bg from-55% to-transparent pt-12 pb-3">
          <Button size="sm" onClick={toEnd} className="pointer-events-auto bg-overlay! shadow-pop outline-none! hover:text-fg">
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
  /** The agent says this on its way: it goes on with tool calls afterwards, so it is not the answer. */
  aside: boolean;
  /** A tool call that was followed by more work in its turn. */
  wentOn: boolean;
};

/** Whether an item is the agent working, as opposed to saying something or noting something about it. Writing to
 *  another chat is work too; what another chat wrote to this one is a message to the agent, like the user's. */
const works = (it: TimelineItem, self: BlockId) => (it.kind === "tool" && !isNote(it)) || it.kind === "subagent" || sentBy(it, self);
const sentBy = (it: TimelineItem, self: BlockId) => it.kind === "agent_message" && it.payload.from === self && it.payload.kind !== "notice";
/** Drawn as one quiet line, like a tool call: what this chat wrote to others, and reports, which are closed. */
const lineLike = (it: TimelineItem, self: BlockId) => sentBy(it, self) || (it.kind === "agent_message" && it.payload.kind === "report");
const isNote = (it: ItemOf<"tool">) => typeof (it.payload.raw as { turnout?: unknown } | null)?.turnout === "string";

function layout(items: TimelineItem[], self: BlockId): Placed[] {
  let who: HarnessKind | null = null;
  let fresh = true;
  let step: StepKind | null = null;
  // From the end: does the agent work further on in this turn? (A message you wrote ends the turn above it.)
  const more: boolean[] = [];
  for (let i = items.length - 1, later = false; i >= 0; i--) {
    const it = items[i];
    const incoming = it.kind === "agent_message" && !sentBy(it, self);
    if (it.kind === "user" || incoming) later = false;
    more[i] = later;
    if (works(it, self)) later = true;
  }
  return items.map((it, i) => {
    if (it.kind === "user") step = it.payload.step ?? null;
    const placed: Placed = { it, gap: gap(it, items[i - 1], self), logo: false, named: false, step, aside: it.kind === "agent" && more[i], wentOn: it.kind === "tool" && more[i] };
    if (it.kind === "user" || (it.kind === "agent_message" && !sentBy(it, self))) fresh = true;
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

/** Runs of finished tool calls fold into one line (`lib/tools.ts::foldable`), within one step. */
function fold(rows: Placed[]): { i: number; r: Placed; group?: ItemOf<"tool">[] }[] {
  const out: { i: number; r: Placed; group?: ItemOf<"tool">[] }[] = [];
  for (let i = 0; i < rows.length; ) {
    let j = i;
    while (j < rows.length && foldable(rows[j].it) && rows[j].step === rows[i].step) j++;
    if (j - i >= 2) {
      out.push({ i, r: rows[i], group: rows.slice(i, j).map((r) => r.it as ItemOf<"tool">) });
      i = j;
    } else out.push({ i, r: rows[i++] });
  }
  return out;
}

/** Space above an item: a new prompt starts a new section, consecutive tool calls form one list. */
function gap(it: TimelineItem, prev: TimelineItem | undefined, self: BlockId): string {
  if (!prev) return "[--gap:0px]";
  if (it.kind === "user") return "[--gap:2.5rem]";
  if (it.kind === "tool" && prev.kind === "tool") return "[--gap:0px]";
  // Lines in a row are one list: reports that came in together, messages written one after the other.
  const line = lineLike(it, self);
  const after = lineLike(prev, self);
  if ((line || it.kind === "tool") && (after || prev.kind === "tool")) return "[--gap:0px]";
  if (line || after) return "[--gap:0.75rem]";
  if (it.kind === "subagent" && prev.kind === "subagent") return "[--gap:0px]";
  if (it.kind === "plan" || prev.kind === "plan") return "[--gap:0.5rem]";
  if (it.kind === "tool" || prev.kind === "tool" || it.kind === "subagent" || prev.kind === "subagent" || it.kind === "check") return "[--gap:0.75rem]";
  return "[--gap:1.25rem]";
}

type RowProps = Placed & {
  projectId: ProjectId;
  /** The round of a task this message starts. */
  round: Round | undefined;
  limit: number;
  blockId: BlockId;
  running: boolean;
  /** This is the last thing in the chat and it runs: it says how long the turn has taken, and the track ends here. */
  ending: boolean;
  /** When the turn began, said while it ends here. */
  since: number | undefined;
  /** The pinned event in this message. */
  pin: SessionEventId | undefined;
  /** No agent has got it yet: what to say about that. */
  waitingFor: string | undefined;
  canSteer: boolean;
  revise: Revising["mode"] | undefined;
  onRevise: (r: Revising | null) => void;
  onDone: () => void;
} & Omit<Cut, "waits">;

/** Memoised: while text streams in, only its own row is drawn again. */
const Row = memo(function Row({ projectId, blockId, it, gap, logo, named, step, aside, wentOn, running, ending, since, pin, waitingFor, canSteer, revise, more, working, onRevise, onDone, round, limit }: RowProps) {
  const [hover, setHover] = useState(false);
  const message = it.kind === "user" || it.kind === "agent";
  const cut = { more, working, waits: !!waitingFor };
  if (!message) {
    return (
      <li data-id={it.id} data-step={step ?? undefined} className={gap}>
        <Item projectId={projectId} blockId={blockId} it={it} running={running} wentOn={wentOn} ending={ending} since={since} />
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
          <Markdown text={it.payload.text} className={aside ? "text-muted transition-colors" : "transition-colors"} />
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
            <p className="mt-1.5 flex flex-wrap items-center gap-x-3 text-[13px] leading-5 text-muted">
              {waitingFor}
              {canSteer ? <SendNow blockId={blockId} eventId={it.id} /> : null}
            </p>
          ) : null}
        </>
      )}
      {revise ? null : <MessageActions blockId={blockId} it={it} pin={pin} hover={hover} onRevise={onRevise} />}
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
    <div className="msg-sent relative rounded-2xl bg-raised px-3.5 py-2.5">
      <Mark className="-left-8">
        <Stop className={waits ? OPEN : "bg-fg"} />
      </Mark>
      <span className="sr-only">{turnout ? "Turnout: " : "You: "}</span>
      <time className="float-right ml-4 text-xs leading-6 text-faint select-none">{relativeTime(it.at)}</time>
      {it.payload.step ? <StepText step={it.payload.step} brief={it.brief} text={it.payload.text} bare={bare} /> : <MessageText text={it.payload.text} />}
      {files.length ? <Chips projectId={projectId} paths={files} onOpen={(p) => openArtifact(blockId, p)} className={it.payload.text ? "mt-2" : "pt-0.5"} /> : null}
    </div>
  );
}

function Item({
  projectId,
  blockId,
  it,
  running,
  wentOn,
  ending,
  since,
}: {
  projectId: ProjectId;
  blockId: BlockId;
  it: Exclude<TimelineItem, { kind: "user" | "agent" }>;
  running: boolean;
  wentOn: boolean;
  ending: boolean;
  since: number | undefined;
}) {
  switch (it.kind) {
    case "check":
      return <CheckRun blockId={blockId} it={it} />;
    case "tool":
      return <ToolCall it={it} running={running} wentOn={wentOn} ending={ending} since={since} />;
    case "subagent":
      return <Subagent blockId={blockId} it={it} />;
    case "plan":
      return <PlanLine it={it} />;
    case "handoff":
      return <Took icon={<IconSwap size={13} />}>{harnessLabel(it.payload.to)} took over</Took>;
    case "moved":
      return <Moved it={it} />;
    case "cleared":
      return <Took icon={<IconRefresh size={13} />}>Cleared. The agent starts over, and doesn’t see what is above</Took>;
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
    case "agent_message":
      return <AgentMessage projectId={projectId} blockId={blockId} it={it} />;
    case "media":
      return (
        <Took icon={<IconCamera size={13} />}>
          <MediaFiles projectId={projectId} blockId={blockId} files={it.files} />
        </Took>
      );
  }
}

/** A message that starts a step: the step and what it compares with, the user's own words, and what the agent was told, closed. */
function StepText({ step, brief, text, bare }: { step: StepKind; brief: ItemOf<"user">["brief"]; text: string; bare?: boolean }) {
  const [open, setOpen] = useState(false);
  const input = brief?.input;
  const problems = input?.problems?.length ?? 0;
  const fact = problems ? (problems === 1 ? "1 problem" : `${problems} problems`) : input?.base ? `since ${input.base}` : null;
  return (
    <>
      {bare ? null : (
        <p className="text-xs leading-6 text-muted">
          <span className="font-medium text-fg">{stepName(step, input)}</span>
          {fact ? `, ${fact}` : null}
        </p>
      )}
      {text ? <MessageText text={text} /> : null}
      {brief ? (
        <>
          <Button variant="ghost" size="xs" className="-ml-2 text-faint" aria-expanded={open} onClick={() => setOpen(!open)}>
            {open ? "Hide what the agent was told" : "What the agent was told"}
          </Button>
          {open ? <p className="mb-1 text-[13px] leading-5 wrap-anywhere whitespace-pre-wrap text-muted">{brief.brief}</p> : null}
        </>
      ) : null}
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

/** The open end of the track, and how long this turn has taken. What the agent thinks is a press away, like a tool call. */
function Working({ since, thought }: { since: number | undefined; thought: string }) {
  const [open, setOpen] = useState(false);
  const word = <span className="shimmer">{thought ? "Thinking" : "Working"}</span>;
  // Hidden from the live region, which would read every second aloud.
  const time = since ? (
    <span aria-hidden className="text-faint tabular-nums">
      <Elapsed since={since} />
    </span>
  ) : null;
  return (
    <div className="pb-4 text-sm leading-6 text-muted">
      <span aria-hidden className="track-end" />
      {thought ? (
        <button type="button" aria-expanded={open} onClick={() => setOpen(!open)} className="group/tool inline-flex items-center gap-2 hover:text-fg">
          {word}
          {time}
          <IconChevron size={11} className={cx(CHEVRON, open && "rotate-90")} />
        </button>
      ) : (
        <span className="inline-flex items-center gap-2">
          {word}
          {time}
        </span>
      )}
      {thought && open ? <Tail className="mt-1 max-h-24 text-faint">{thought}</Tail> : null}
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
export function Quoted({ text }: { text: string }) {
  const [whole, setWhole] = useState(false);
  const long = text.length > 320 || text.split("\n").length > 4;
  return (
    <blockquote className="border-l border-ghost pl-3 text-sm leading-5 text-muted">
      <div className={cx(long && !whole && "max-h-15 overflow-hidden")}>
        <Markdown text={text} />
      </div>
      {long ? (
        <button type="button" onClick={() => setWhole((w) => !w)} className="mt-0.5 text-xs text-faint select-none hover:text-fg pointer-coarse:min-h-11">
          {whole ? "Show less" : "Show all"}
        </button>
      ) : null}
    </blockquote>
  );
}

// --- tool calls: ToolCall.tsx ----------------------------------------------------------

const OUTPUT = "overflow-auto rounded-xl border border-line bg-surface px-3.5 py-2.5 font-mono text-xs leading-[1.6]";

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
const ANSWER = "h-auto! min-h-8 max-w-full py-1 text-left whitespace-normal! pointer-coarse:min-h-11";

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
