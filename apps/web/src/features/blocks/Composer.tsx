// Docked prompt composer: auto-growing textarea (Enter / ⌘↵ send, Shift+Enter newline) with a
// compact bottom bar for the agent (handoff), permission mode and plan indicator.
// OWNER: W5 (Team B — session workspace).
import { useState, type FormEvent } from "react";
import type { Block, Effort, HarnessKind, PermissionMode } from "../../bindings";
import { api, errorMessage } from "../../api/client";
import { blockAction, handleServerEvent, notify, sendPrompt, updateBlockHarness } from "../../store/app";
import { effortOptions, EFFORTS, HARNESSES, harnessLabel } from "../../lib/format";
import { AgentLogo } from "../../components/AgentLogo";
import { Button, cx, Modal, Spinner } from "../../components/ui";
import { PromptArea } from "../../components/form";
import { Picker } from "../../components/Popover";
import { EffortMark, IconLock, IconSwap } from "../../components/icons";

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

  const canSend = !disabled && !!text.trim();

  return (
    <form onSubmit={submit} className="shrink-0 px-3 pt-1 pb-3 md:px-6 md:pb-4">
      <div
        className={cx(
          "mx-auto max-w-[44rem] rounded-lg border border-line-strong bg-surface transition-colors duration-150",
          "has-[textarea:focus]:border-faint",
          disabled && "opacity-60",
        )}
      >
        <PromptArea
          value={text}
          onValue={setText}
          onSubmit={() => void submit()}
          disabled={disabled}
          placeholder={placeholder ?? "Message the agent"}
          className="min-h-11 px-3.5 pt-3 pb-1.5 text-[15px]"
        />
        <div className="flex items-center gap-1 px-2 pb-2">
          <AgentPicker block={block} hasSession={hasSession} />
          <EffortPicker block={block} />
          <PermissionPicker block={block} />
          {block.plan_mode ? (
            <span className="px-2 text-xs text-muted" title="The agent proposes a plan before changing code">
              Plan first
            </span>
          ) : null}
          <Button
            type="submit"
            variant={canSend ? "primary" : "ghost"}
            size="sm"
            shortcut="↵"
            className="ml-auto pointer-coarse:h-10"
            busy={busy}
            disabled={!canSend}
            title="Send with Enter, new line with Shift+Enter"
          >
            Send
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
        className="pointer-coarse:h-10"
        icon={busy ? <Spinner size={12} /> : <AgentLogo agent={block.harness} size={13} />}
        value={block.harness}
        disabled={busy || block.status === "merged"}
        options={HARNESSES.map((h) => ({ value: h.kind, label: h.label, icon: <AgentLogo agent={h.kind} size={14} /> }))}
        onChange={(h) => void onPick(h)}
      />
      {handoffTo ? <HandoffModal block={block} to={handoffTo} onClose={() => setHandoffTo(null)} /> : null}
    </>
  );
}

/** Also while the agent works: it applies from its next turn. */
function EffortPicker({ block }: { block: Block }) {
  const [busy, setBusy] = useState(false);
  if (!EFFORTS[block.harness].length) return null;
  const onPick = async (v: Effort | "") => {
    setBusy(true);
    try {
      const updated = await api.updateBlock(block.id, { effort: v || null });
      handleServerEvent({ type: "block_upserted", block: updated });
    } catch (e) {
      notify("error", `Change effort: ${errorMessage(e)}`);
    } finally {
      setBusy(false);
    }
  };
  return (
    <Picker
      label="Effort"
      className="pointer-coarse:h-10"
      icon={<EffortMark effort={block.effort} />}
      value={block.effort ?? ""}
      disabled={busy || block.status === "merged"}
      options={effortOptions(block.harness, block.effort)}
      onChange={(v) => void onPick(v)}
    />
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
      className="pointer-coarse:h-10"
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
        Turnout summarizes <span className="text-fg">{harnessLabel(block.harness)}</span>'s conversation (goal, decisions,{" "}
        <code className="inline-code text-fg">git diff --stat</code> and recent turns) and starts a fresh{" "}
        <span className="text-fg">{harnessLabel(to)}</span> session with it. Your branch, workspace and uncommitted files stay exactly where they are.
      </p>
    </Modal>
  );
}
