// A subagent of the agent's own (Claude's Agent tool, Codex's spawned threads) on the chat's track: one quiet line like a
// tool call, closed until pressed. Opened, it has a track of its own with what it said and did. It can be stopped, not
// written to: only its agent can talk to it.
import { memo, useEffect, useMemo, useState, type ReactNode } from "react";
import type { BlockId, HarnessKind, SubagentState } from "../../bindings";
import { AgentLogo } from "../../components/AgentLogo";
import { EndMark } from "../../components/status";
import { IconAttention, IconChevron, IconClock } from "../../components/icons";
import { Button, cx, Spinner } from "../../components/ui";
import { describeTool, foldable } from "../../lib/tools";
import type { ItemOf, SubItem } from "../../lib/timeline";
import { blockAction } from "../../store/app";
import { Quoted } from "./EventStream";
import { Markdown } from "./Markdown";
import { PlanLine } from "./Plan";
import { CHEVRON, DASH, LINE, Tick, ToolCall, ToolGroup } from "./ToolCall";

type Payload = ItemOf<"subagent">["payload"];

/** Why it went idle, when that is worth saying. */
const STOPPED: Record<string, string> = {
  cancelled: "Stopped",
  max_tokens: "Ran out of room",
  max_turn_requests: "Hit its limit",
  refusal: "Refused",
};

const working = (state: SubagentState) => state === "running" || state === "requires_action";

/** What the mark and the word on the right say, by state. Amber: waits for you. Red: failed. */
function look(p: Payload): { mark: ReactNode; word: string | null; tone: string } {
  switch (p.state) {
    case "running":
      return {
        mark: (
          <span className="bg-bg py-1 text-fg">
            <Spinner size={11} />
          </span>
        ),
        word: null,
        tone: "",
      };
    case "requires_action":
      return {
        mark: (
          <span className="bg-bg py-1 text-warn">
            <IconAttention size={14} />
          </span>
        ),
        word: "Needs you",
        tone: "text-warn",
      };
    case "unknown":
      return {
        mark: (
          <span className="bg-bg py-1 text-faint">
            <IconClock size={13} />
          </span>
        ),
        word: "State unknown",
        tone: "text-faint",
      };
    case "idle":
      if (p.stop_reason === "error")
        return {
          mark: (
            <span className="bg-bg py-1 text-err">
              <EndMark kind="cross" />
            </span>
          ),
          word: "Failed",
          tone: "text-err",
        };
      // Done or cut short: the track's own tick, like a finished tool call; the word says why it was cut short.
      return { mark: DASH, word: STOPPED[p.stop_reason ?? ""] ?? null, tone: "text-faint" };
  }
}

export function Subagent({ blockId, it }: { blockId: BlockId; it: ItemOf<"subagent"> }) {
  const p = it.payload;
  const [open, setOpen] = useState(false);
  const [stopping, setStopping] = useState(false);
  const active = working(p.state);
  // Asked to stop: until it has.
  useEffect(() => {
    if (!active) setStopping(false);
  }, [active]);
  const { mark, word, tone } = look(p);
  const title = p.title || p.description || "Subagent";
  const doing = active && !open ? latest(it.inner) : null;

  return (
    <>
      <Tick>{mark}</Tick>
      <div className="flex items-center gap-2">
        <button type="button" onClick={() => setOpen(!open)} aria-expanded={open} title={p.description || undefined} className={LINE}>
          <AgentLogo agent={p.harness} size={13} mono className="shrink-0 text-muted" />
          <span className={cx("min-w-0 truncate text-fg/85", p.state === "running" && "shimmer")}>{title}</span>
          {p.title && p.description ? <span className="hidden min-w-0 shrink-[2] truncate text-xs text-faint sm:block">{p.description}</span> : null}
          {doing ? <span className="hidden min-w-0 shrink truncate text-xs text-faint sm:block">{doing}</span> : null}
          <IconChevron size={11} className={cx(CHEVRON, open && "rotate-90")} />
          {word ? <span className={cx("ml-auto shrink-0 pl-2 text-xs", tone)}>{word}</span> : <span className="sr-only">{active ? "Working" : "Done"}</span>}
        </button>
        {p.can_cancel && active ? (
          <Button
            size="xs"
            variant="secondary"
            busy={stopping}
            aria-label={`Stop ${title}`}
            onClick={() => {
              setStopping(true);
              blockAction(blockId, { action: "stop_subagent", session_id: p.session_id }).catch(() => setStopping(false));
            }}
          >
            Stop
          </Button>
        ) : null}
      </div>
      {open ? <Inside blockId={blockId} it={it} /> : null}
    </>
  );
}

/** What it is doing now, in a few words. */
function latest(inner: SubItem[]): string | null {
  const t = inner.findLast((i): i is ItemOf<"tool"> => i.kind === "tool" && (i.payload.status === "pending" || i.payload.status === "in_progress"));
  if (!t) return null;
  const line = describeTool(t, true);
  return [line.verb, line.target].filter(Boolean).join(" ") || null;
}

type Unit = { it: SubItem; group?: ItemOf<"tool">[] };

/** Runs of finished tool calls are one line, as on the chat's own track. */
function fold(inner: SubItem[]): Unit[] {
  const out: Unit[] = [];
  for (let i = 0; i < inner.length; ) {
    let j = i;
    while (j < inner.length && foldable(inner[j])) j++;
    if (j - i >= 2) {
      out.push({ it: inner[i], group: inner.slice(i, j) as ItemOf<"tool">[] });
      i = j;
    } else out.push({ it: inner[i++] });
  }
  return out;
}

/** The subagent's own track, with what it was told above and what it came back with below. */
const Inside = memo(function Inside({ blockId, it }: { blockId: BlockId; it: ItemOf<"subagent"> }) {
  const p = it.payload;
  const active = working(p.state);
  const units = useMemo(() => fold(it.inner), [it.inner]);
  // Its last words, unless they are what the track ended with already.
  const said = it.inner.findLast((i) => i.kind === "agent")?.payload;
  const result = p.result?.trim();
  const closing = result && !(said?.type === "agent_msg" && said.text.trim() === result) ? result : null;
  const empty = !units.length && !closing && !p.error;

  return (
    // Smaller and quieter than the chat's own track: this is the work of a helper, its result is what counts.
    <div className="mt-0.5 mb-2 min-w-0 text-[13px] leading-[1.375rem] text-muted">
      {p.prompt ? <Quoted text={p.prompt} /> : null}
      {empty ? (
        <p className="text-[13px] leading-6 text-faint">{active ? "Just started" : "It left nothing to show"}</p>
      ) : (
        <ol className="track mt-1">
          {units.map(({ it: item, group }, i) => (
            <li key={item.id} className={gap(item, units[i - 1]?.it)}>
              {group ? <ToolGroup items={group} /> : <Part blockId={blockId} it={item} first={i === 0} active={active} />}
            </li>
          ))}
          {closing ? (
            <li className="text-fg [--gap:0.75rem]">
              <Said harness={p.harness} text={closing} logo={!units.length} />
            </li>
          ) : null}
          {p.error ? (
            <li className="[--gap:0.75rem]">
              <p className="text-[13px] leading-6 text-err">{p.error}</p>
            </li>
          ) : null}
        </ol>
      )}
    </div>
  );
});

function gap(it: SubItem, prev: SubItem | undefined): string {
  if (!prev) return "[--gap:0px]";
  if (it.kind === "tool" && prev.kind === "tool") return "[--gap:0px]";
  if (it.kind === "subagent" && prev.kind === "subagent") return "[--gap:0px]";
  return "[--gap:0.75rem]";
}

function Part({ blockId, it, first, active }: { blockId: BlockId; it: SubItem; first: boolean; active: boolean }) {
  switch (it.kind) {
    case "tool":
      return <ToolCall it={it} running={active} />;
    case "subagent":
      return <Subagent blockId={blockId} it={it} />;
    case "plan":
      return <PlanLine it={it} inside />;
    case "agent":
      return <Said harness={it.payload.harness} text={it.payload.text} logo={first} />;
  }
}

function Said({ harness, text, logo }: { harness: HarnessKind; text: string; logo: boolean }) {
  return (
    <>
      {logo ? (
        <span aria-hidden className="track-mark">
          <span className="bg-bg py-1">
            <AgentLogo agent={harness} size={12} mono className="text-faint" />
          </span>
        </span>
      ) : null}
      <Markdown text={text} />
    </>
  );
}
