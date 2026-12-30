// The message bar: what you answer to, the text, how the agent works, and on the right the one thing to do next:
// send, stop, retry or start. Enter sends, Shift+Enter starts a new line, Escape twice stops the agent,
// the up arrow in an empty bar edits your last message.
// OWNER: W5 (Team B — session workspace).
import { useHubLink } from "../../api/hub";
import { useEffect, useMemo, useRef, useState, type FormEvent, type KeyboardEvent } from "react";
import type { Block, BlockDetail, HarnessKind, Node, PermissionMode, UpdateBlockRequest } from "../../bindings";
import { blockAction, clearChat, forceUnlock, notify, sendPrompt, steerMessage, updateBlock, useApp } from "../../store/app";
import { harnessLabel, resolveEffort } from "../../lib/format";
import { pickable } from "../../lib/graph";
import { withQuotes } from "../../lib/timeline";
import { Button, cx, IconButton, Modal } from "../../components/ui";
import { PromptArea } from "../../components/form";
import { IconStop, IconX } from "../../components/icons";
import { changeDraft, chooseStep, typeDraft, useDraft } from "./drafts";
import { StepPicker } from "./StepPicker";
import { NextStep, StepLine } from "./StepLine";
import { ACCESS, RunSettings, type CapabilitiesConfig } from "./RunSettings";
import { projectCapabilityDefaults, type CapabilityKey } from "../../lib/capabilities";
import { NodePicker } from "./MoveControls";
import { latestPlan, newestPlan, stepRequest, stepSends, type Chosen } from "../../lib/steps";
import { useKnownArtifacts } from "../artifacts/data";
import { DraftAttachments, DropHint, openArtifact, useAttach } from "./Attachments";
import { MicButton } from "../voice/MicButton";
import { commandList, ownCommand, runCommand, type RunContext } from "../../lib/commands";
import { useAgentCommands } from "../commands/useAgentCommands";
import { useCommandMenu } from "../commands/CommandMenu";

/** How long the second Escape may take. */
const ESCAPE_MS = 2500;

export function Composer({
  detail,
  working,
  writing,
  canSteer,
  onEditLast,
  onSent,
  next,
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
  /** Called right after a prompt is sent so the conversation jumps back to the end. */
  onSent?: () => void;
  /** The natural next move of the last step (`lib/steps.ts::nextMove`). */
  next?: Chosen | null;
}) {
  const b = detail.block;
  const { text, quotes, attachments, uploads, step } = useDraft(b.id);
  const events = useApp((s) => s.events[b.id]);
  const files = useKnownArtifacts(b.project_id);
  // What Build and Review work from unless another plan is picked: the newest this chat wrote, else its branch's.
  const plan = (events ? latestPlan(events) : null) ?? newestPlan(files ?? [], b.branch);
  const lanes = useApp((s) => s.graphs[b.project_id]?.lanes);
  const nodes = useApp((s) => s.nodes ?? NONE);
  // The same node the chat's page names: where its folder is, else where it was sent.
  const node = nodes.find((n) => n.id === (detail.workspace?.node_id ?? b.target_node_id));
  const project = useApp((s) => s.projects?.find((p) => p.id === b.project_id));
  const from = b.parent_branch ?? project?.default_branch ?? "main";
  const [busy, setBusy] = useState<"send" | "stop" | "run" | null>(null);
  const [capBusy, setCapBusy] = useState<CapabilityKey | null>(null);
  const [armed, setArmed] = useState(false);
  const field = useRef<HTMLTextAreaElement>(null);
  const offered = useAgentCommands(b.harness, { blockId: b.id });
  const commands = useMemo(() => commandList("chat", offered), [offered]);
  const menu = useCommandMenu({ text, onText: (v) => typeDraft(b.id, v), field, commands, agent: b.harness });

  const attach = useAttach(b.project_id, b.id, false);
  const waiting = b.status === "queued_for_lease" || b.status === "blocked";
  const canStop = working || b.status === "queued_for_lease";
  const uploading = uploads.some((u) => !u.error);
  // Without the Hub nothing can be sent; the draft stays and the button says why.
  const offline = useHubLink().state === "offline";
  const canSend = !uploading && !offline && (!!text.trim() || attachments.length > 0 || stepSends(step, !!events?.length));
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
    let said = text.trim();
    // Turnout's own commands are done here, not sent. What follows one is the message.
    const own = ownCommand(said, commands);
    if (own) {
      const context: RunContext = {
        harness: b.harness,
        clear: () => clearChat(b.id),
        stop: canStop ? () => blockAction(b.id, { action: "cancel" }) : undefined,
        setAgent: (harness) => updateBlock(b.id, { harness }, "Switch agent"),
        setEffort: (effort) => updateBlock(b.id, { effort }, "Change effort"),
      };
      // A failure has been shown, and the draft stays.
      const ran = await runCommand(own, context).catch(() => null);
      if (!ran) return;
      if (!ran.ok) return notify("error", ran.message);
      said = ran.rest;
      changeDraft(b.id, { text: said });
      if (!said && !quotes.length && !attachments.length && !step) return;
    }
    const ev = await sendPrompt(b.id, withQuotes(quotes, said), attachments, step ? stepRequest(step, plan) : null);
    changeDraft(b.id, { text: "", quotes: [], attachments: [], uploads: [], step: null });
    onSent?.();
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
    if (e.nativeEvent.isComposing || menu.onKeyDown(e)) return;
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

  const placeholder = step
    ? step.kind === "plan"
      ? "What the plan is for"
      : step.kind === "orchestrator"
        ? "What should be orchestrated"
        : "Anything to add (optional)"
    : working && writing !== b.harness
      ? `Your next message goes to ${harnessLabel(b.harness)}`
      : b.status === "completed" || b.status === "failed" || b.status === "stopped"
        ? "Send a follow-up"
        : "Message the agent";
  // The last step's next move, while the bar is empty and nothing else is chosen.
  const offer = !step && !text && !quotes.length && !working && next ? next : null;

  return (
    <>
      <form onSubmit={submit} data-message-bar className="chat shrink-0 pt-1 pb-3 md:pb-4">
        {waiting ? <Waiting detail={detail} /> : null}
        <div
          {...attach.drop}
          data-bar
          className={cx(
            "chat-col relative rounded-2xl bg-composer shadow-composer",
            "has-[textarea:focus]:shadow-composer-focus",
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
          {step ? (
            <StepLine
              projectId={b.project_id}
              draftKey={b.id}
              step={step}
              newest={plan}
              from={from}
              branches={lanes ? pickable(lanes.map((l) => l.branch), lanes) : []}
              className="px-3.5 pt-2"
            />
          ) : offer ? (
            <NextStep
              move={offer}
              className="px-2.5 pt-1.5"
              onChoose={() => {
                chooseStep(b.id, offer);
                field.current?.focus();
              }}
            />
          ) : null}
          <PromptArea
            ref={field}
            value={text}
            onValue={(v) => typeDraft(b.id, v)}
            onSubmit={() => void submit()}
            onKeyDown={onKeyDown}
            onFocus={menu.onFocus}
            onBlur={() => {
              setArmed(false);
              menu.onBlur();
            }}
            onPaste={attach.onPaste}
            placeholder={placeholder}
            className="min-h-10 px-3.5 pt-2.5 pb-1 text-[13px] leading-[1.58]"
          />
          <DraftAttachments projectId={b.project_id} draftKey={b.id} onOpen={(p) => openArtifact(b.id, p)} className="px-3.5 pt-1 pb-1.5" />
          <div className="flex items-center gap-1 px-2 pt-0.5 pb-2">
            {attach.menu}
            <StepPicker draftKey={b.id} fix={next?.kind === "fix" ? next : null} />
            {/* Where it runs and how it works, together on the right; narrow, the node keeps only its icon. */}
            <div className="@container/run flex min-w-0 flex-1 items-center justify-end">
              <NodePicker block={b} node={node} />
              <HowItWorks
                block={b}
                nodeId={node?.id ?? null}
                capabilities={{
                  values: { browser: b.use_browser ?? true, desktop: b.desktop_mode ?? "off" },
                  defaults: projectCapabilityDefaults(project),
                  onChange: (key, value) => {
                    setCapBusy(key);
                    const req: UpdateBlockRequest =
                      key === "browser" ? { use_browser: value as boolean } : { desktop_mode: value as "off" | "isolated" | "host" };
                    const label =
                      key === "browser"
                        ? value
                          ? "Enable headless browser"
                          : "Disable headless browser"
                        : value === "isolated"
                          ? "Enable isolated virtual screen"
                          : value === "host"
                            ? "Enable host desktop session"
                            : "Disable desktop screen";
                    void updateBlock(b.id, req, label)
                      .catch(() => {})
                      .finally(() => setCapBusy(null));
                  },
                  context: { node, nodes },
                  busy: capBusy,
                  disabled: offline,
                  scopeNote: "For this chat; applies immediately",
                }}
              />
            </div>
            <div className="flex shrink-0 items-center gap-1.5">
              <MicButton field={field} value={text} onValue={(v) => typeDraft(b.id, v)} />
              {canStop ? (
                <Button
                  size="sm"
                  icon={<IconStop size={12} />}
                  busy={busy === "stop"}
                  onClick={() => void stop()}
                  title={waiting ? "Stop waiting" : "Stop the agent, or press Escape twice"}
                  shortcut={armed ? undefined : canSend ? undefined : "Esc"}
                  className="rounded-full! px-3!"
                >
                  {armed ? "Esc again to stop" : "Stop"}
                </Button>
              ) : null}
              {start ? (
                <Button type="submit" variant="primary" size="sm" busy={busy === "run"} disabled={offline} title={offline ? OFFLINE_SEND : undefined} className="rounded-full! px-3.5!">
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
                  className={cx("rounded-full! px-3.5!", !canSend && "bg-fg/[0.05]")}
                  title={
                    offline
                      ? OFFLINE_SEND
                      : uploading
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
          {attach.over ? <DropHint /> : null}
        </div>
      </form>
      {menu.menu}
      {attach.dialogs}
    </>
  );
}

const OFFLINE_SEND = "The Hub can't be reached, so nothing can be sent. What you write stays here until it is back.";

/** Agent, model, effort, access and capabilities. They can change at any time and count from the next message on. */
function HowItWorks({ block: b, nodeId, capabilities }: { block: Block; nodeId: string | null; capabilities: CapabilitiesConfig }) {
  const [busy, setBusy] = useState<"harness" | "model" | "effort" | "access" | null>(null);
  const change = async (what: "harness" | "model" | "effort" | "access", req: UpdateBlockRequest, label: string) => {
    setBusy(what);
    await updateBlock(b.id, req, label).catch(() => {});
    setBusy(null);
  };
  return (
    <RunSettings
      harness={b.harness}
      onHarness={(harness) => void change("harness", { harness }, "Switch agent")}
      model={b.model ?? null}
      onModel={(model) => void change("model", { model }, "Switch model")}
      nodeId={nodeId}
      effort={resolveEffort(b.harness, b.effort)}
      onEffort={(effort) => void change("effort", { effort }, "Change effort")}
      access={b.permission_mode}
      accessOptions={ACCESS}
      usualAccess="auto"
      onAccess={(v) => void change("access", { permission_mode: v as PermissionMode }, "Change access")}
      capabilities={capabilities}
      busy={busy}
    />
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
    <div role="status" className="chat-col flex min-h-9 items-center gap-3 px-1 pb-1 text-[13px] leading-5 text-muted">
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
