// The Changes tab: everything that isn't committed, one file under the other, and committing it.
// An unfinished merge says so here, with the files that still have conflicts.
import type { CSSProperties } from "react";
import type { CodeDiff, CodeEntry, CodeTree } from "../../bindings";
import { api } from "../../api/client";
import { useApp } from "../../store/app";
import { useStore } from "../../store/store";
import { EmptyState, Spinner } from "../../components/ui";
import { agentAtWork, CommitForm, PendingCommitNote, useLane } from "../commit/Commit";
import { hasMarkers } from "./conflicts";
import { FileIcon } from "./FileIcon";
import { PatchList } from "./Patch";
import { LoadError, useSlow, useTouch, type Loaded } from "./parts";
import { SyncNote } from "../../components/SyncNote";
import { baseName, dirName, isUncommitted } from "./tree";
import type { Workspace } from "./workspace";

/** Put a file back as the last commit has it. */
export async function discardChange(ws: Workspace, projectId: string, branch: string, tree: CodeTree, e: CodeEntry) {
  if (e.change === "added") return ws.run([{ op: "delete", path: e.path }]);
  const committed = await api.codeFile(projectId, { branch, commit: tree.commit!.sha }, e.path);
  if (typeof committed.text !== "string") throw new Error("Only text files can be brought back here");
  const now = e.change === "deleted" ? null : await api.codeFile(projectId, { branch }, e.path);
  await ws.run([{ op: "write", path: e.path, text: committed.text, base: now?.hash ?? null }]);
  ws.discard(e.path);
  await ws.load(e.path);
}

export function ChangesPage({
  ws,
  projectId,
  branch,
  tree,
  diff,
  onRetry,
  onOpen,
  onCommitted,
}: {
  ws: Workspace;
  projectId: string;
  branch: string;
  tree?: CodeTree;
  diff: Loaded<CodeDiff>;
  onRetry: () => void;
  /** `file`: the file itself instead of what changed in it. */
  onOpen: (path: string, what: "diff" | "file") => void;
  onCommitted: () => void;
}) {
  const message = useStore(ws.store, (s) => s.message);
  const project = useApp((s) => s.projects?.find((p) => p.id === projectId));
  const lane = useLane(projectId, branch);
  const touch = useTouch();
  const slow = useSlow(!diff.data && !diff.error);
  const unfinished = tree?.uncommitted?.unfinished;
  const files = (tree?.entries ?? []).filter(isUncommitted).length;
  const conflicts = unfinished?.conflicts ?? [];
  const working = agentAtWork(lane);

  // What is on screen is what gets committed: saved, and without conflict markers.
  const beforeCommit = async () => {
    if (!(await ws.flush())) throw new Error("some files could not be saved yet");
    for (const path of conflicts) {
      const file = await api.codeFile(projectId, { branch }, path).catch(() => null);
      if (!file?.text || !hasMarkers(file.text)) continue;
      onOpen(path, "file");
      throw new Error(`${baseName(path)} still has conflicts`);
    }
  };

  if (diff.error && !diff.data) return <LoadError title="Couldn't load the changes" error={diff.error} onRetry={onRetry} />;
  if (tree && !files && !unfinished) return <EmptyState className="p-4 md:p-6" title="Nothing uncommitted" description="Everything on this branch is in a commit." />;
  return (
    <div className="min-h-0 flex-1 overflow-y-auto">
      <SyncNote projectId={projectId} branch={branch} className="px-4 pt-3 text-sm" />
      {lane?.pending_commit ? <PendingCommitNote className="px-4 pt-4 text-sm" projectId={projectId} branch={branch} pending={lane.pending_commit} /> : null}
      <CommitForm
        className="max-w-3xl px-4 pt-4 pb-3"
        projectId={projectId}
        branch={branch}
        message={message}
        onMessage={(message) => ws.set({ message })}
        version={`${tree?.uncommitted?.synced_at ?? 0}`}
        autoSuggest={false}
        unfinished={unfinished}
        working={working}
        blocked={working ? null : !files && !unfinished ? "Nothing to commit." : tree?.locked}
        canPush={!!project?.origin_url}
        beforeCommit={beforeCommit}
        onDone={onCommitted}
        style={{ "--control-h": touch ? "40px" : "28px" } as CSSProperties}
      />
      {conflicts.length ? (
        <section aria-label="Conflicts" className="border-t border-line-soft pb-2 [&>ul]:max-w-3xl">
          <h2 className="flex h-9 items-center px-4 text-xs font-semibold text-fg">Conflicts</h2>
          <ul className="flex flex-col gap-0.5 px-2">
            {conflicts.map((path) => (
              <li key={path}>
                <button type="button" title={path} onClick={() => onOpen(path, "file")} className="flex h-8 w-full items-center gap-1.5 rounded-lg px-2.5 text-left text-sm hover:bg-fg/[0.045] focus-visible:shadow-[inset_0_0_0_1px_var(--color-fg)] pointer-coarse:h-11">
                  <FileIcon path={path} />
                  <span className="shrink-0 text-warn">{baseName(path)}</span>
                  <span className="min-w-0 flex-1 truncate text-xs text-faint">{dirName(path)}</span>
                  <span className="w-4 shrink-0 text-center font-mono text-2xs font-bold text-warn">!</span>
                </button>
              </li>
            ))}
          </ul>
        </section>
      ) : null}
      {diff.data ? (
        diff.data.files.length ? (
          <div className="border-t border-line-soft">
            <PatchList diff={diff.data} onOpen={(f) => onOpen(f.path, "diff")} />
          </div>
        ) : null
      ) : slow ? (
        <p className="flex items-center gap-2 p-4 text-sm text-muted" aria-busy>
          <Spinner /> Loading the changes
        </p>
      ) : null}
    </div>
  );
}
