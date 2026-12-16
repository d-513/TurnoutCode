// Words between chats on the track: a chat wrote to another (`message`), a chat it started reports back (`report`), or
// Turnout says something about them (`notice`). It is recorded in both chats; here it says which one wrote it and is never
// drawn like what the user typed. Reports and long messages are one line until pressed.
import { useState, type ReactNode } from "react";
import type { BlockId, ProjectId } from "../../bindings";
import { href } from "../../lib/router";
import type { ItemOf } from "../../lib/timeline";
import { useChat } from "../../store/chats";
import { cx } from "../../components/ui";
import { AgentLogo } from "../../components/AgentLogo";
import { Markdown } from "./Markdown";
import { CHEVRON, DASH, LINE, Tick } from "./ToolCall";
import { IconChevron } from "../../components/icons";

const WORDS = {
  received: { message: "From", report: "Report from", notice: "" },
  sent: { message: "To", report: "Reported to", notice: "" },
} as const;

/** The first line of a text, without the marks of Markdown, for a closed line. */
export function preview(text: string): string {
  const first = text.split("\n").find((l) => l.trim()) ?? "";
  return first.replace(/^[#>*\-\s]+/, "").replace(/[*_`]/g, "").trim();
}

export function AgentMessage({ projectId, blockId, it }: { projectId: ProjectId; blockId: BlockId; it: ItemOf<"agent_message"> }) {
  const p = it.payload;
  const sent = p.from === blockId;
  const other = sent ? p.to : p.from;
  const chat = useChat(projectId, other);
  const name = chat?.title || (sent ? p.to_title : p.from_title) || "another chat";
  const [toggled, setOpen] = useState<boolean | null>(null);
  // Something to read is shown; a long one is a line, and reports are always.
  const long = p.kind === "report" || p.text.length > 320 || p.text.split("\n").length > 6;
  const open = toggled ?? !long;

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

  const who: ReactNode = (
    <a href={href({ name: "block", blockId: other, tab: "session" })} className="text-fg underline underline-offset-2">
      {name}
    </a>
  );
  const quiet = p.steered ? <span className="text-faint">, into the turn that was running</span> : null;
  const label = WORDS[sent ? "sent" : "received"][p.kind];

  return (
    <div data-testid="agent-message" data-kind={p.kind} data-direction={sent ? "sent" : "received"}>
      <Tick>{chat ? <span className="bg-bg py-1"><AgentLogo agent={chat.harness} size={15} /></span> : DASH}</Tick>
      {long ? (
        <div className={cx(LINE, "text-sm hover:bg-transparent")}>
          <span className="shrink-0">
            {label} {who}
            {quiet}
          </span>
          <button type="button" onClick={() => setOpen(!open)} aria-expanded={open} aria-label={open ? "Hide the text" : "Show the text"} className="flex h-full min-w-0 flex-1 items-center gap-2 text-left">
            {open ? null : <span className="min-w-0 truncate text-faint">{preview(p.text)}</span>}
            <IconChevron size={11} className={cx(CHEVRON, open && "rotate-90")} />
          </button>
        </div>
      ) : (
        <p className="text-sm leading-6 text-muted">
          {label} {who}
          {quiet}
        </p>
      )}
      {open ? (
        <div className="text-muted [&_p]:text-muted">
          <Markdown text={p.text} />
        </div>
      ) : null}
    </div>
  );
}
