// Where the chat works: its branch (top bar) and node (message bar), switchable in place. The Hub does the moving
// (`scheduler/moves.rs`); this asks first only if something is at stake.
import { useEffect, useState, type ReactNode } from "react";
import type { Block, MoveChat, Node, UncommittedInfo } from "../../bindings";
import { blockAction, loadBlock, loadGraph, useApp } from "../../store/app";
import { Button, Modal } from "../../components/ui";
import { Checkbox } from "../../components/form";
import { Picker } from "../../components/Popover";
import { branchOptions, normalizeBranchName } from "../graph/ChatComposer";
import { NodeSelector, type NodeTarget } from "../nodes/NodeSelector";
import { useLocalNodeId } from "../../lib/localNode";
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

/** Moving this chat to another branch (the chat's ⋯ menu): an existing one, or a new one from its own. The breadcrumb's
 * branch only navigates; this is the one way to take the chat along. */
export function MoveToBranch({ block: b, node, onClose }: { block: Block; node: Node | undefined; onClose: () => void }) {
  const { graph, lanes, dirty, busy, request, dialog } = useMove(b, node);
  const names = graph ? [...new Set([b.branch, ...branchNames(graph)])] : [b.branch];
  // Once asked, this dialog gives way to the one that asks first (if anything is at stake), and closes when the move is done.
  const [sent, setSent] = useState(false);
  const asking = !!dialog;
  useEffect(() => {
    if (sent && !asking && !busy) onClose();
  }, [sent, asking, busy]);
  const go = (move: MoveChat) => {
    setSent(true);
    request(move);
  };
  return (
    <>
      {sent ? null : <Modal title="Move this chat to another branch" description="The chat goes on there, with its agent and history." onClose={onClose} size="sm">
        <Picker
          label="Branch"
          variant="field"
          mono
          searchable
          value={b.branch}
          options={branchOptions(names, lanes, [b.branch])}
          onChange={(v) => v !== b.branch && go({ branch: v, new_from: null, with_changes: false, node_id: null })}
          placeholder="Find or name a new branch"
          create={{
            normalize: normalizeBranchName,
            label: (name) => (
              <>
                New branch <BranchName inline name={name} size={13} className="text-xs" /> from <BranchName inline name={b.branch} size={13} className="text-xs" />
              </>
            ),
            onCreate: (branch) => go({ branch, new_from: b.branch, with_changes: !!dirty?.files, node_id: null }),
          }}
          busy={busy === "branch"}
        />
      </Modal>}
      {dialog}
    </>
  );
}

/** The node the chat works on, in the message bar: move it to another computer or sandbox. */
export function NodePicker({ block: b, node }: { block: Block; node: Node | undefined }) {
  const { nodes, busy, request, dialog } = useMove(b, node);
  const project = useApp((s) => s.projects?.find((p) => p.id === b.project_id));
  const local = useLocalNodeId(nodes);
  const current: NodeTarget = node ? { kind: "node", nodeId: node.id } : { kind: "any" };
  const onSelect = (next: NodeTarget) => {
    if (next.kind === "provider") {
      request({ branch: null, new_from: null, with_changes: false, node_id: null, sandbox_backend_id: next.backendId });
    } else if (next.kind === "node") {
      request({ branch: null, new_from: null, with_changes: false, node_id: next.nodeId, sandbox_backend_id: null });
    }
  };
  return (
    <>
      <NodeSelector
        project={
          project ?? {
            id: b.project_id,
            name: "Project",
            bare_repo_path: "",
            origin_url: null,
            forge: null,
            repo: null,
            default_branch: "main",
            created_at: 0,
          }
        }
        nodes={nodes}
        value={current}
        onChange={onSelect}
        localNodeId={local}
        requiredHarness={b.harness}
        variant="pill"
        display={<span className="@max-[20rem]/run:hidden">{node?.name ?? "Any node"}</span>}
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
