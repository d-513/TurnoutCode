// The step of the message being written: normally none. Shown quietly at the start of the bar.
// A new chat can also be a task: a Build step that Turnout keeps at work (`task`).
import { Picker } from "../../components/Popover";
import { cx } from "../../components/ui";
import { STEPS, type UserStep } from "../../lib/steps";
import { chooseStep, useDraft, type DraftKey } from "./drafts";

export function StepPicker({
  draftKey,
  plan,
  disabled,
  task,
}: {
  draftKey: DraftKey;
  plan?: string | null;
  disabled?: boolean;
  /** Only where a chat is started. */
  task?: { on: boolean; set: (on: boolean) => void };
}) {
  const { step } = useDraft(draftKey);
  const options = [
    { value: "" as const, label: "No step", hint: "A plain message" },
    ...STEPS.map((s) => ({ value: s.kind, label: s.label, hint: s.kind === "build" && plan ? `${s.hint}. Attaches ${plan}` : s.hint })),
    ...(task ? [{ value: "task" as const, label: "Task", hint: "Build on a new branch until Turnout's check passes, round by round" }] : []),
  ];
  const value = task?.on ? "task" : (step ?? "");
  const shown = task?.on ? "Task" : step ? STEPS.find((s) => s.kind === step)!.label : "Step";
  return (
    <Picker<UserStep | "task" | "">
      label="Step"
      value={value}
      display={<span className={cx(!step && !task?.on && "text-faint")}>{shown}</span>}
      options={options}
      disabled={disabled}
      onChange={(v) => {
        task?.set(v === "task");
        chooseStep(draftKey, v === "task" ? "build" : v || null, plan);
      }}
    />
  );
}
