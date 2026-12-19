// The step of the message being written: normally none. Shown quietly at the start of the bar; what the step works
// from is the line above the text (`StepLine`). A new chat can also be a task: a Build step that Turnout keeps at work.
import { Picker } from "../../components/Popover";
import { cx } from "../../components/ui";
import { STEP_LABEL, STEPS, type Chosen, type UserStep } from "../../lib/steps";
import { chooseStep, useDraft, type DraftKey } from "./drafts";

export function StepPicker({
  draftKey,
  fix,
  disabled,
  task,
}: {
  draftKey: DraftKey;
  /** The last review's problems: Fix is on offer. */
  fix?: Chosen | null;
  disabled?: boolean;
  /** Only where a chat is started. */
  task?: { on: boolean; set: (on: boolean) => void };
}) {
  const { step } = useDraft(draftKey);
  const options = [
    { value: "" as const, label: "No step", hint: "A plain message" },
    ...STEPS.filter((s) => s.kind !== "fix" || fix).map((s) => ({ value: s.kind, label: s.label, hint: s.hint })),
    ...(task ? [{ value: "task" as const, label: "Task", hint: "Build on a new branch until Turnout's check passes, round by round" }] : []),
  ];
  const value = task?.on ? "task" : (step?.kind ?? "");
  const shown = task?.on ? "Task" : step ? STEP_LABEL[step.kind] : "Step";
  return (
    <Picker<UserStep | "task" | "">
      label="Step"
      value={value}
      display={<span className={cx(!step && !task?.on && "text-faint")}>{shown}</span>}
      options={options}
      disabled={disabled}
      onChange={(v) => {
        task?.set(v === "task");
        const kind = v === "task" ? "build" : v;
        chooseStep(draftKey, !kind ? null : kind === "fix" && fix ? fix : { kind });
      }}
    />
  );
}
