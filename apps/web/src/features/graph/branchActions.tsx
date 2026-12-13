// Everything you can do with a branch, in one place: the same menu opens from its name on the
// timeline and from the All branches panel. Also hosts the dialogs those actions open.
import { useState, type ReactNode } from "react";
import type { BranchGraph, BranchLane, Node, PrAction, Project } from "../../bindings";
import { isMerged } from "../../lib/graphLayout";
import { isQuarantineBranch } from "../../lib/format";
import { navigate } from "../../lib/router";
import { forceUnlock, prAction, pushBranch } from "../../store/app";
import { Button, Modal, type MenuItem } from "../../components/ui";
import { IconArrowDown, IconArrowUp, IconBranch, IconChat, IconCode, IconGraph, IconMerge, IconPR, IconReview, IconUncommitted, IconUnlock, IconWrench } from "../../components/icons";
import { availablePrActions, prCandidate } from "../projects/PrActions";
import { branchOptions } from "./ChatComposer";
import { CreateBranchDialog } from "./CreateBranchDialog";
import { MergeDialog } from "./MergeDialog";
import { PullDialog } from "./Reconcile";

/** Only origin has it: the Hub makes its own copy when something starts on the branch. */
export const onlyOnOrigin = (l: BranchLane) => l.on_hub === false && !!l.on_origin;

export interface BranchActions {
  items: (lane: BranchLane, o?: { onShow?: () => void }) => MenuItem[];
  /** Branch it would be merged into, or null when there is nothing to merge. */
  mergeTarget: (lane: BranchLane) => string | null;
  canPush: (lane: BranchLane) => boolean;
  merge: (head: string, base: string) => void;
  create: (from?: string) => void;
  pull: (lane: BranchLane) => void;
  push: (lane: BranchLane) => void;
  dialogs: ReactNode;
}

type Open = { kind: "merge"; head: string; base: string } | { kind: "create"; from: string } | { kind: "pull"; lane: BranchLane } | { kind: "unlock"; lane: BranchLane };

export function useBranchActions({
  project,
  graph,
  nodes,
  onNewChat,
  onCreated,
}: {
  project: Project;
  graph: BranchGraph;
  nodes: Node[];
  onNewChat: (branch: string) => void;
  onCreated: (branch: string) => void;
}): BranchActions {
  const [open, setOpen] = useState<Open | null>(null);
  const close = () => setOpen(null);
  // A branch whose first chat hasn't started yet exists only as a lane.
  const listed = graph.branches ? new Set(graph.branches) : null;
  const inRepo = (l: BranchLane) => l.on_hub || l.on_origin || (l.on_hub === undefined && (!listed || listed.has(l.branch)));
  const real = graph.lanes.filter(inRepo).map((l) => l.branch);
  const names = [...new Set([project.default_branch, ...real])];
  const isDefault = (l: BranchLane) => l.branch === project.default_branch;

  const targetOf = (l: BranchLane) => {
    if (isQuarantineBranch(l.branch)) return l.branch.replace(/-offline-[^/]+$/, "");
    const p = l.parent_branch;
    return p && p !== l.branch && names.includes(p) ? p : project.default_branch;
  };
  const mergeTarget = (l: BranchLane) => (isDefault(l) || !inRepo(l) || isMerged(l) ? null : targetOf(l));
  const canPush = (l: BranchLane) => !!project.origin_url && !!inRepo(l) && !onlyOnOrigin(l) && l.behind_origin <= 0 && (!l.on_origin || l.ahead_origin > 0);
  const push = (l: BranchLane) => void pushBranch(project.id, l.branch).catch(() => {});
  const merge = (head: string, base: string) => setOpen({ kind: "merge", head, base });
  const pull = (lane: BranchLane) => setOpen({ kind: "pull", lane });
  const create = (from = project.default_branch) => setOpen({ kind: "create", from });
  const onPr = (action: PrAction, label: string) =>
    void prAction(project.id, action, label)
      .then((chat) => navigate({ name: "block", blockId: chat.id, tab: "session" }))
      .catch(() => {});

  const items: BranchActions["items"] = (l, o = {}) => {
    const size = 14;
    const target = targetOf(l);
    const out: MenuItem[] = [];
    if (o.onShow) out.push({ label: "Show on the timeline", icon: <IconGraph size={size} />, onSelect: o.onShow });
    out.push({ label: "New chat", icon: <IconChat size={size} />, onSelect: () => onNewChat(l.branch) });
    if (inRepo(l)) {
      out.push({ label: "New branch from here…", icon: <IconBranch size={size} />, onSelect: () => create(l.branch) });
      out.push({
        label: "Browse code",
        icon: <IconCode size={size} />,
        onSelect: () => navigate({ name: "code", projectId: project.id, branch: l.branch, version: onlyOnOrigin(l) ? "origin" : undefined }),
      });
    }
    if (l.dirty?.files) {
      out.push({
        label: "See uncommitted changes",
        icon: <IconUncommitted size={size} />,
        onSelect: () => navigate({ name: "code", projectId: project.id, branch: l.branch, view: "changes" }),
      });
    }
    if (inRepo(l)) {
      out.push("separator");
      if (isDefault(l)) {
        const other = names.find((b) => b !== l.branch);
        out.push({ label: "Merge a branch into this…", icon: <IconMerge size={size} />, disabled: !other, onSelect: () => merge(other!, l.branch) });
      } else {
        if (!isMerged(l)) out.push({ label: `Merge into ${target}…`, icon: <IconMerge size={size} />, onSelect: () => merge(l.branch, target) });
        out.push({ label: `Update from ${target}…`, icon: <IconArrowDown size={size} />, onSelect: () => merge(target, l.branch) });
      }
      if (project.origin_url && !onlyOnOrigin(l)) {
        const diverged = l.behind_origin > 0;
        if (diverged) out.push({ label: "Pull from origin…", icon: <IconArrowDown size={size} />, onSelect: () => pull(l) });
        out.push({
          label: diverged ? "Push to origin (pull first)" : l.on_origin === false ? "Publish to origin" : "Push to origin",
          icon: <IconArrowUp size={size} />,
          disabled: !canPush(l),
          onSelect: () => push(l),
        });
      }
    }
    const prs = isDefault(l) || isMerged(l) || !project.github_owner ? [] : availablePrActions(l);
    if (prs.length) out.push("separator");
    if (prs.includes("push")) {
      out.push({
        label: "Open pull request",
        icon: <IconPR size={size} />,
        onSelect: () => void prAction(project.id, { push_and_open: { block_id: prCandidate(l)!.id, draft: false } }, "Open pull request").catch(() => {}),
      });
    }
    if (prs.includes("reviews")) {
      const n = l.pr!.unresolved_cnt;
      out.push({ label: `Address ${n} review${n === 1 ? "" : "s"}`, icon: <IconReview size={size} />, onSelect: () => onPr({ address_reviews: { pr_number: l.pr!.pr_number } }, "Address reviews") });
    }
    if (prs.includes("ci")) out.push({ label: "Fix CI", icon: <IconWrench size={size} />, onSelect: () => onPr({ fix_ci: { pr_number: l.pr!.pr_number } }, "Fix CI") });
    if (l.lease?.holder_node_id) {
      out.push("separator");
      out.push({ label: "Force unlock…", icon: <IconUnlock size={size} />, onSelect: () => setOpen({ kind: "unlock", lane: l }) });
    }
    return out;
  };

  const dialogs =
    open?.kind === "merge" ? (
      <MergeDialog project={project} head={open.head} base={open.base} branches={names} onClose={close} />
    ) : open?.kind === "create" ? (
      <CreateBranchDialog project={project} from={open.from} options={branchOptions(names, graph.lanes)} onClose={close} onCreated={(l) => onCreated(l.branch)} />
    ) : open?.kind === "pull" ? (
      <PullDialog project={project} branch={open.lane.branch} ahead={open.lane.ahead_origin} behind={open.lane.behind_origin} onClose={close} />
    ) : open?.kind === "unlock" && open.lane.lease ? (
      <UnlockModal projectId={project.id} lane={open.lane} node={nodes.find((n) => n.id === open.lane.lease!.holder_node_id)?.name} onClose={close} />
    ) : null;

  return { items, mergeTarget, canPush, merge, create, pull, push, dialogs };
}

function UnlockModal({ projectId, lane, node, onClose }: { projectId: string; lane: BranchLane; node?: string; onClose: () => void }) {
  const [busy, setBusy] = useState(false);
  return (
    <Modal
      title={`Force unlock ${lane.branch}?`}
      onClose={onClose}
      footer={
        <>
          <Button variant="ghost" onClick={onClose}>
            Cancel
          </Button>
          <Button
            variant="danger"
            busy={busy}
            onClick={async () => {
              setBusy(true);
              await forceUnlock(projectId, lane.branch).catch(() => {});
              setBusy(false);
              onClose();
            }}
          >
            Force unlock
          </Button>
        </>
      }
    >
      <p className="text-sm leading-relaxed text-muted">
        {lane.branch} is checked out on <span className="text-fg">{node ?? lane.lease!.holder_node_id}</span>. Unlocking lets another node continue from the last
        synced state. Use it when that node is gone for good or stuck.
      </p>
      <p className="mt-2 text-sm leading-relaxed text-muted">
        If it comes back with work that was never synced, nothing is lost: that work gets its own branch,{" "}
        <code className="font-mono text-fg">{lane.branch}-offline-&lt;node&gt;</code>, for you to merge.
      </p>
    </Modal>
  );
}
