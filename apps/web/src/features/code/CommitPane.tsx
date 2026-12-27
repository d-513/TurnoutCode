// One commit: who made it, when, its message, and everything it changed. Opened from the timeline.
import { useState } from "react";
import { api } from "../../api/client";
import { relativeTime } from "../../lib/format";
import { Spinner } from "../../components/ui";
import { LoadError, useLoad } from "./parts";
import { PatchList } from "./Patch";

export function CommitPane({ projectId, sha }: { projectId: string; sha: string }) {
  const [rev, setRev] = useState(0);
  const diff = useLoad(sha, rev, () => api.codeDiff(projectId, { branch: "", commit: sha }));
  if (diff.error) return <LoadError title="Couldn't load this commit" error={diff.error} onRetry={() => setRev((r) => r + 1)} />;
  if (!diff.data) {
    return (
      <div className="grid h-full place-items-center">
        <Spinner />
      </div>
    );
  }
  const c = diff.data.commit;
  return (
    <div className="h-full overflow-auto" data-testid="commit-pane">
      {c ? (
        <header className="border-b border-line-soft bg-pane/60 px-5 py-4">
          <h2 className="text-sm font-semibold text-pretty text-fg">{c.subject}</h2>
          <p className="mt-1 text-xs text-muted">
            {c.author}, {relativeTime(c.committed_at)}, <span className="font-mono">{c.sha.slice(0, 10)}</span>
            {c.parents.length > 1 ? `, merges ${c.parents.length - 1} other line${c.parents.length > 2 ? "s" : ""}` : ""}
          </p>
          {c.body ? <p className="mt-2 max-w-[47rem] text-sm whitespace-pre-wrap text-muted">{c.body}</p> : null}
        </header>
      ) : null}
      <PatchList diff={diff.data} />
    </div>
  );
}
