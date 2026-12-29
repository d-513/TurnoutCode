// What a step came to, on the track after its turn (`lib/steps.ts::stepOutcomes`), with the natural next move on the
// last one: a plan → Build this plan, a build → Review, a review's problems → Fix them. A review's verdict is already
// drawn (`Verdict`), so after it only the move is added.
import type { BlockId, ProjectId } from "../../bindings";
import { Button } from "../../components/ui";
import { IconMilestone } from "../../components/icons";
import { moveLabel, type Chosen, type Outcome } from "../../lib/steps";
import { openArtifact } from "./Attachments";
import { fileName } from "./attach";
import { chooseStep } from "./drafts";
import { Mark } from "./EventStream";
import { usePlanPoints } from "./StepLine";

/** One click chooses the move in the message bar, which takes the focus; typing there leaves it as it is. */
export function chooseNext(blockId: BlockId, move: Chosen) {
  chooseStep(blockId, move);
  document.querySelector<HTMLTextAreaElement>("[data-message-bar] textarea")?.focus();
}

export function StepResult({ projectId, blockId, outcome: o }: { projectId: ProjectId; blockId: BlockId; outcome: Outcome }) {
  const { title, done, total } = usePlanPoints(projectId, o.plan);
  const move = o.latest && o.next ? o.next : null;
  const next = move ? (
    <Button size="sm" onClick={() => chooseNext(blockId, move)}>
      {moveLabel(move)}
    </Button>
  ) : null;
  if (o.kind === "review") return next ? <div className="flex">{next}</div> : null;
  const name = o.plan ? title || fileName(o.plan) : null;
  // How far the plan is, as it is now. Turnout's check has its own line just above.
  const points = !total ? null : o.kind === "plan" ? (total === 1 ? "1 point" : `${total} points`) : `${done} of ${total} points done`;
  const head = o.kind === "plan" ? `Plan: ${name}` : `${o.kind === "fix" ? "Fixed" : "Built"}${name ? `: ${name}` : ""}`;
  return (
    <div className="rounded-[14px] border border-line bg-pane/75 px-3.5 py-2.5 text-[12.5px] leading-[1.55] shadow-card" aria-label="Step result">
      <p className="flex items-center gap-2 font-medium wrap-anywhere text-fg">
        <Mark className="text-faint">
          <IconMilestone size={13} />
        </Mark>
        <span>{head}</span>
      </p>
      {points ? <p className="mt-0.5 pl-5 text-muted">{points}</p> : null}
      {o.plan || next ? (
        <div className="mt-2 flex flex-wrap items-center gap-2 pl-5">
          {o.plan ? (
            <Button size="sm" variant="ghost" className="-ml-2.5" onClick={() => openArtifact(blockId, o.plan!)}>
              Open the plan
            </Button>
          ) : null}
          {next}
        </div>
      ) : null}
    </div>
  );
}
