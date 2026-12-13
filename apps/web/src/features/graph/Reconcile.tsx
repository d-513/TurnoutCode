// Letting an agent combine two sets of changes that touch the same lines. Used when merging one branch
// into another (MergeDialog) and when a branch and its copy on origin went different ways (PullDialog).
import { useState, type ReactNode } from "react";
import type { Block, HarnessKind, MergeBranchesResponse, Project } from "../../bindings";
import { errorMessage } from "../../api/client";
import { pullBranch, pushBranch, useApp } from "../../store/app";
import { HARNESSES, STATUS_LABEL } from "../../lib/format";
import { href } from "../../lib/router";
import { Button, ButtonLink, Dot, ErrorLine, Modal } from "../../components/ui";
import { Field, SwitchRow } from "../../components/form";
import { Picker } from "../../components/Popover";
import { AgentLogo } from "../../components/AgentLogo";
import { IconAlert, IconArrowDown, IconArrowUp, IconChat, IconCheckCircle, IconSparkle } from "../../components/icons";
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

export function AgentOptions({ choice, onChange }: { choice: AgentChoice; onChange: (patch: Partial<AgentChoice>) => void }) {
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
      <SwitchRow
        title="Finish the merge when it's resolved"
        description={choice.autoFinish ? "You get a notice when it is done." : "The agent stops when it is ready, and you approve the result in its chat."}
        checked={choice.autoFinish}
        onChange={(autoFinish) => onChange({ autoFinish })}
      />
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
          <ButtonLink variant="primary" href={href({ name: "block", blockId: chat.id, tab: "session" })} icon={<IconChat size={14} />} onClick={onClose}>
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
          <Dot tone={live.status === "needs_approval" ? "warn" : "info"} pulse={live.status === "running"} className="size-1.5" />
          <span className="min-w-0 truncate">{live.title}</span>
          <span className="text-faint">{STATUS_LABEL[live.status]}</span>
        </p>
      </div>
    </Modal>
  );
}

/** Bring origin's commits into a branch. */
export function PullDialog({ project, branch, ahead, behind, onClose }: { project: Project; branch: string; ahead: number; behind: number; onClose: () => void }) {
  const [choice, setChoice] = useAgentChoice(project.id, branch);
  const [conflicts, setConflicts] = useState<string[] | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [res, setRes] = useState<MergeBranchesResponse | null>(null);

  const pull = async (withAgent: boolean) => {
    setBusy(true);
    setError(null);
    try {
      const r = await pullBranch(project.id, {
        branch,
        resolve_with_agent: withAgent,
        ...(withAgent ? { harness: choice.harness, auto_finish: choice.autoFinish } : {}),
      });
      if (r.outcome === "conflicts" && !r.chat) setConflicts(r.conflicts);
      else setRes(r);
    } catch (e) {
      setError(errorMessage(e));
    } finally {
      setBusy(false);
    }
  };

  if (res?.chat) {
    return (
      <AgentStarted
        chat={res.chat}
        autoFinish={choice.autoFinish}
        onClose={onClose}
        what={
          <>
            It is combining <Ref>{branch}</Ref> with what is on origin.
          </>
        }
      />
    );
  }
  if (res) {
    return (
      <Modal
        title="Up to date with origin"
        onClose={onClose}
        footer={
          <>
            <Button variant={ahead ? "ghost" : "primary"} onClick={onClose}>
              Done
            </Button>
            {ahead ? (
              <Button
                variant="primary"
                icon={<IconArrowUp size={14} />}
                onClick={() => {
                  void pushBranch(project.id, branch).catch(() => {});
                  onClose();
                }}
              >
                Push to origin
              </Button>
            ) : null}
          </>
        }
      >
        <p className="flex gap-3 text-sm leading-relaxed text-muted">
          <IconCheckCircle size={18} className="mt-0.5 shrink-0 text-ok" />
          <span>
            <Ref>{branch}</Ref> now has everything from origin{ahead ? ", together with what was only here" : ""}.
          </span>
        </p>
      </Modal>
    );
  }
  return (
    <Modal
      title={`Pull ${branch} from origin`}
      onClose={onClose}
      footer={
        <>
          <Button variant="ghost" onClick={onClose}>
            Cancel
          </Button>
          <Button
            variant="primary"
            busy={busy}
            icon={conflicts ? <IconSparkle size={14} /> : <IconArrowDown size={14} />}
            onClick={() => void pull(!!conflicts)}
          >
            {conflicts ? "Let an agent combine them" : ahead ? "Combine both" : "Pull"}
          </Button>
        </>
      }
    >
      <ErrorLine error={error} />
      {conflicts ? (
        <div className="flex flex-col gap-4">
          <Note>
            Both sides changed the same lines in {count(conflicts.length, "file")}. Nothing has changed yet. An agent can work out how they fit together.
          </Note>
          <ul className="max-h-40 overflow-y-auto rounded-lg bg-black/20 px-3 py-1.5 font-mono text-xs leading-6 text-fg ring-1 ring-inset ring-line">
            {conflicts.map((f) => (
              <li key={f} className="truncate">
                {f}
              </li>
            ))}
          </ul>
          <AgentOptions choice={choice} onChange={setChoice} />
        </div>
      ) : (
        <p className="text-sm leading-relaxed text-muted">
          {ahead ? (
            <>
              Origin has {count(behind, "commit")} that <Ref>{branch}</Ref> here doesn't have, and {count(ahead, "commit")} here {ahead === 1 ? "isn't" : "aren't"} on origin. Turnout
              combines them. If both changed the same lines, you decide what happens next.
            </>
          ) : (
            <>
              Origin has {count(behind, "commit")} that <Ref>{branch}</Ref> here doesn't have yet.
            </>
          )}
        </p>
      )}
    </Modal>
  );
}
