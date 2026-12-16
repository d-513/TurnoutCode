// The message bar: what you answer to, the text, how the agent works, and on the right the one thing to do next:
// send, stop, retry or start. Enter sends, Shift+Enter starts a new line, Escape twice stops the agent,
// the up arrow in an empty bar edits your last message.
// OWNER: W5 (Team B — session workspace).
import { useEffect, useRef, useState, type FormEvent, type KeyboardEvent } from "react";
import type { Block, BlockDetail, HarnessKind, Node, PermissionMode, UpdateBlockRequest } from "../../bindings";
import { blockAction, forceUnlock, sendPrompt, steerMessage, updateBlock, useApp } from "../../store/app";
import { effortOptions, EFFORTS, HARNESSES, harnessLabel } from "../../lib/format";
import { withQuotes } from "../../lib/timeline";
import { AgentLogo } from "../../components/AgentLogo";
import { Button, cx, IconButton, Modal } from "../../components/ui";
import { PromptArea } from "../../components/form";
import { Picker } from "../../components/Popover";
import { EffortMark, IconLock, IconX } from "../../components/icons";
import { changeDraft, typeDraft, useDraft } from "./drafts";
import { StepPicker } from "./StepPicker";
import { latestPlan } from "../../lib/steps";
import { DraftAttachments, DropHint, openArtifact, useAttach } from "./Attachments";
import { MicButton } from "../voice/MicButton";

const PERMISSION: { mode: PermissionMode; label: string; hint: string }[] = [
  { mode: "ask", label: "Ask first", hint: "Agent asks before edits and commands" },
  { mode: "auto", label: "Auto", hint: "Agent edits freely, asks for risky commands" },
  { mode: "bypass", label: "Full access", hint: "No approval prompts" },
];

/** How long the second Escape may take. */
const ESCAPE_MS = 2500;

export function Composer({
  detail,
  working,
  writing,
  canSteer,
  onEditLast,
}: {
  detail: BlockDetail;
  /** The agent is in the middle of a turn, also while it waits for an answer. */
  working: boolean;
  /** The agent of that turn, which may not be the one picked for the next. */
  writing: HarnessKind;
  /** The agent takes a message into its running turn (Send now). */
  canSteer: boolean;
  /** Undefined: there is no message to edit. */
  onEditLast?: () => void;
}) {
  const b = detail.block;
  const { text, quotes, attachments, uploads, step } = useDraft(b.id);
  const events = useApp((s) => s.events[b.id]);
  const plan = events ? latestPlan(events) : null;
  const [busy, setBusy] = useState<"send" | "stop" | "run" | null>(null);
  const [armed, setArmed] = useState(false);
  const field = useRef<HTMLTextAreaElement>(null);

  const readOnly = b.status === "merged";
  const files = useAttach(b.project_id, b.id, readOnly);
  const waiting = b.status === "queued_for_lease" || b.status === "blocked";
  const canStop = working || b.status === "queued_for_lease";
  const uploading = uploads.some((u) => !u.error);
  const canSend = !readOnly && !uploading && (!!text.trim() || attachments.length > 0);
  // A chat that has not begun goes off with what is in the bar, if anything.
  const start = b.status === "planned" ? "Start" : (b.status === "failed" || b.status === "stopped") && !canSend ? "Retry" : null;

  useEffect(() => {
    if (!armed) return;
    const t = setTimeout(() => setArmed(false), ESCAPE_MS);
    return () => clearTimeout(t);
  }, [armed]);

  const doing = async (what: "send" | "stop" | "run", run: () => Promise<unknown>) => {
    if (busy) return;
    setBusy(what);
    setArmed(false);
    // A failure has been shown; the draft stays.
    await run().catch(() => {});
    setBusy(null);
  };
  /** `now`: Send now, into the turn that is running. */
  const send = async (now = false) => {
    if (!canSend) return;
    const ev = await sendPrompt(b.id, withQuotes(quotes, text.trim()), attachments, step);
    changeDraft(b.id, { text: "", quotes: [], attachments: [], uploads: [], step: null });
    // If it can't go now it keeps waiting, and the Hub says why.
    if (now) await steerMessage(b.id, ev.id).catch(() => {});
  };
  const stop = () => doing("stop", () => blockAction(b.id, { action: "cancel" }));
  const submit = (e?: FormEvent) => {
    e?.preventDefault();
    if (start)
      return doing("run", async () => {
        await send();
        await blockAction(b.id, { action: "run" });
      });
    return canSend ? doing("send", send) : undefined;
  };

  const onKeyDown = (e: KeyboardEvent<HTMLTextAreaElement>) => {
    if (e.nativeEvent.isComposing) return;
    if (e.key === "Enter" && (e.ctrlKey || e.metaKey) && canSteer && canSend && !start) {
      // While the agent works: send it into the turn, not after it.
      e.preventDefault();
      void doing("send", () => send(true));
    } else if (e.key === "Enter" && !e.shiftKey && !canSend) {
      // Starting or retrying takes the button: an empty Enter is a slip.
      e.preventDefault();
    } else if (e.key === "ArrowUp" && !text && !quotes.length && !attachments.length && onEditLast) {
      e.preventDefault();
      onEditLast();
    } else if (e.key === "Backspace" && !text && quotes.length) {
      e.preventDefault();
      changeDraft(b.id, { quotes: quotes.slice(0, -1) });
    } else if (e.key === "Escape" && canStop && !e.repeat) {
      e.preventDefault();
      if (armed) void stop();
      else setArmed(true);
    }
  };

  const placeholder = readOnly
    ? "This branch has been merged, so the chat is read-only"
    : working && writing !== b.harness
      ? `Your next message goes to ${harnessLabel(b.harness)}`
      : b.status === "completed" || b.status === "failed" || b.status === "stopped"
        ? "Send a follow-up"
        : "Message the agent";

  return (
    <>
      <form onSubmit={submit} data-message-bar className="shrink-0 px-3 pt-1 pb-3 md:px-6 md:pb-4">
        {waiting ? <Waiting detail={detail} /> : null}
        <div
          {...files.drop}
          className={cx(
            "relative mx-auto max-w-[44rem] rounded-lg border border-line-strong bg-field transition-colors duration-150",
            "has-[textarea:focus]:border-faint",
            readOnly && "opacity-60",
          )}
        >
          {quotes.length ? (
            <ul aria-label="Quoted" className="scrollbar-none flex max-h-40 flex-col gap-1.5 overflow-y-auto px-3.5 pt-3">
              {quotes.map((q, i) => (
                <li key={`${i}:${q}`} className="flex items-start gap-2">
                  <p className="line-clamp-2 min-w-0 flex-1 border-l border-ghost pl-3 text-[13px] leading-5 wrap-anywhere whitespace-pre-line text-muted">{q}</p>
                  <IconButton
                    label="Remove quote"
                    tooltip={false}
                    size="xs"
                    className="-my-0.5 text-faint"
                    onClick={() => {
                      changeDraft(b.id, { quotes: quotes.filter((_, j) => j !== i) });
                      field.current?.focus();
                    }}
                  >
                    <IconX size={12} />
                  </IconButton>
                </li>
              ))}
            </ul>
          ) : null}
          <PromptArea
            ref={field}
            value={text}
            onValue={(v) => typeDraft(b.id, v)}
            onSubmit={() => void submit()}
            onKeyDown={onKeyDown}
            onBlur={() => setArmed(false)}
            onPaste={files.onPaste}
            disabled={readOnly}
            placeholder={placeholder}
            className="min-h-11 px-3.5 pt-3 pb-1.5 text-[15px]"
          />
          <DraftAttachments projectId={b.project_id} draftKey={b.id} onOpen={(p) => openArtifact(b.id, p)} className="px-3 pt-1 pb-1.5" />
          <div className="flex items-end gap-1 px-2 pb-2">
            <div className="flex min-w-0 flex-1 flex-wrap items-center gap-1 max-sm:gap-x-0">
              {readOnly ? null : <StepPicker draftKey={b.id} plan={plan} />}
              {readOnly ? null : files.menu}
              <HowItWorks block={b} />
            </div>
            <div className="flex shrink-0 items-center gap-1.5">
              {readOnly ? null : <MicButton field={field} value={text} onValue={(v) => typeDraft(b.id, v)} />}
              {canStop ? (
                <Button
                  size="sm"
                  busy={busy === "stop"}
                  onClick={() => void stop()}
                  title={waiting ? "Stop waiting" : "Stop the agent, or press Escape twice"}
                  shortcut={armed ? undefined : canSend ? undefined : "Esc"}
                >
                  {armed ? "Esc again to stop" : "Stop"}
                </Button>
              ) : null}
              {start ? (
                <Button type="submit" variant="primary" size="sm" busy={busy === "run"}>
                  {start}
                </Button>
              ) : canSend || !canStop ? (
                <Button
                  type="submit"
                  variant={canSend ? "primary" : "ghost"}
                  size="sm"
                  shortcut="↵"
                  busy={busy === "send"}
                  disabled={!canSend}
                  title={
                    uploading
                      ? "Waiting for the files to upload"
                      : canSteer
                        ? "Send when the turn ends with Enter, now with Ctrl/⌘+Enter, new line with Shift+Enter"
                        : "Send with Enter, new line with Shift+Enter"
                  }
                >
                  Send
                </Button>
              ) : null}
            </div>
          </div>
          {files.over ? <DropHint /> : null}
        </div>
      </form>
      {files.dialogs}
    </>
  );
}

/** Agent, effort and access. They can change at any time and count from the next message on. */
function HowItWorks({ block: b }: { block: Block }) {
  const [busy, setBusy] = useState<"harness" | "effort" | "permission_mode" | null>(null);
  const change = async (what: "harness" | "effort" | "permission_mode", req: UpdateBlockRequest, label: string) => {
    setBusy(what);
    await updateBlock(b.id, req, label).catch(() => {});
    setBusy(null);
  };
  const common = (what: typeof busy) => ({ className: "pointer-coarse:h-10", busy: busy === what, disabled: b.status === "merged" });
  return (
    <>
      <Picker
        label="Agent"
        {...common("harness")}
        icon={<AgentLogo agent={b.harness} size={13} />}
        value={b.harness}
        options={HARNESSES.map((h) => ({ value: h.kind, label: h.label, icon: <AgentLogo agent={h.kind} size={14} /> }))}
        onChange={(harness) => void change("harness", { harness }, "Switch agent")}
      />
      {EFFORTS[b.harness].length ? (
        <Picker
          label="Effort"
          {...common("effort")}
          icon={<EffortMark effort={b.effort} />}
          value={b.effort ?? ""}
          options={effortOptions(b.harness, b.effort)}
          onChange={(v) => void change("effort", { effort: v || null }, "Change effort")}
        />
      ) : null}
      <Picker
        label="Access"
        {...common("permission_mode")}
        icon={<IconLock size={12} />}
        value={b.permission_mode}
        options={PERMISSION.map((p) => ({ value: p.mode, label: p.label, hint: p.hint }))}
        onChange={(permission_mode) => void change("permission_mode", { permission_mode }, "Change access")}
      />
    </>
  );
}

// --- waiting ----------------------------------------------------------------------------

/** Why a chat has not started, and whether taking the branch away from somebody would help. */
export function waitReason({ block: b, lease, dependencies }: Pick<BlockDetail, "block" | "lease" | "dependencies">, nodes: Node[], titles: Map<string, string>): { text: string; unlock: boolean } {
  if (b.status === "blocked") {
    const first = dependencies
      .filter((d) => d.child_block_id === b.id)
      .map((d) => titles.get(d.parent_block_id))
      .filter(Boolean);
    return { text: first.length ? `Starts after ${first.map((t) => `“${t}”`).join(" and ")}` : "Starts when the chats before it are done", unlock: false };
  }
  const online = (n: Node) => n.status === "online";
  const target = nodes.find((n) => n.id === b.target_node_id);
  const holder = nodes.find((n) => n.id === lease?.holder_node_id);
  const held = !!lease?.holder_node_id && lease.active_count > 0;
  if (target && !online(target)) return { text: `Waiting for ${target.name}, which is ${target.status === "draining" ? "not taking new chats" : "offline"}`, unlock: false };
  if (held && holder && holder.id !== target?.id) {
    return { text: online(holder) ? `Waiting for the chat that works on ${b.branch} on ${holder.name}` : `Waiting for ${holder.name}, which has ${b.branch} and is offline`, unlock: true };
  }
  if (held) return { text: `Waiting for another chat on ${b.branch}`, unlock: true };
  if (!nodes.some((n) => online(n) && n.capabilities.runner)) return { text: "Waiting for a node: none that runs chats is online", unlock: false };
  if (!nodes.some((n) => online(n) && n.capabilities.runner && (!n.capabilities.runner.harnesses.length || n.capabilities.runner.harnesses.includes(b.harness))))
    return { text: `Waiting for a node with ${harnessLabel(b.harness)}: none is online`, unlock: false };
  return { text: "Starts in a moment", unlock: false };
}

const NONE: never[] = [];

function Waiting({ detail }: { detail: BlockDetail }) {
  const b = detail.block;
  const nodes = useApp((s) => s.nodes ?? NONE);
  const lanes = useApp((s) => s.graphs[b.project_id]?.lanes ?? NONE);
  const [asking, setAsking] = useState(false);
  const [busy, setBusy] = useState(false);
  const titles = new Map(lanes.flatMap((l) => l.blocks.map((x) => [x.id, x.title] as const)));
  const { text, unlock } = waitReason(detail, nodes, titles);

  return (
    <div role="status" className="mx-auto flex min-h-9 max-w-[44rem] items-center gap-3 px-1 pb-1 text-[13px] leading-5 text-muted">
      <span className="min-w-0 flex-1">{text}</span>
      {unlock ? (
        <Button size="sm" variant="ghost" onClick={() => setAsking(true)}>
          Force unlock
        </Button>
      ) : null}
      {asking ? (
        <Modal
          title="Force unlock this branch?"
          description={`${text}.`}
          size="sm"
          onClose={() => setAsking(false)}
          footer={
            <>
              <Button variant="ghost" onClick={() => setAsking(false)}>
                Keep waiting
              </Button>
              <Button
                variant="danger"
                busy={busy}
                onClick={async () => {
                  setBusy(true);
                  await forceUnlock(b.project_id, b.branch).catch(() => {});
                  setBusy(false);
                  setAsking(false);
                }}
              >
                Force unlock
              </Button>
            </>
          }
        >
          <p className="text-[13px] leading-relaxed text-muted">
            This chat can then take over the branch. If the other node comes back with work that was never synced, that work gets a branch of
            its own for you to merge.
          </p>
        </Modal>
      ) : null}
    </div>
  );
}
