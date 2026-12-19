// A task on the chat track: which round a message starts, and where the task is at the end.
import { useState } from "react";
import type { Block, Round, Task } from "../../bindings";
import { taskAction } from "../../store/app";
import { href } from "../../lib/router";
import { harnessLabel } from "../../lib/format";
import { roundFacts, taskState } from "../../lib/tasks";
import { Button, ButtonLink } from "../../components/ui";
import { Gate, Mark, Stop } from "../blocks/EventStream";
import { openArtifact } from "../blocks/Attachments";
import { Markdown } from "../blocks/Markdown";
import { BranchName } from "../../components/BranchName";

/** Above a message that starts a round: "Round 2 of 3 · check failed · committed 1a2b3c4". */
export function RoundLabel({ round, limit }: { round: Round; limit: number }) {
  const facts = roundFacts(round);
  return (
    <p className="text-xs leading-6 text-muted">
      <span className="font-medium text-fg">
        {round.automatic ? "Turnout · " : "Task · "}Round {round.round} of{" "}
        {Math.max(limit, round.round)}
      </span>
      {facts.map((f) => (
        <span key={f}> · {f}</span>
      ))}
    </p>
  );
}

/** The end of the track: what the task waits for, or how it ended. */
export function TaskEnd({ block, task }: { block: Block; task: Task }) {
  const last = task.rounds[task.rounds.length - 1];
  if (task.state === "needs_you") return <TaskGate block={block} task={task} />;
  if (task.state === "reviewing" && last?.reviewer_block) {
    return (
      <Line>
        {last.reviewer ? harnessLabel(last.reviewer) : "A reviewer"} reviews
        round {task.round}, without the conversation.{" "}
        <a
          href={href({
            name: "block",
            blockId: last.reviewer_block,
            tab: "session",
          })}
          className="text-fg underline underline-offset-2"
        >
          Open the review
        </a>
      </Line>
    );
  }
  if (task.state === "checking")
    return <Line>Turnout checks round {task.round}.</Line>;
  if (task.state !== "done") return null;
  return (
    <div className="text-sm leading-6">
      <Mark>
        <Stop className="bg-ok" />
      </Mark>
      <p className="font-medium text-fg">{taskState(task)}</p>
      <p className="text-muted">
        {task.has_check === false ? "There is no check in this repo. " : ""}
        <BranchName inline name={block.branch} size={13} className="text-[0.92em]" /> is ready to merge.
        {task.report ? (
          <>
            {" "}
            <button
              type="button"
              className="text-fg underline underline-offset-2"
              onClick={() => openArtifact(block.id, task.report!)}
            >
              Read the report
            </button>
            .
          </>
        ) : null}
      </p>
      {task.trial ? <TrialLink block={block} task={task} /> : null}
    </div>
  );
}

function Line({ children }: { children: React.ReactNode }) {
  return (
    <p className="text-[13px] leading-6 text-muted">
      <Mark>
        <Stop className="border border-faint bg-bg" />
      </Mark>
      {children}
    </p>
  );
}

function TrialLink({ block, task }: { block: Block; task: Task }) {
  const t = task.trial!;
  return (
    <p className="mt-1 text-muted">
      Try {t.index} of {t.of}.{" "}
      <a
        href={href({
          name: "trial",
          projectId: block.project_id,
          trialId: t.id,
        })}
        className="text-fg underline underline-offset-2"
      >
        Compare the tries
      </a>
    </p>
  );
}

function TaskGate({ block, task }: { block: Block; task: Task }) {
  const [busy, setBusy] = useState<"continue" | "finish" | null>(null);
  const act = async (a: "continue" | "finish") => {
    setBusy(a);
    await taskAction(block.id, { action: a }).catch(() => {});
    setBusy(null);
  };
  const stopped = block.status === "stopped" || block.status === "failed";
  return (
    <Gate
      label="Needs you"
      title={task.why ?? "The task stopped."}
      actions={
        <>
          <Button
            variant="primary"
            busy={busy === "continue"}
            disabled={!!busy}
            onClick={() => void act("continue")}
          >
            One more round
          </Button>
          <Button
            variant="ghost"
            busy={busy === "finish"}
            disabled={!!busy}
            onClick={() => void act("finish")}
          >
            Accept as it is
          </Button>
          {task.trial ? (
            <ButtonLink
              variant="ghost"
              href={href({
                name: "trial",
                projectId: block.project_id,
                trialId: task.trial.id,
              })}
            >
              Compare the tries
            </ButtonLink>
          ) : null}
        </>
      }
    >
      {task.open.length ? (
        <>
          <p className="mt-2 text-sm text-muted">Still open:</p>
          <ol className="mt-1 list-decimal space-y-1 pl-5 text-sm text-muted">
            {task.open.map((o, i) => (
              <li key={i} className="wrap-anywhere">
                <Markdown text={o} />
              </li>
            ))}
          </ol>
        </>
      ) : null}
      <p className="mt-2 text-[13px] leading-5 text-faint">
        {stopped
          ? "Or write below: your message starts another round."
          : "Or write below what to do: your message starts another round."}
      </p>
    </Gate>
  );
}
