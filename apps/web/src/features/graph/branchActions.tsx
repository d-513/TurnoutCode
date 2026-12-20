// Everything you can do with a branch, in one place: the same menu opens from its name on the
// timeline and from the All branches panel. Also hosts the dialogs those actions open.
import { useHubLink } from "../../api/hub";
import { useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import type { BranchGraph, BranchLane, DeleteWhat, Node, PrAction, Project, RewriteChoice } from "../../bindings";
import { isArchived, isDeleted, isMerged } from "../../lib/graph";
import { isQuarantineBranch } from "../../lib/format";
import { prWords } from "../../lib/forge";
import { navigate } from "../../lib/router";
import { archiveBranches, cancelCommit, followBase, forceUnlock, prAction, pushBranch, resolveRewrite, syncNow } from "../../store/app";
import { Button, Modal, type MenuItem } from "../../components/ui";
import { IconArchive, IconArrowDown, IconArrowUp, IconBack, IconBranch, IconChat, IconCode, IconCommit, IconFolder, IconGraph, IconMerge, IconPR, IconRefresh, IconReview, IconTrash, IconUncommitted, IconUnlock, IconWrench } from "../../components/icons";
import { availablePrActions, prCandidate } from "../projects/PrActions";
import { agentAtWork, canCommit, CommitDialog } from "../commit/Commit";
import { branchOptions } from "./ChatComposer";
import { CleanUpDialog } from "./CleanUpDialog";
import { CreateBranchDialog } from "./CreateBranchDialog";
import { GoBackDialog } from "./GoBackDialog";
import { BringTogetherDialog } from "./BringTogether";
import { BringInDialog, incomingText } from "./BringIn";
import { RestackDialog } from "./Restack";

/** Only origin has it: the Hub makes its own copy when something starts on the branch. */
export const onlyOnOrigin = (l: BranchLane) => l.on_hub === false && !!l.on_origin;

export interface BranchActions {
  items: (lane: BranchLane, o?: { onShow?: () => void }) => MenuItem[];
  /** How to go on from the branch's "+" at Now: a chat, a branch, a commit, a merge. */
  next: (lane: BranchLane) => MenuItem[];
  /** Branch it would be merged into, or null when there is nothing to merge. */
  mergeTarget: (lane: BranchLane) => string | null;
  canPush: (lane: BranchLane) => boolean;
  /** Bring branches into `base` (opens the dialog). */
  merge: (heads: string[], base: string) => void;
  create: (from?: string) => void;
  /** Bring in what others added on origin. */
  pull: (lane: BranchLane) => void;
  /** Move a branch onto where its squashed parent went. */
  restack: (lane: BranchLane) => void;
  push: (lane: BranchLane) => void;
  /** Delete branches or their folders: one, or a choice of all. */
  cleanUp: (what: DeleteWhat, branch?: string) => void;
}

type Open =
  | { kind: "goBack"; branch: string }
  | { kind: "commit"; lane: BranchLane }
  | { kind: "merge"; heads: string[]; base: string }
  | { kind: "create"; from: string }
  | { kind: "pull"; lane: BranchLane }
  | { kind: "restack"; lane: BranchLane }
  | { kind: "unlock"; lane: BranchLane }
  | { kind: "cleanup"; what: DeleteWhat; branch?: string };

/** Branch actions that need nothing but this device. */
const LOOKING = new Set(["Show on the timeline", "New chat", "Browse code", "See uncommitted changes"]);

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
}): { actions: BranchActions; dialogs: ReactNode } {
  const [open, setOpen] = useState<Open | null>(null);
  const close = () => setOpen(null);
  const newChat = useRef(onNewChat);
  useEffect(() => {
    newChat.current = onNewChat;
  });
  // The same object until something about the branches changes: every name on the timeline gets it.
  const offline = useHubLink().state === "offline";
  const { names, actions } = useMemo(() => actionsFor(project, graph, setOpen, (b) => newChat.current(b), offline), [project, graph, offline]);

  const dialogs =
    open?.kind === "goBack" ? (
      <GoBackDialog project={project} branch={open.branch} onClose={close} />
    ) : open?.kind === "commit" ? (
      <CommitDialog project={project} lane={graph.lanes.find((l) => l.branch === open.lane.branch) ?? open.lane} onClose={close} />
    ) : open?.kind === "merge" ? (
      <BringTogetherDialog project={project} heads={open.heads} base={open.base} branches={names} onClose={close} />
    ) : open?.kind === "create" ? (
      <CreateBranchDialog project={project} from={open.from} options={branchOptions(names, graph.lanes, [open.from])} taken={names} onClose={close} onCreated={(l) => onCreated(l.branch)} />
    ) : open?.kind === "pull" ? (
      <BringInDialog project={project} lane={open.lane} onClose={close} />
    ) : open?.kind === "restack" ? (
      <RestackDialog project={project} lane={open.lane} onClose={close} />
    ) : open?.kind === "unlock" && open.lane.lease ? (
      <UnlockModal projectId={project.id} lane={open.lane} node={nodes.find((n) => n.id === open.lane.lease!.holder_node_id)?.name} onClose={close} />
    ) : open?.kind === "cleanup" ? (
      <CleanUpDialog project={project} lanes={graph.lanes} branch={open.branch} what={open.what} onClose={close} />
    ) : null;

  return { actions, dialogs };
}

function actionsFor(project: Project, graph: BranchGraph, setOpen: (o: Open) => void, onNewChat: (branch: string) => void, offline = false): { names: string[]; actions: BranchActions } {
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
  const canPush = (l: BranchLane) =>
    !!project.origin_url && !!inRepo(l) && !onlyOnOrigin(l) && !l.origin_rewritten && l.behind_origin <= 0 && (!l.on_origin || l.ahead_origin > 0);
  const push = (l: BranchLane) => void pushBranch(project.id, l.branch).catch(() => {});
  const merge = (heads: string[], base: string) => setOpen({ kind: "merge", heads, base });
  const pull = (lane: BranchLane) => setOpen({ kind: "pull", lane });
  const restack = (lane: BranchLane) => setOpen({ kind: "restack", lane });
  const cleanUp = (what: DeleteWhat, branch?: string) => setOpen({ kind: "cleanup", what, branch });
  const create = (from = project.default_branch) => setOpen({ kind: "create", from });
  const onPr = (action: PrAction, label: string) =>
    void prAction(project.id, action, label)
      .then((chat) => navigate({ name: "block", blockId: chat.id, tab: "session" }))
      .catch(() => {});

  // Without the Hub only looking works; the rest stays in the menu, greyed (the top bar says why).
  // A new chat can still be written; its Start waits for the Hub.
  const whileAway = (out: MenuItem[]): MenuItem[] =>
    offline ? out.map((i) => (i === "separator" || (typeof i.label === "string" && LOOKING.has(i.label)) ? i : { ...i, disabled: true })) : out;

  const items: BranchActions["items"] = (l, o = {}) => {
    const size = 14;
    const target = targetOf(l);
    const out: MenuItem[] = [];
    if (o.onShow) out.push({ label: "Show on the timeline", icon: <IconGraph size={size} />, onSelect: o.onShow });
    if (isDeleted(l)) return out;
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
    if (l.pending_commit) {
      out.push({ label: "Don't commit after this turn", icon: <IconCommit size={size} />, onSelect: () => void cancelCommit(project.id, l.branch).catch(() => {}) });
    } else if (canCommit(l)) {
      out.push({ label: agentAtWork(l) ? "Commit after this turn…" : "Commit…", icon: <IconCommit size={size} />, onSelect: () => setOpen({ kind: "commit", lane: l }) });
    }
    // Brings what the node's folder has to the Hub now (the same as the Code page's Sync).
    if (l.lease?.holder_node_id && inRepo(l)) {
      out.push({ label: "Sync now", icon: <IconRefresh size={size} />, onSelect: () => void syncNow(project.id, l.branch) });
    }
    if (inRepo(l)) {
      out.push("separator");
      if (!isDefault(l)) {
        if (l.restack) out.push({ label: `Move onto ${l.restack.onto}…`, icon: <IconBranch size={size} />, onSelect: () => restack(l) });
        if (!isMerged(l)) out.push({ label: `Merge into ${target}…`, icon: <IconMerge size={size} />, onSelect: () => merge([l.branch], target) });
        out.push({ label: `Bring in ${target}…`, icon: <IconArrowDown size={size} />, onSelect: () => merge([target], l.branch) });
      }
      out.push({ label: "Bring together…", icon: <IconMerge size={size} />, disabled: names.length < 2, onSelect: () => merge([], l.branch) });
      if (!isDefault(l)) {
        const base = l.follow?.base ?? target;
        const keep = (on: boolean) => void followBase(project.id, l.branch, on ? base : null).catch(() => {});
        out.push(
          l.follow
            ? { label: `Stop keeping up with ${base}`, icon: <IconArrowDown size={size} />, onSelect: () => keep(false) }
            : { label: `Keep up to date with ${base}`, icon: <IconArrowDown size={size} />, onSelect: () => keep(true) },
        );
      }
      if (project.origin_url && !onlyOnOrigin(l) && l.origin_rewritten) {
        const r = l.origin_rewritten;
        const resolve = (choice: RewriteChoice) => void resolveRewrite(project.id, l.branch, choice).catch(() => {});
        const mine = `${r.mine} commit${r.mine === 1 ? "" : "s"}`;
        if (r.mine > 0) {
          out.push({ label: `Take origin's, put my ${mine} on top`, icon: <IconArrowDown size={size} />, onSelect: () => resolve("replay") });
          out.push({ label: "Take origin's (keep mine aside)", icon: <IconArrowDown size={size} />, onSelect: () => resolve("take_theirs") });
        } else {
          // Nothing of its own to put on top: replaying is taking origin's, kept as an undo point.
          out.push({ label: "Take origin's", icon: <IconArrowDown size={size} />, onSelect: () => resolve("replay") });
        }
        out.push({ label: "Keep mine (replace origin's)", icon: <IconArrowUp size={size} />, onSelect: () => resolve("keep_mine") });
      } else if (project.origin_url && !onlyOnOrigin(l)) {
        const diverged = l.behind_origin > 0;
        if (diverged) out.push({ label: `Bring in ${incomingText(l)}…`, icon: <IconArrowDown size={size} />, onSelect: () => pull(l) });
        out.push({
          label: diverged ? "Push to origin (pull first)" : l.on_origin === false ? "Publish to origin" : "Push to origin",
          icon: <IconArrowUp size={size} />,
          disabled: !canPush(l),
          onSelect: () => push(l),
        });
      }
    }
    const prs = isDefault(l) || isMerged(l) || !project.forge ? [] : availablePrActions(l);
    if (prs.length) out.push("separator");
    if (prs.includes("push")) {
      const label = `Open ${prWords(project.forge).long}`;
      out.push({
        label,
        icon: <IconPR size={size} />,
        onSelect: () => void prAction(project.id, { push_and_open: { block_id: prCandidate(l)!.id, draft: false } }, label).catch(() => {}),
      });
    }
    if (prs.includes("reviews")) {
      const n = l.pr!.unresolved_cnt;
      out.push({ label: `Address ${n} review${n === 1 ? "" : "s"}`, icon: <IconReview size={size} />, onSelect: () => onPr({ address_reviews: { number: l.pr!.number } }, "Address reviews") });
    }
    if (prs.includes("ci")) out.push({ label: "Fix CI", icon: <IconWrench size={size} />, onSelect: () => onPr({ fix_ci: { number: l.pr!.number } }, "Fix CI") });
    const here = !!inRepo(l) && !onlyOnOrigin(l);
    if (here || l.lease?.holder_node_id) out.push("separator");
    if (l.lease?.holder_node_id) out.push({ label: "Force unlock…", icon: <IconUnlock size={size} />, onSelect: () => setOpen({ kind: "unlock", lane: l }) });
    if (here) {
      out.push({ label: "Go back to…", icon: <IconBack size={size} />, onSelect: () => setOpen({ kind: "goBack", branch: l.branch }) });
      out.push({ label: "Free disk space…", icon: <IconFolder size={size} />, onSelect: () => cleanUp("folders", l.branch) });
      // Putting a branch away is a choice, never something a merge does by itself. It keeps the branch and its history.
      if (!isDefault(l)) {
        const set = (on: boolean) => void archiveBranches(project.id, [l.branch], on).catch(() => {});
        out.push(
          isArchived(l)
            ? { label: "Unarchive", icon: <IconArchive size={size} />, onSelect: () => set(false) }
            : { label: "Archive", icon: <IconArchive size={size} />, onSelect: () => set(true) },
        );
      }
      if (!isDefault(l)) out.push({ label: "Delete branch…", icon: <IconTrash size={size} />, danger: true, onSelect: () => cleanUp("branch", l.branch) });
    }
    return whileAway(out);
  };

  const next: BranchActions["next"] = (l) => {
    const size = 14;
    if (isDeleted(l)) return [];
    const out: MenuItem[] = [{ label: "New chat", icon: <IconChat size={size} />, shortcut: "C", onSelect: () => onNewChat(l.branch) }];
    if (inRepo(l)) out.push({ label: "New branch from here…", icon: <IconBranch size={size} />, shortcut: "B", onSelect: () => create(l.branch) });
    if (!l.pending_commit && canCommit(l)) out.push({ label: agentAtWork(l) ? "Commit after this turn…" : "Commit…", icon: <IconCommit size={size} />, onSelect: () => setOpen({ kind: "commit", lane: l }) });
    const target = mergeTarget(l);
    if (target) out.push({ label: `Merge into ${target}…`, icon: <IconMerge size={size} />, onSelect: () => merge([l.branch], target) });
    return whileAway(out);
  };

  return { names, actions: { items, next, mergeTarget, canPush, merge, create, pull, restack, push, cleanUp } };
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
