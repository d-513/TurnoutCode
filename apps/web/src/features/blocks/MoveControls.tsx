// Where the chat works: its branch (top bar, with the chat's other pages) and node (message bar), switchable in place. The Hub does the moving
// (`scheduler/moves.rs`); this asks first only if something is at stake.
import { useState, type ReactNode } from "react";
import type { Block, MoveChat, Node, UncommittedInfo } from "../../bindings";
import { blockAction, loadBlock, loadGraph, useApp } from "../../store/app";
import { Button, Modal } from "../../components/ui";
import { Checkbox } from "../../components/form";
import { PageBranch } from "../../components/PageBranch";
import { Picker } from "../../components/Popover";
import { IconChat, IconCode, IconCpu, IconServer, IconTerminal } from "../../components/icons";
import { navigate, type BlockTab } from "../../lib/router";
import { branchOptions, normalizeBranchName, runnerOptions } from "../graph/ChatComposer";
import { branchNames } from "../graph/NewChatView";
import { BranchName } from "../../components/BranchName";

/** What the user should know before this chat moves. Empty: nothing, so it just does. */
export function moveWarnings(o: { block: Block; move: MoveChat; from?: Node; to?: Node; dirty?: UncommittedInfo | null }): string[] {
  const { block: b, move, from, to, dirty } = o;
  const out: string[] = [];
  if (b.status === "running" || b.status === "needs_approval") {
    out.push("The agent is stopped where it is and picks the work up again after the move.");
  }
  if (from && from.status !== "online" && from.status !== "draining") {
    out.push(`${from.name} is offline. The chat goes on from its last sync; anything newer arrives as a branch of its own once ${from.name} is back.`);
  }
  if (move.branch && dirty?.files && !move.with_changes) {
    out.push(`${dirty.files} uncommitted file${dirty.files === 1 ? " stays" : "s stay"} on ${b.branch}.`);
  }
  if (b.permission_mode === "bypass" && from?.isolation_tier === "sandboxed" && to?.isolation_tier === "host") {
    out.push(`${to.name} is a computer, not a sandbox, so access changes from Full access to Auto.`);
  }
  return out;
}

/** Moving this chat: the request (asking first when something is at stake), what is under way, and the dialog that asks. */
function useMove(b: Block, node: Node | undefined) {
  const graph = useApp((s) => s.graphs[b.project_id]);
  const nodes = useApp((s) => s.nodes) ?? [];
  const [asking, setAsking] = useState<MoveChat | null>(null);
  const [busy, setBusy] = useState<"branch" | "node" | null>(null);
  const lanes = graph?.lanes;
  const dirty = lanes?.find((l) => l.branch === b.branch)?.dirty;

  const warnings = (move: MoveChat) => moveWarnings({ block: b, move, dirty, from: node, to: nodes.find((n) => n.id === (move.node_id ?? node?.id)) });
  const run = async (move: MoveChat) => {
    setAsking(null);
    setBusy(move.branch ? "branch" : "node");
    try {
      await blockAction(b.id, { action: "move", ...move });
      await Promise.all([loadBlock(b.id), loadGraph(b.project_id)]);
    } catch {
      /* toast shown */
    } finally {
      setBusy(null);
    }
  };
  const request = (move: MoveChat) => (warnings(move).length || move.with_changes ? setAsking(move) : void run(move));
  const dialog = asking ? (
    <MoveDialog
      block={b}
      move={asking}
      nodeName={nodes.find((n) => n.id === asking.node_id)?.name}
      dirty={dirty}
      warnings={warnings(asking)}
      onChange={setAsking}
      onMove={() => void run(asking)}
      onClose={() => setAsking(null)}
    />
  ) : null;
  return { graph, nodes, lanes, dirty, busy, request, dialog };
}

/** Entries of the branch list that go to a page instead of another branch. Git refuses `:` in a branch name. */
const VIEW = "view:";

/** The chat's branch in the top bar: switch the chat to another branch, or go to the branch's terminal or code. */
export function BranchSwitcher({ block: b, node, view }: { block: Block; node: Node | undefined; view: BlockTab }) {
  const { graph, lanes, dirty, busy, request, dialog } = useMove(b, node);
  const names = graph ? [...new Set([b.branch, ...branchNames(graph)])] : [b.branch];
  const views = [
    { value: `${VIEW}session`, label: "Chat", icon: <IconChat size={13} />, hint: view === "session" ? "Here now" : "The conversation" },
    { value: `${VIEW}terminal`, label: "Terminal", icon: <IconTerminal size={13} />, hint: `A shell on ${b.branch}` },
    { value: `${VIEW}code`, label: "Code", icon: <IconCode size={13} />, hint: `Files and changes on ${b.branch}` },
  ];
  const go = (v: string) => {
    const to = v.slice(VIEW.length);
    if (to === "code") navigate({ name: "code", projectId: b.project_id, branch: b.branch });
    else if (to === "terminal") navigate({ name: "terminal", projectId: b.project_id, branch: b.branch });
    else navigate({ name: "block", blockId: b.id, tab: to as BlockTab });
  };
  return (
    <>
      {/* The branch is the page's, in the top bar; a chat that reconciles one has no business on another. */}
      <PageBranch
        branch={b.branch}
        options={b.reconciling ? undefined : [...views, ...branchOptions(names, lanes, [b.branch])]}
        onChange={(v) => (v.startsWith(VIEW) ? go(v) : request({ branch: v, new_from: null, with_changes: false, node_id: null }))}
        placeholder="Find or name a new branch"
        create={{
          normalize: normalizeBranchName,
          label: (name) => (
            <>
              New branch <BranchName inline name={name} size={13} className="text-xs" /> from <BranchName inline name={b.branch} size={13} className="text-xs" />
            </>
          ),
          onCreate: (branch) => request({ branch, new_from: b.branch, with_changes: !!dirty?.files, node_id: null }),
        }}
        why={b.reconciling ? "This chat reconciles this branch, so it stays here" : undefined}
        disabled={busy === "node"}
        busy={busy === "branch"}
      />
      {dialog}
    </>
  );
}

/** The node the chat works on, in the message bar: move it to another one. */
export function NodePicker({ block: b, node }: { block: Block; node: Node | undefined }) {
  const { nodes, busy, request, dialog } = useMove(b, node);
  const nodeOptions = runnerOptions(nodes).map((o) => {
    const has = nodes.find((n) => n.id === o.value)?.capabilities.runner?.harnesses;
    return has?.length && !has.includes(b.harness) ? { ...o, disabled: true, hint: "This chat's agent is not installed there" } : o;
  });
  // A node that is gone, or no longer runs chats, is still where the chat was.
  if (node && !nodeOptions.some((o) => o.value === node.id)) {
    nodeOptions.unshift({ value: node.id, label: node.name, icon: <IconServer size={13} />, hint: node.status, disabled: true });
  }
  return (
    <>
      <Picker
        label="Node"
        icon={node?.isolation_tier === "sandboxed" ? <IconCpu size={12} /> : <IconServer size={12} />}
        value={node?.id ?? ""}
        // In the message bar: where it has little room (`@container/run`), the icon alone says it.
        display={<span className="@max-[20rem]/run:hidden">{node?.name ?? "Any node"}</span>}
        options={nodeOptions}
        onChange={(node_id) => request({ branch: null, new_from: null, with_changes: false, node_id })}
        disabled={busy === "branch"}
        busy={busy === "node"}
      />
      {dialog}
    </>
  );
}

function MoveDialog({
  block: b,
  move,
  nodeName,
  dirty,
  warnings,
  onChange,
  onMove,
  onClose,
}: {
  block: Block;
  move: MoveChat;
  nodeName?: string;
  dirty?: UncommittedInfo | null;
  warnings: string[];
  onChange: (m: MoveChat) => void;
  onMove: () => void;
  onClose: () => void;
}) {
  const isNew = !!move.new_from;
  const title = move.branch ? (isNew ? "Continue on a new branch?" : "Switch branch?") : `Move to ${nodeName ?? "another node"}?`;
  const description: ReactNode = move.branch ? (
    <>
      From <BranchName inline name={b.branch} size={13} /> to <BranchName inline name={move.branch} size={13} />
    </>
  ) : (
    "The conversation, commits and uncommitted changes come along."
  );
  return (
    <Modal
      title={title}
      description={description}
      onClose={onClose}
      footer={
        <>
          <Button variant="ghost" onClick={onClose}>
            Cancel
          </Button>
          <Button variant="primary" onClick={onMove}>
            {isNew ? "Create and continue" : move.branch ? "Switch branch" : "Move chat"}
          </Button>
        </>
      }
    >
      {isNew && dirty?.files ? (
        <Checkbox
          className="mb-2"
          checked={move.with_changes}
          onValue={(with_changes) => onChange({ ...move, with_changes })}
          label={`Take the ${dirty.files} uncommitted file${dirty.files === 1 ? "" : "s"} along`}
          description={`As a copy: ${b.branch} keeps them too`}
        />
      ) : null}
      {warnings.length ? (
        <ul className="flex flex-col gap-1.5 text-sm leading-relaxed text-muted">
          {warnings.map((w) => (
            <li key={w}>{w}</li>
          ))}
        </ul>
      ) : null}
    </Modal>
  );
}
