// Git stopped halfway on a branch, usually at conflicts: says so on its line, and hands it to an agent.
import { useState } from "react";
import type { BranchLane, Node, Project } from "../../bindings";
import { errorMessage } from "../../api/client";
import { createBlock, notify } from "../../store/app";
import { isLive } from "../../lib/graph";
import { href, navigate } from "../../lib/router";
import { Button } from "../../components/ui";
import { lastAgent } from "./ChatComposer";
import { finishRequest, unfinishedText } from "./finishMerge";

export function UnfinishedNote({ project, lane, nodes }: { project: Project; lane: BranchLane; nodes: Node[] }) {
  const [busy, setBusy] = useState(false);
  const u = lane.dirty?.unfinished;
  if (!u) return null;
  const changes = href({ name: "code", projectId: project.id, branch: lane.branch, view: "changes" });
  const text = unfinishedText(u);
  // Somebody is already there, quite likely finishing it.
  const working = lane.blocks.some(isLive);
  const node = nodes.find((n) => n.name === lane.dirty!.node_name);
  const away = node ? node.status !== "online" : !lane.dirty!.node_online;

  const finish = async () => {
    setBusy(true);
    const last = [...lane.blocks].sort((a, b) => b.updated_at - a.updated_at)[0];
    try {
      const chat = await createBlock(project.id, finishRequest(u, lane.branch, { harness: last?.harness ?? lastAgent(), node: node?.id }));
      navigate({ name: "block", blockId: chat.id, tab: "session" });
    } catch (e) {
      notify("error", `Finish the merge: ${errorMessage(e)}`);
      setBusy(false);
    }
  };

  return (
    <div data-testid="unfinished" className="flex min-w-0 items-center gap-1.5 text-2xs whitespace-nowrap">
      <a href={changes} data-peek={u.conflicts.length ? `Conflicts in\n${u.conflicts.join("\n")}` : "See the changes"} className="min-w-0 truncate rounded font-medium text-warn underline-offset-2 hover:underline">
        {text}
      </a>
      {working ? (
        <span className="shrink-0 text-muted">a chat is working here</span>
      ) : (
        <Button size="xs" busy={busy} disabled={away} data-peek={away ? `${lane.dirty!.node_name ?? "Its node"} is offline. The unfinished work is in its folder there.` : undefined} onClick={() => void finish()} className="h-5!" aria-label="Let an agent finish it">
          <span className="max-sm:hidden">Let an agent finish it</span>
          <span className="sm:hidden">Finish it</span>
        </Button>
      )}
      <a href={changes} className="shrink-0 rounded px-1 text-muted underline-offset-2 hover:text-fg hover:underline max-sm:hidden">
        {u.conflicts.length ? "See conflicts" : "See changes"}
      </a>
    </div>
  );
}
