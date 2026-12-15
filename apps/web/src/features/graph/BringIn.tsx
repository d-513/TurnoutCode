// Commits that others added to a branch on origin: what the lane says about them, and the one action that brings them in.
// Turnout rebases what only it has (never pushed, no merges) and merges anything else; picking the other way is
// remembered for the project by the Hub.
import { useState } from "react";
import type { BranchLane, BringIn, MergeBranchesResponse, Project } from "../../bindings";
import { errorMessage } from "../../api/client";
import { pullBranch, pushBranch } from "../../store/app";
import { Button, ErrorLine, Modal } from "../../components/ui";
import { RadioCards } from "../../components/form";
import { IconCheckCircle } from "../../components/icons";
import { AgentStarted, count, Note, ReconcileOptions, Ref, reconcileWith, useReconcileChoice } from "./Reconcile";

/** "Anna", "Anna and Ben", "Anna and 3 others". */
export function authorsText(authors: string[]): string {
  if (authors.length <= 2) return authors.join(" and ");
  return `${authors[0]} and ${authors.length - 1} others`;
}

/** "3 new commits by Anna"; `short`: "3 new". */
export function incomingText(lane: BranchLane, short = false): string {
  const n = lane.incoming?.commits ?? lane.behind_origin;
  if (short) return `${n} new`;
  const by = lane.incoming?.authors.length ? ` by ${authorsText(lane.incoming.authors)}` : "";
  return `${count(n, "new commit")}${by}`;
}

const WAYS: Record<BringIn, string> = { rebase: "Put this branch's commits on top", merge: "Merge them" };

/** Bring origin's new commits into a branch. */
export function BringInDialog({ project, lane, onClose }: { project: Project; lane: BranchLane; onClose: () => void }) {
  const branch = lane.branch;
  const incoming = lane.incoming;
  const [way, setWay] = useState<BringIn | null>(incoming?.way ?? null);
  const [choice, setChoice] = useReconcileChoice(project.id, branch);
  const [conflicts, setConflicts] = useState<string[] | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [res, setRes] = useState<MergeBranchesResponse | null>(null);
  const own = lane.ahead_origin;

  const go = async (withAgent: boolean) => {
    setBusy(true);
    setError(null);
    try {
      const r = await pullBranch(project.id, {
        branch,
        reconcile: withAgent ? reconcileWith(choice) : null,
        ...(way && way !== incoming?.way ? { way } : {}),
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
        step={{ approve: choice.approve, then: [] }}
        onClose={onClose}
        what={
          <>
            A Reconcile step in &ldquo;{res.chat.title}&rdquo; combines <Ref>{branch}</Ref> with the new commits on origin.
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
            <Button variant={own ? "ghost" : "primary"} onClick={onClose}>
              Done
            </Button>
            {own ? (
              <Button
                variant="primary"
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
            <Ref>{branch}</Ref> now has everything from origin{own ? ", together with what was only here" : ""}.
          </span>
        </p>
      </Modal>
    );
  }

  const n = incoming?.commits ?? lane.behind_origin;
  const who = incoming?.authors.length ? authorsText(incoming.authors) : "Somebody";
  const explain = (w: BringIn) =>
    w === "rebase"
      ? `${count(own, "commit")} made here go after theirs, as if made now. Nobody else has them yet, so nothing is lost elsewhere.`
      : incoming?.can_rebase
        ? "One merge commit joins both. Nothing is rewritten."
        : `One merge commit joins both. Some of the ${count(own, "commit")} here are on origin already or are merges, so they stay as they are.`;
  return (
    <Modal
      title={`Bring new commits into ${branch}`}
      onClose={onClose}
      footer={
        <>
          <Button variant="ghost" onClick={onClose}>
            Cancel
          </Button>
          <Button variant="primary" busy={busy} onClick={() => void go(!!conflicts)}>
            {conflicts ? "Reconcile them" : "Bring in"}
          </Button>
        </>
      }
    >
      <ErrorLine error={error} />
      {conflicts ? (
        <div className="flex flex-col gap-4">
          <Note>
            Both sides changed the same lines in {count(conflicts.length, "file")}. Nothing has changed yet. A Reconcile step in a chat on <Ref>{branch}</Ref> finishes the merge.
          </Note>
          <ul className="max-h-40 overflow-y-auto rounded-lg bg-field px-3 py-1.5 font-mono text-xs leading-6 text-fg outline -outline-offset-1 outline-line">
            {conflicts.map((f) => (
              <li key={f} className="truncate">
                {f}
              </li>
            ))}
          </ul>
          <ReconcileOptions projectId={project.id} branch={branch} choice={choice} onChange={setChoice} />
        </div>
      ) : (
        <div className="flex flex-col gap-4 text-sm leading-relaxed text-muted">
          <p>
            {who} added {count(n, "commit")} to <Ref>{branch}</Ref> on origin.{" "}
            {way ? null : <>Nothing here is missing from origin, so the branch simply moves on.</>}
          </p>
          {way && incoming?.can_rebase ? (
            <>
              <RadioCards
                label="How"
                value={way}
                onChange={setWay}
                options={(["rebase", "merge"] as const).map((w) => ({ value: w, title: WAYS[w], description: explain(w) }))}
              />
              {way !== incoming.way ? <p className="text-xs text-faint">Turnout does it this way in this project from now on.</p> : null}
            </>
          ) : way ? (
            <p>{explain(way)}</p>
          ) : null}
        </div>
      )}
    </Modal>
  );
}
