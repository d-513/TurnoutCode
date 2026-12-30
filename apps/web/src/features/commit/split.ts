// "Split into N commits": a chat on the branch that commits the uncommitted work as several commits.
import type { BranchLane, CommitGroup, CreateBlockRequest, HarnessKind } from "../../bindings";
import { DEFAULT_EFFORT } from "../../lib/format";

/** What the agent is told: the commits, in order, and that the code stays as it is. */
export function splitPrompt(groups: CommitGroup[]): string {
  const list = groups.map((g, i) => `${i + 1}. ${g.message}\n   Files: ${g.files.map((f) => `\`${f}\``).join(", ")}`).join("\n");
  return (
    `Commit the uncommitted changes on this branch as ${groups.length} separate commits, in this order:\n\n${list}\n\n` +
    "Don't change any code: only stage and commit. Where a file has parts of several of these, stage those parts " +
    "separately (for example with `git add -p`). Adjust a message if what you find is different, keep each one in the " +
    "style of the repository's history, and commit everything that is left to the commit it belongs to. " +
    "End with `git log --oneline` of the new commits."
  );
}

/** The chat that does it, with the agent of the branch's latest chat unless one is given. */
export function splitRequest(lane: BranchLane, groups: CommitGroup[], agent: HarnessKind | null): CreateBlockRequest {
  const last = [...lane.blocks].sort((a, b) => b.created_at - a.created_at)[0];
  return {
    title: `Split into ${groups.length} commits`,
    branch: lane.branch,
    parent_branch: null,
    harness: agent ?? last?.harness ?? "claude_code",
    permission_mode: null,
    effort: last?.effort ?? DEFAULT_EFFORT,
    target_node_id: null,
    prompt: splitPrompt(groups),
    attachments: [],
    step: null,
    task: null,
    depends_on: [],
  };
}
