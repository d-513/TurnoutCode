// Changes that touch the same lines, brought together. Shared by Bring together (BringTogether), bringing in
// origin's new commits (BringIn) and moving a stacked branch (Restack). A conflict is finished by a Reconcile step
// in a chat on the branch that receives: its folder is put in the middle of the merge, and once that is done the
// chat goes on as a plain chat.
import { useState, type ReactNode } from "react";
import type { Block, HarnessKind, ReconcileWith } from "../../bindings";
import { useApp } from "../../store/app";
import { HARNESSES, statusWord } from "../../lib/format";
import { href } from "../../lib/router";
import { Button, ButtonLink, Modal } from "../../components/ui";
import { Field, SwitchRow } from "../../components/form";
import { Picker } from "../../components/Popover";
import { AgentLogo } from "../../components/AgentLogo";
import { StatusMark } from "../../components/status";
import { IconAlert } from "../../components/icons";
import { BranchName } from "../../components/BranchName";
import { lastAgent } from "./ChatComposer";

export const count = (n: number, one: string, many = `${one}s`) => `${n} ${n === 1 ? one : many}`;

/** A branch named in a sentence of a dialog. */
export function Ref({ children }: { children: string }) {
  return <BranchName inline name={children} size={13} className="text-[0.92em] text-fg" />;
}

export function Note({ tone = "warn", children }: { tone?: "warn" | "muted"; children: ReactNode }) {
  return (
    <div role="status" className="flex items-start gap-2 text-sm leading-relaxed text-muted">
      <IconAlert size={15} className={tone === "warn" ? "mt-[3px] shrink-0 text-warn" : "mt-[3px] shrink-0 text-faint"} />
      <span className="min-w-0">{children}</span>
    </div>
  );
}

const useLaneChats = (projectId: string, branch: string) => useApp((s) => s.graphs[projectId]?.lanes.find((l) => l.branch === branch)?.blocks);

/** The agent that last worked on `branch`, else the one last chosen. */
function useLastAgent(projectId: string, branch: string): HarnessKind {
  const blocks = useLaneChats(projectId, branch);
  const last = blocks?.length ? [...blocks].sort((a, b) => b.updated_at - a.updated_at)[0].harness : undefined;
  return last ?? lastAgent();
}

export function useAgentChoice(projectId: string, branch: string): [HarnessKind, (h: HarnessKind) => void] {
  const last = useLastAgent(projectId, branch);
  const [picked, setPicked] = useState<HarnessKind | null>(null);
  return [picked ?? last, setPicked];
}

/** Pick an agent; for an agent that works in a chat of its own. */
export function AgentOptions({ harness, onChange }: { harness: HarnessKind; onChange: (h: HarnessKind) => void }) {
  const nodes = useApp((s) => s.nodes);
  const installed = (h: HarnessKind) => !nodes || nodes.some((n) => n.status === "online" && n.capabilities.runner?.harnesses.includes(h));
  return (
    <Field label="Agent" className="mb-1!">
      {(id) => (
        <Picker
          id={id}
          label="Agent"
          variant="field"
          icon={<AgentLogo agent={harness} size={14} />}
          value={harness}
          options={HARNESSES.map((h) => ({
            value: h.kind,
            label: h.label,
            icon: <AgentLogo agent={h.kind} size={14} />,
            hint: installed(h.kind) ? undefined : "Not installed on any online node",
          }))}
          onChange={onChange}
          className="w-full sm:w-64"
        />
      )}
    </Field>
  );
}

/** Who finishes a merge that conflicts: `chat` null = a new chat with `harness`. */
export type ReconcileChoice = { chat: string | null; harness: HarnessKind; approve: boolean };

export const reconcileWith = (c: ReconcileChoice): ReconcileWith => ({ chat: c.chat, harness: c.chat ? null : c.harness, approve: c.approve });

/** Chats on `branch` that can take a Reconcile step: nobody works in them and they aren't on one already. */
export function idleChats(blocks: Block[] | undefined): Block[] {
  const idle = (b: Block) => !b.reconciling && !b.work && ["completed", "stopped", "failed", "needs_approval"].includes(b.status);
  return (blocks ?? []).filter(idle).sort((a, b) => b.updated_at - a.updated_at);
}

export function useReconcileChoice(projectId: string, branch: string): [ReconcileChoice, (patch: Partial<ReconcileChoice>) => void] {
  const last = useLastAgent(projectId, branch);
  const [picked, setPicked] = useState<Partial<ReconcileChoice>>({});
  const choice = { chat: picked.chat ?? null, harness: picked.harness ?? last, approve: picked.approve ?? false };
  return [choice, (patch) => setPicked((p) => ({ ...p, ...patch }))];
}

const NEW = "";

/** Where the Reconcile step goes, and whether the user looks before it is committed. */
export function ReconcileOptions({
  projectId,
  branch,
  choice,
  onChange,
}: {
  projectId: string;
  branch: string;
  choice: ReconcileChoice;
  onChange: (patch: Partial<ReconcileChoice>) => void;
}) {
  const chats = idleChats(useLaneChats(projectId, branch));
  return (
    <div className="flex flex-col gap-1">
      <Field label="Finish it in" hint={`A chat on ${branch}. Its folder is put in the middle of the merge, and the chat goes on afterwards.`} className="mb-1!">
        {(id) => (
          <Picker
            id={id}
            label="Finish it in"
            variant="field"
            value={choice.chat ?? NEW}
            options={[
              { value: NEW, label: "A new chat" },
              ...chats.map((b) => ({ value: b.id, label: b.title, icon: <AgentLogo agent={b.harness} size={14} />, hint: statusWord(b.status) ?? undefined })),
            ]}
            onChange={(v) => onChange({ chat: v || null })}
            className="w-full sm:w-80"
          />
        )}
      </Field>
      {choice.chat ? null : <AgentOptions harness={choice.harness} onChange={(harness) => onChange({ harness })} />}
      <SwitchRow
        title="Let me look before it's committed"
        description={choice.approve ? "The agent resolves the conflicts; you approve in its chat, which commits the merge." : "Done as soon as nothing conflicts any more. You get a notice."}
        checked={choice.approve}
        onChange={(approve) => onChange({ approve })}
      />
    </div>
  );
}

/** Somebody took over: where to follow it, and what happens next. `step`: it is a Reconcile step, finished
 *  when the merge is (`approve`: after the user's approval). */
export function AgentStarted({ chat, what, step, onClose }: { chat: Block; what: ReactNode; step?: { approve: boolean; then: string[] }; onClose: () => void }) {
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
        {step ? (
          <p>
            {step.approve
              ? "When the conflicts are resolved, look at the result in the chat and approve it. That commits the merge."
              : "The merge is done as soon as nothing conflicts any more, by the agent or by you on the Code page. If the agent can't work something out, it asks in the chat."}
            {step.then.length ? ` Then ${step.then.join(", ")} ${step.then.length === 1 ? "follows" : "follow"}.` : null}
          </p>
        ) : null}
        <p className="flex items-center gap-2 text-xs text-fg">
          <StatusMark status={live.status} label={false} />
          <span className="min-w-0 truncate">{live.title}</span>
          <span className="text-faint">{statusWord(live.status)}</span>
        </p>
      </div>
    </Modal>
  );
}
