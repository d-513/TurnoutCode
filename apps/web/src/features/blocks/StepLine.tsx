// The line above the text of a message bar while a step is chosen: what the step works from, in a few words and
// pickers, never a form. The text below stays the user's own words. Without a step, the same place may offer the
// natural next move of the last step (`NextStep`): one click chooses it, typing leaves it be.
import { branchGlyph } from "../../components/BranchName";
import type { ProjectId } from "../../bindings";
import { Picker, type PickerOption } from "../../components/Popover";
import { Button, cx, IconButton } from "../../components/ui";
import { IconX } from "../../components/icons";
import { moveLabel, planOf, STEP_LABEL, type Chosen } from "../../lib/steps";
import { useArtifact, useArtifacts, useArtifactText } from "../artifacts/data";
import { parsePlan } from "../artifacts/plan";
import { fileName } from "./attach";
import { chooseStep, type DraftKey } from "./drafts";

const NONE = "\0none";

export function StepLine({
  projectId,
  draftKey,
  step,
  newest,
  from,
  branches,
  className,
}: {
  projectId: ProjectId;
  draftKey: DraftKey;
  step: Chosen;
  /** The plan a Build or Review works from unless another is picked. */
  newest: string | null;
  /** Where the branch started: what a Review compares with unless another is picked. */
  from: string;
  /** What a Review can compare with. */
  branches: string[];
  className?: string;
}) {
  const set = (patch: Partial<Chosen>) => chooseStep(draftKey, { ...step, ...patch });
  const plan = planOf(step, newest);
  const n = step.problems?.length ?? 0;
  return (
    <div aria-label={`${STEP_LABEL[step.kind]} step`} role="group" className={cx("flex min-w-0 flex-wrap items-center gap-x-1 gap-y-0.5 text-xs leading-5 text-muted", className)}>
      <span className="pr-0.5 font-medium text-fg">{STEP_LABEL[step.kind]}</span>
      {step.kind === "plan" ? (
        <span className="min-w-0 truncate">asks what it needs, then writes a plan in plans/</span>
      ) : step.kind === "orchestrator" ? (
        <span className="min-w-0 truncate">delegates heavy work to subagents and returns quickly</span>
      ) : step.kind === "fix" ? (
        <>
          <span>{n === 1 ? "the problem the review found" : `the ${n} problems the review found`}, decisions in</span>
          <PlanChoice projectId={projectId} plan={plan} onChange={(p) => set({ plan: p })} />
        </>
      ) : (
        <>
          {step.kind === "review" ? <span>against</span> : null}
          <PlanChoice projectId={projectId} plan={plan} onChange={(p) => set({ plan: p })} />
          {step.kind === "build" && plan ? <Progress projectId={projectId} path={plan} /> : null}
          {step.kind === "review" ? (
            <>
              <span>since</span>
              <Picker
                label="Compare with"
                mono
                value={step.base ?? NONE}
                display={step.base ?? from}
                icon={branchGlyph(12)}
                options={[{ value: NONE, label: from, hint: "Where this branch started", icon: branchGlyph(13) }, ...branches.filter((b) => b !== from).map((b) => ({ value: b, label: b, icon: branchGlyph(13) }))]}
                searchable={branches.length > 8}
                onChange={(v) => set({ base: v === NONE ? undefined : v })}
              />
            </>
          ) : null}
        </>
      )}
      <IconButton label="No step" size="xs" tooltip={false} className="ml-auto text-faint" onClick={() => chooseStep(draftKey, null)}>
        <IconX size={12} />
      </IconButton>
    </div>
  );
}

/** Which plan: the project's plans, newest first, or none (what was agreed in the chat). */
function PlanChoice({ projectId, plan, onChange }: { projectId: ProjectId; plan: string | null; onChange: (p: string | null) => void }) {
  const files = useArtifacts(projectId).list?.files;
  const plans = (files ?? []).filter((f) => f.kind === "plan").sort((a, b) => b.updated_at - a.updated_at);
  const title = (path: string) => plans.find((p) => p.path === path)?.title || fileName(path);
  const options: PickerOption<string>[] = [
    { value: NONE, label: "No plan", hint: "What was agreed in this chat" },
    ...plans.map((p) => ({ value: p.path, label: p.title || fileName(p.path), hint: p.path })),
  ];
  return (
    <Picker
      label="Plan"
      value={plan ?? NONE}
      display={plan ? title(plan) : "no plan"}
      options={plan && !plans.some((p) => p.path === plan) ? [...options, { value: plan, label: fileName(plan), hint: plan }] : options}
      searchable={plans.length > 8}
      onChange={(v) => onChange(v === NONE ? null : v)}
    />
  );
}

/** How far the plan is: its ticked points. */
export function Progress({ projectId, path, className }: { projectId: ProjectId; path: string; className?: string }) {
  const { done, total } = usePlanPoints(projectId, path);
  if (!total) return null;
  return <span className={cx("tabular-nums", className)}>{`${done}/${total} done`}</span>;
}

/** The points of a plan in the artifacts, as it is now. */
export function usePlanPoints(projectId: ProjectId, path: string | null): { title: string | null; done: number; total: number } {
  const a = useArtifact(projectId, path);
  const { text } = useArtifactText(projectId, a);
  const p = text === undefined ? null : parsePlan(text);
  return { title: a?.title ?? null, done: p?.done ?? 0, total: p?.total ?? 0 };
}

/** The last step's next move, offered while the bar is empty. */
export function NextStep({ move, onChoose, className }: { move: Chosen; onChoose: () => void; className?: string }) {
  return (
    <div className={cx("flex min-w-0 items-center gap-1 text-xs leading-5 text-faint", className)}>
      <span>Next</span>
      <Button variant="ghost" size="xs" className="text-fg" onClick={onChoose}>
        {moveLabel(move)}
      </Button>
    </div>
  );
}
