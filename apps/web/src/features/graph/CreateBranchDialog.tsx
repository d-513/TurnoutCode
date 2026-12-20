// Create a branch without starting a chat on it.
import { useState, type FormEvent } from "react";
import type { BranchLane, Project } from "../../bindings";
import { errorMessage } from "../../api/client";
import { createBranch } from "../../store/app";
import { Button, Modal } from "../../components/ui";
import { Field, TextField } from "../../components/form";
import { Picker, type PickerOption } from "../../components/Popover";
import { IconBranch } from "../../components/icons";
import { normalizeBranchName } from "./ChatComposer";

/** Why `raw` can't be a new branch, or null. Empty is not an error yet, just not ready. */
export function branchNameProblem(raw: string, existing: ReadonlySet<string>): string | null {
  if (!raw.trim()) return null;
  const name = normalizeBranchName(raw);
  if (!name) return "Use letters or numbers in the name.";
  if (existing.has(name)) return `There is already a branch called ${name}.`;
  // Git keeps branches in folders: `feat` and `feat/x` can't both exist.
  const inside = [...existing].find((b) => b.startsWith(`${name}/`) || name.startsWith(`${b}/`));
  return inside ? `This name clashes with ${inside}. Pick one that doesn't start the same way.` : null;
}

export function CreateBranchDialog({
  project,
  from: initialFrom,
  options,
  taken,
  onClose,
  onCreated,
}: {
  project: Project;
  from: string;
  /** Branches it can start from. */
  options: PickerOption<string>[];
  /** Every branch there is, archived ones too: a new name can't be any of them. */
  taken: string[];
  onClose: () => void;
  onCreated: (lane: BranchLane) => void;
}) {
  const [raw, setRaw] = useState("");
  const [from, setFrom] = useState(initialFrom);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const name = normalizeBranchName(raw);
  const problem = branchNameProblem(raw, new Set(taken));
  const ready = !!name && !problem;

  const submit = async (e: FormEvent) => {
    e.preventDefault();
    if (!ready || busy) return;
    setBusy(true);
    setError(null);
    try {
      const lane = await createBranch(project.id, { name, from });
      onCreated(lane);
      onClose();
    } catch (err) {
      setError(errorMessage(err));
      setBusy(false);
    }
  };

  return (
    <Modal
      title="New branch"
      onClose={onClose}
      footer={
        <>
          <Button variant="ghost" onClick={onClose}>
            Cancel
          </Button>
          <Button variant="primary" type="submit" form="new-branch" busy={busy} disabled={!ready}>
            Create branch
          </Button>
        </>
      }
    >
      <form id="new-branch" onSubmit={(e) => void submit(e)}>
        <Field
          label="Name"
          error={problem ?? error}
          hint={ready && name !== raw ? <>Will be created as <span className="font-mono text-fg">{name}</span></> : "For example fix/login or feat/search."}
        >
          <TextField mono autoFocus value={raw} onValue={(v) => { setRaw(v); setError(null); }} placeholder="feat/search" />
        </Field>
        <Field label="Starts from" hint="Has everything that is committed there now.">
          {(id) => <Picker id={id} label="Starts from" variant="field" mono icon={<IconBranch size={13} />} value={from} options={options} searchable onChange={setFrom} className="w-full" />}
        </Field>
      </form>
    </Modal>
  );
}
