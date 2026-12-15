// Letting an agent combine two sets of changes that touch the same lines. Used when merging one branch
// into another (MergeDialog), bringing in origin's new commits (BringIn) and moving a stacked branch (Restack).
import { useState, type ReactNode } from "react";
import type { Block, HarnessKind } from "../../bindings";
import { useApp } from "../../store/app";
import { HARNESSES, STATUS_LABEL } from "../../lib/format";
import { href } from "../../lib/router";
import { Button, ButtonLink, Modal } from "../../components/ui";
import { Field, SwitchRow } from "../../components/form";
import { Picker } from "../../components/Popover";
import { AgentLogo } from "../../components/AgentLogo";
import { StatusMark } from "../../components/status";
import { IconAlert } from "../../components/icons";
import { lastAgent } from "./ChatComposer";

export const count = (n: number, one: string, many = `${one}s`) => `${n} ${n === 1 ? one : many}`;

export function Ref({ children }: { children: ReactNode }) {
  return <span className="font-mono text-[0.92em] text-fg">{children}</span>;
}

export function Note({ tone = "warn", children }: { tone?: "warn" | "muted"; children: ReactNode }) {
  return (
    <div role="status" className="flex items-start gap-2 text-sm leading-relaxed text-muted">
      <IconAlert size={15} className={tone === "warn" ? "mt-[3px] shrink-0 text-warn" : "mt-[3px] shrink-0 text-faint"} />
      <span className="min-w-0">{children}</span>
    </div>
  );
}

export type AgentChoice = { harness: HarnessKind; autoFinish: boolean };

/** Which agent reconciles, starting with the one that last worked on `branch`. */
export function useAgentChoice(projectId: string, branch: string): [AgentChoice, (patch: Partial<AgentChoice>) => void] {
  const blocks = useApp((s) => s.graphs[projectId]?.lanes.find((l) => l.branch === branch)?.blocks);
  const last = blocks?.length ? [...blocks].sort((a, b) => b.updated_at - a.updated_at)[0].harness : undefined;
  const [picked, setPicked] = useState<Partial<AgentChoice>>({});
  return [{ harness: picked.harness ?? last ?? lastAgent(), autoFinish: picked.autoFinish ?? true }, (patch) => setPicked((p) => ({ ...p, ...patch }))];
}

/** `finish`: offer to finish the merge by itself. */
export function AgentOptions({ choice, onChange, finish = true }: { choice: AgentChoice; onChange: (patch: Partial<AgentChoice>) => void; finish?: boolean }) {
  const nodes = useApp((s) => s.nodes);
  const installed = (h: HarnessKind) => !nodes || nodes.some((n) => n.status === "online" && n.capabilities.runner?.harnesses.includes(h));
  return (
    <div className="flex flex-col gap-1">
      <Field label="Agent" className="mb-1!">
        {(id) => (
          <Picker
            id={id}
            label="Agent"
            variant="field"
            icon={<AgentLogo agent={choice.harness} size={14} />}
            value={choice.harness}
            options={HARNESSES.map((h) => ({
              value: h.kind,
              label: h.label,
              icon: <AgentLogo agent={h.kind} size={14} />,
              hint: installed(h.kind) ? undefined : "Not installed on any online node",
            }))}
            onChange={(harness) => onChange({ harness })}
            className="w-full sm:w-64"
          />
        )}
      </Field>
      {finish ? (
        <SwitchRow
        title="Finish the merge when it's resolved"
        description={choice.autoFinish ? "You get a notice when it is done." : "The agent stops when it is ready, and you approve the result in its chat."}
        checked={choice.autoFinish}
        onChange={(autoFinish) => onChange({ autoFinish })}
      />
      ) : null}
    </div>
  );
}

/** An agent took over: where to follow it, and what happens next. */
export function AgentStarted({ chat, what, autoFinish, onClose }: { chat: Block; what: ReactNode; autoFinish: boolean; onClose: () => void }) {
  const live = useApp((s) => s.graphs[chat.project_id]?.lanes.flatMap((l) => l.blocks).find((b) => b.id === chat.id)) ?? chat;
  return (
    <Modal
      title="An agent is on it"
      onClose={onClose}
      footer={
        <>
          <Button variant="ghost" onClick={onClose}>
            Close
          </Button>
          <ButtonLink variant="primary" href={href({ name: "block", blockId: chat.id, tab: "session" })} onClick={onClose}>
            Open the chat
          </ButtonLink>
        </>
      }
    >
      <div className="flex flex-col gap-3 text-sm leading-relaxed text-muted">
        <p>{what}</p>
        <p>
          {autoFinish
            ? "The merge finishes by itself once everything is resolved. If the agent can't work something out, it asks in the chat."
            : "When it is done, look at the result in the chat and approve it. That finishes the merge."}
        </p>
        <p className="flex items-center gap-2 text-xs text-fg">
          <StatusMark status={live.status} label={false} />
          <span className="min-w-0 truncate">{live.title}</span>
          <span className="text-faint">{STATUS_LABEL[live.status]}</span>
        </p>
      </div>
    </Modal>
  );
}
