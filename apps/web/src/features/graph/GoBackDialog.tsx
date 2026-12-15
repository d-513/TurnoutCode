// "Go back to…": where a branch was before it moved other than forward. Going back puts the commit
// and the uncommitted work of that moment back, and is itself a point to go back to.
import { useEffect, useState } from "react";
import type { Project, UndoPoint, UndoReason } from "../../bindings";
import { api } from "../../api/client";
import { relativeTime } from "../../lib/format";
import { goBack } from "../../store/app";
import { Button, Modal, Spinner } from "../../components/ui";

const MOVED: Record<UndoReason, string> = {
  rewritten: "Rewritten",
  went_back: "Before going back",
  rewound: "Before going back to a message",
  deleted: "Before it was deleted",
  rewritten_on_origin: "Rewritten on origin",
  took_theirs: "Before taking origin's",
  replayed: "Before putting it on top of origin",
  replaced_on_origin: "Replaced on origin by a push",
  rebased: "Before a rebase",
};

const commits = (n: number) => `${n} commit${n === 1 ? "" : "s"}`;

/** What going back to `p` does, in words. */
export function effect(p: UndoPoint): string {
  const parts: string[] = [];
  if (p.brings_back) parts.push(`brings back ${commits(p.brings_back)}`);
  if (p.drops) parts.push(`takes off ${commits(p.drops)}`);
  if (p.files) parts.push(`puts back ${p.files} uncommitted file${p.files === 1 ? "" : "s"}`);
  if (!parts.length) return "Changes nothing";
  const s = parts.join(", ");
  return s[0].toUpperCase() + s.slice(1);
}

export function GoBackDialog({ project, branch, onClose }: { project: Project; branch: string; onClose: () => void }) {
  const [points, setPoints] = useState<UndoPoint[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState<string | null>(null);
  useEffect(() => {
    api.undoPoints(project.id, branch).then(setPoints, (e) => setError(String(e?.message ?? e)));
  }, [project.id, branch]);

  return (
    <Modal
      title={`Go back on ${branch}`}
      description="Where the branch was before it moved other than forward, kept for 30 days. Going back puts its commits and uncommitted changes back; where it is now is kept too."
      onClose={onClose}
      footer={
        <Button variant="ghost" onClick={onClose}>
          Close
        </Button>
      }
    >
      {error ? (
        <p className="text-sm text-err">{error}</p>
      ) : !points ? (
        <Spinner />
      ) : !points.length ? (
        <p className="text-sm text-muted">Nothing to go back to: {branch} has only moved forward in the last 30 days.</p>
      ) : (
        <ul className="divide-y divide-line">
          {points.map((p) => (
            <li key={p.id} className="flex items-center gap-3 py-2.5">
              <div className="min-w-0 flex-1">
                <p className="text-sm text-fg">
                  {MOVED[p.reason]}
                  {p.by ? <span className="text-muted"> by {p.by}</span> : null}
                  <span className="text-faint"> · {relativeTime(p.at)}</span>
                </p>
                <p className="truncate text-xs text-muted">
                  <code className="font-mono">{p.commit.sha.slice(0, 7)}</code> {p.commit.subject}
                </p>
                <p className="text-xs text-faint">{effect(p)}</p>
              </div>
              <Button
                variant="secondary"
                busy={busy === p.id}
                disabled={!!busy}
                onClick={() => {
                  setBusy(p.id);
                  goBack(project.id, branch, p.id).then(
                    (next) => {
                      setPoints(next);
                      setBusy(null);
                    },
                    () => setBusy(null),
                  );
                }}
              >
                Go back
              </Button>
            </li>
          ))}
        </ul>
      )}
    </Modal>
  );
}
