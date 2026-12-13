// Docked prompt composer: auto-growing textarea (Enter / ⌘↵ send, Shift+Enter newline) with a
// compact bottom bar for the agent (handoff), permission mode and plan indicator.
// OWNER: W5 (Team B — session workspace).
import { useLayoutEffect, useRef, useState, type FormEvent, type KeyboardEvent } from "react";
import type { Block, HarnessKind, PermissionMode } from "../../bindings";
import { api, errorMessage } from "../../api/client";
import { blockAction, handleServerEvent, notify, sendPrompt, updateBlockHarness } from "../../store/app";
import { HARNESSES, harnessLabel } from "../../lib/format";
import { Badge, Button, cx, Kbd, Modal, Spinner } from "../../components/ui";
import { Picker } from "../../components/Popover";
import { IconArrowUp, IconLock, IconSparkle, IconSwap } from "../../components/icons";

const MAX_H = 240;

const PERMISSION: { mode: PermissionMode; label: string; hint: string }[] = [
  { mode: "ask", label: "Ask first", hint: "Agent asks before edits and commands" },
  { mode: "auto", label: "Auto", hint: "Agent edits freely, asks for risky commands" },
  { mode: "bypass", label: "Full access", hint: "No approval prompts" },
];

export function Composer({
  block,
  hasSession = false,
  disabled,
  placeholder,
}: {
  block: Block;
  hasSession?: boolean;
  disabled?: boolean;
  placeholder?: string;
}) {
  const [text, setText] = useState("");
  const [busy, setBusy] = useState(false);
  const ta = useRef<HTMLTextAreaElement>(null);

  // Auto-grow up to MAX_H, then scroll.
  useLayoutEffect(() => {
    const el = ta.current;
    if (!el) return;
    el.style.height = "auto";
    el.style.height = `${Math.min(MAX_H, el.scrollHeight)}px`;
  }, [text]);

  async function submit(e?: FormEvent) {
    e?.preventDefault();
    const t = text.trim();
    if (!t || busy || disabled) return;
    setBusy(true);
    try {
      await sendPrompt(block.id, t);
      setText("");
    } catch {
      /* toast shown; keep the draft */
    } finally {
      setBusy(false);
    }
  }

  const onKey = (e: KeyboardEvent<HTMLTextAreaElement>) => {
    if (e.key !== "Enter" || e.nativeEvent.isComposing) return;
    if (e.metaKey || e.ctrlKey || !e.shiftKey) {
      e.preventDefault();
      void submit();
    }
  };

  const canSend = !disabled && !!text.trim();

  return (
    <form onSubmit={submit} className="shrink-0 px-3 pt-1 pb-3 md:px-6 md:pb-4">
      <div
        className={cx(
          "mx-auto max-w-3xl rounded-xl border border-line-strong bg-raised shadow-card transition-[border-color,box-shadow] duration-150",
          "focus-within:border-accent/60 focus-within:shadow-[0_0_0_3px_rgb(59_130_246/0.14)]",
          disabled && "opacity-60",
        )}
      >
        <textarea
          ref={ta}
          aria-label="Prompt"
          rows={1}
          value={text}
          disabled={disabled}
          onChange={(e) => setText(e.target.value)}
          onKeyDown={onKey}
          placeholder={placeholder ?? "Ask the agent to build, fix or explain something…"}
          className="block max-h-60 min-h-11 w-full resize-none bg-transparent px-3.5 pt-3 pb-1.5 text-[13px] leading-relaxed text-fg placeholder:text-ghost focus:outline-none disabled:cursor-not-allowed"
        />
        <div className="flex items-center gap-1 px-2 pb-2">
          <AgentPicker block={block} hasSession={hasSession} />
          <PermissionPicker block={block} />
          {block.plan_mode ? (
            <Badge tone="info" size="xs" className="ml-0.5" title="Plan mode: the agent proposes a plan before changing code">
              Plan
            </Badge>
          ) : null}
          <span className="ml-auto hidden items-center gap-1 pr-1 text-2xs text-ghost sm:inline-flex">
            <Kbd>↵</Kbd> send · <Kbd>⇧↵</Kbd> newline
          </span>
          <Button
            type="submit"
            variant={canSend ? "accent" : "secondary"}
            size="sm"
            className="ml-auto size-7 px-0 sm:ml-1"
            busy={busy}
            disabled={!canSend}
            aria-label="Send"
            title="Send (Enter)"
          >
            {busy ? null : <IconArrowUp size={14} />}
          </Button>
        </div>
      </div>
    </form>
  );
}

/** Agent (harness) picker. Mid-session changes go through a confirmed ACP handoff. */
export function AgentPicker({ block, hasSession }: { block: Block; hasSession: boolean }) {
  const [busy, setBusy] = useState(false);
  const [handoffTo, setHandoffTo] = useState<HarnessKind | null>(null);

  const onPick = async (h: HarnessKind) => {
    if (h === block.harness) return;
    if (hasSession) setHandoffTo(h);
    else {
      setBusy(true);
      await updateBlockHarness(block.id, h).catch(() => {});
      setBusy(false);
    }
  };

  return (
    <>
      <Picker
        label="Agent"
        icon={busy ? <Spinner size={12} /> : <IconSparkle size={13} />}
        value={block.harness}
        disabled={busy || block.status === "merged"}
        options={HARNESSES.map((h) => ({ value: h.kind, label: h.label }))}
        onChange={(h) => void onPick(h)}
      />
      {handoffTo ? <HandoffModal block={block} to={handoffTo} onClose={() => setHandoffTo(null)} /> : null}
    </>
  );
}

function PermissionPicker({ block }: { block: Block }) {
  const [busy, setBusy] = useState(false);
  const onPick = async (mode: PermissionMode) => {
    if (mode === block.permission_mode) return;
    setBusy(true);
    try {
      const updated = await api.updateBlock(block.id, { permission_mode: mode });
      handleServerEvent({ type: "block_upserted", block: updated });
    } catch (e) {
      notify("error", `Change permissions: ${errorMessage(e)}`);
    } finally {
      setBusy(false);
    }
  };
  return (
    <Picker
      label="Access"
      icon={<IconLock size={12} />}
      value={block.permission_mode}
      disabled={busy || block.status === "merged"}
      options={PERMISSION.map((p) => ({ value: p.mode, label: p.label, hint: p.hint }))}
      onChange={(m) => void onPick(m)}
    />
  );
}

/** Confirm a cross-agent handoff (shared by the composer picker and the header menu). */
export function HandoffModal({ block, to, onClose }: { block: Block; to: HarnessKind; onClose: () => void }) {
  const [busy, setBusy] = useState(false);
  return (
    <Modal
      title={`Hand off to ${harnessLabel(to)}?`}
      description="The conversation continues with a different agent in the same workspace."
      onClose={onClose}
      footer={
        <>
          <Button variant="ghost" onClick={onClose}>
            Cancel
          </Button>
          <Button
            variant="primary"
            busy={busy}
            icon={<IconSwap size={14} />}
            onClick={async () => {
              setBusy(true);
              await blockAction(block.id, { action: "handoff", to }).catch(() => {});
              setBusy(false);
              onClose();
            }}
          >
            Hand off to {harnessLabel(to)}
          </Button>
        </>
      }
    >
      <p className="text-[13px] leading-relaxed text-muted">
        Turnout summarizes <span className="text-fg">{harnessLabel(block.harness)}</span>'s conversation — goal, decisions,{" "}
        <code className="rounded-[4px] bg-white/[0.06] px-1 font-mono text-xs text-fg">git diff --stat</code> and recent turns — and starts a fresh{" "}
        <span className="text-fg">{harnessLabel(to)}</span> session with it. Your branch, workspace and uncommitted files stay exactly where they are.
      </p>
    </Modal>
  );
}
