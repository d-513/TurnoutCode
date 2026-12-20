// Words between chats on the track: a chat wrote to another (`message`), a chat it started reports back (`report`), or
// Turnout says something about them (`notice`). It is recorded in both chats and is never drawn like what the user typed.
// - What this chat wrote to another is its agent's doing: one quiet closed line, like a tool call ("Wrote to …").
// - A report is one closed line too ("… reported back" and its first line); it is where a finished one-shot subagent is
//   opened from, since it is not listed anywhere else any more.
// - A message another chat wrote to this one is read by its agent like the user's: it is shown, quietly, with who wrote it.
import { useState, type ReactNode } from "react";
import type { BlockId, ProjectId } from "../../bindings";
import { href } from "../../lib/router";
import type { ItemOf } from "../../lib/timeline";
import { useChat } from "../../store/chats";
import { cx } from "../../components/ui";
import { AgentLogo } from "../../components/AgentLogo";
import { StatusMark } from "../../components/status";
import { Markdown } from "./Markdown";
import { CHEVRON, DASH, LINE, Tick } from "./ToolCall";
import { IconChevron } from "../../components/icons";

/** The first line of a text, without the marks of Markdown, for a closed line. */
export function preview(text: string): string {
  const first = text.split("\n").find((l) => l.trim()) ?? "";
  return first.replace(/^[#>*\-\s]+/, "").replace(/[*_`]/g, "").trim();
}

export function AgentMessage({ projectId, blockId, it }: { projectId: ProjectId; blockId: BlockId; it: ItemOf<"agent_message"> }) {
  const p = it.payload;
  // No chat writes to itself: from = to is a dashboard's message (hub `dashboards/host.rs`), named by `from_title`.
  const dashboard = p.from === p.to;
  const sent = p.from === blockId && !dashboard;
  const other = sent ? p.to : p.from;
  const known = useChat(projectId, other);
  const chat = dashboard ? undefined : known;
  const name = chat?.title || (sent ? p.to_title : p.from_title) || (dashboard ? "a dashboard" : "another chat");
  const [toggled, setOpen] = useState<boolean | null>(null);

  if (p.kind === "notice") {
    return (
      <>
        <Tick>{DASH}</Tick>
        <p className="text-[13px] leading-6 text-muted">
          <span className="sr-only">Turnout: </span>
          {p.text}
        </p>
      </>
    );
  }

  const who: ReactNode = dashboard ? (
    <span className="text-fg">{name}</span>
  ) : (
    <a
      href={href({ name: "block", blockId: other, tab: "session" })}
      onClick={(e) => e.stopPropagation()}
      className="text-fg underline decoration-ghost underline-offset-2 hover:decoration-fg"
    >
      {name}
    </a>
  );
  const quiet = p.steered ? <span className="text-faint">, into the turn that was running</span> : null;
  const data = { "data-testid": "agent-message", "data-kind": p.kind, "data-direction": sent ? "sent" : "received" };
  // The other chat's agent, in ink: the track is not a row of brand colours.
  const logo = chat ? <AgentLogo agent={chat.harness} size={13} mono className="text-muted" /> : null;

  // Someone else's words to this chat's agent: shown, unless long.
  if (!sent && p.kind === "message") {
    const long = p.text.length > 320 || p.text.split("\n").length > 6;
    const open = toggled ?? !long;
    return (
      <div {...data}>
        <Tick>{logo ? <span className="bg-bg py-1">{logo}</span> : DASH}</Tick>
        <div className="flex min-h-7 min-w-0 items-center gap-2 text-[13px] text-muted">
          <span className="min-w-0 truncate">
            From {who}
            {quiet}
          </span>
          {long ? (
            <button type="button" onClick={() => setOpen(!open)} aria-expanded={open} aria-label={open ? "Hide the text" : "Show the text"} className="flex h-7 items-center text-faint hover:text-fg">
              <IconChevron size={11} className={cx("shrink-0 transition-transform duration-150", open && "rotate-90")} />
            </button>
          ) : null}
        </div>
        {open ? (
          <div className="text-muted [&_p]:text-muted">
            <Markdown text={p.text} />
          </div>
        ) : (
          <p className="truncate text-[13px] text-faint">{preview(p.text)}</p>
        )}
      </div>
    );
  }

  // A line: what this chat wrote, or a report. Closed until pressed.
  const open = toggled ?? false;
  const words = sent ? (p.kind === "report" ? <>Reported to {who}</> : <>Wrote to {who}</>) : <>{who} reported back</>;
  return (
    <div {...data}>
      <Tick>{sent || !logo ? DASH : <span className="bg-bg py-1">{logo}</span>}</Tick>
      {/* The name opens the other chat; the rest of the line opens the text. */}
      <div className={cx(LINE, "cursor-pointer")} onClick={() => setOpen(!open)}>
        <span className="shrink-0">
          {words}
          {quiet}
        </span>
        <button type="button" onClick={(e) => { e.stopPropagation(); setOpen(!open); }} aria-expanded={open} aria-label={open ? "Hide the text" : "Show the text"} className="flex h-full min-w-0 flex-1 items-center gap-2 text-left">
          {open ? null : <span className="min-w-0 truncate text-faint">{preview(p.text)}</span>}
          <IconChevron size={11} className={cx(CHEVRON, open && "rotate-90")} />
          {!sent && chat?.status === "failed" ? (
            <span className="ml-auto flex shrink-0 items-center gap-1.5 pl-2 text-xs text-err">
              <StatusMark status="failed" label={false} />
              Failed
            </span>
          ) : null}
        </button>
      </div>
      {open ? (
        <div className="mt-0.5 mb-2 min-w-0 text-[13px] text-muted [&_.prose-chat]:text-[13px] [&_p]:text-muted">
          <Markdown text={p.text} />
        </div>
      ) : null}
    </div>
  );
}
