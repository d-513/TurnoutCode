// A branch started from another one that went into main as other commits (squashed or rebased): it still carries the
// old commits. "Move onto main" puts only its own commits on main (`git rebase --onto`); conflicts go to an agent.
import { useState } from "react";
import type { BranchLane, MergeBranchesResponse, Project } from "../../bindings";
import { errorMessage } from "../../api/client";
import { restackBranch } from "../../store/app";
import { Button, ErrorLine, Modal } from "../../components/ui";
import { AgentOptions, AgentStarted, count, Ref, useAgentChoice } from "./Reconcile";

export function RestackDialog({ project, lane, onClose }: { project: Project; lane: BranchLane; onClose: () => void }) {
  const r = lane.restack!;
  const [choice, setChoice] = useAgentChoice(project.id, lane.branch);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [res, setRes] = useState<MergeBranchesResponse | null>(null);

  if (res?.chat) {
    return (
      <AgentStarted
        chat={res.chat}
        autoFinish={false}
        onClose={onClose}
        what={
          <>
            Some of the commits of <Ref>{lane.branch}</Ref> clash with <Ref>{r.onto}</Ref>. The agent moves them and resolves that.
          </>
        }
      />
    );
  }
  const go = async () => {
    setBusy(true);
    setError(null);
    try {
      const out = await restackBranch(project.id, { branch: lane.branch, harness: choice.harness });
      if (out.chat) setRes(out);
      else onClose();
    } catch (e) {
      setError(errorMessage(e));
    } finally {
      setBusy(false);
    }
  };
  return (
    <Modal
      title={`Move ${lane.branch} onto ${r.onto}`}
      onClose={onClose}
      footer={
        <>
          <Button variant="ghost" onClick={onClose}>
            Cancel
          </Button>
          <Button variant="primary" busy={busy} onClick={() => void go()}>
            Move
          </Button>
        </>
      }
    >
      <ErrorLine error={error} />
      <div className="flex flex-col gap-4 text-sm leading-relaxed text-muted">
        <p>
          <Ref>{lane.branch}</Ref> was started from <Ref>{r.parent}</Ref>, which went into <Ref>{r.onto}</Ref> as other commits. Its own {count(r.commits, "commit")}{" "}
          {r.commits === 1 ? "goes" : "go"} on top of <Ref>{r.onto}</Ref>, without the old ones of <Ref>{r.parent}</Ref>.
        </p>
        <p>If they clash with what changed there, an agent does it in the branch&apos;s folder:</p>
        <AgentOptions choice={choice} onChange={setChoice} finish={false} />
      </div>
    </Modal>
  );
}
