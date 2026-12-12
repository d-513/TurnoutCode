// Create a block (chat / task / plan / merge) on a branch, optionally with DAG parents. OWNER: W5.
import { useMemo, useState, type FormEvent } from "react";
import type { BlockKind, BranchGraph, DependsOn, HarnessKind, Node, PermissionMode, Project } from "../../bindings";
import { errorMessage } from "../../api/client";
import { createBlock } from "../../store/app";
import { HARNESSES, KIND_LABEL } from "../../lib/format";
import { navigate } from "../../lib/router";
import { Button, cx, ErrorLine, Field, Input, Modal, Select } from "../../components/ui";

const KINDS: BlockKind[] = ["chat", "task", "plan", "merge"];
const KIND_HINT: Record<BlockKind, string> = {
  chat: "Quick Q&A, no expectation of changes",
  task: "Coding work on the branch",
  plan: "Read-only; produces a checklist",
  merge: "Agent-managed merge + check_cmd",
};
const NEW_BRANCH = "__new__";

export function NewBlockModal({
  project,
  graph,
  nodes,
  onClose,
}: {
  project: Project;
  graph: BranchGraph | undefined;
  nodes: Node[];
  onClose: () => void;
}) {
  const branches = graph?.lanes.map((l) => l.branch) ?? [];
  const [kind, setKind] = useState<BlockKind>("task");
  const [title, setTitle] = useState("");
  const [branchSel, setBranchSel] = useState<string>(branches.length > 1 ? NEW_BRANCH : project.default_branch);
  const [newBranch, setNewBranch] = useState("");
  const [parentBranch, setParentBranch] = useState(project.default_branch);
  const [harness, setHarness] = useState<HarnessKind>("claude_code");
  const [target, setTarget] = useState("");
  const [perm, setPerm] = useState<"" | PermissionMode>("");
  const [prompt, setPrompt] = useState("");
  const [deps, setDeps] = useState<DependsOn[]>([]);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const runners = nodes.filter((n) => n.capabilities.runner);
  const allBlocks = useMemo(
    () => (graph?.lanes.flatMap((l) => l.blocks) ?? []).sort((a, b) => b.updated_at - a.updated_at).slice(0, 30),
    [graph],
  );
  const branch = branchSel === NEW_BRANCH ? newBranch.trim() : branchSel;
  const isNew = branchSel === NEW_BRANCH || !branches.includes(branch);

  const toggleDep = (id: string) =>
    setDeps((d) => (d.some((x) => x.block_id === id) ? d.filter((x) => x.block_id !== id) : [...d, { block_id: id, require_approval: false }]));
  const toggleGate = (id: string) =>
    setDeps((d) => d.map((x) => (x.block_id === id ? { ...x, require_approval: !x.require_approval } : x)));

  async function submit(e: FormEvent) {
    e.preventDefault();
    setBusy(true);
    setError(null);
    try {
      const b = await createBlock(project.id, {
        title: title.trim() || prompt.trim().split("\n")[0].slice(0, 80) || `${KIND_LABEL[kind]} on ${branch}`,
        kind,
        branch,
        parent_branch: isNew ? parentBranch : null,
        harness,
        permission_mode: perm || null,
        target_node_id: target || null,
        plan_mode: kind === "plan",
        prompt: prompt.trim() || null,
        depends_on: deps,
      });
      onClose();
      navigate({ name: "block", blockId: b.id, tab: "session" });
    } catch (err) {
      setError(errorMessage(err));
    } finally {
      setBusy(false);
    }
  }

  return (
    <Modal
      wide
      title="New block"
      onClose={onClose}
      footer={
        <>
          <Button variant="ghost" onClick={onClose}>
            Cancel
          </Button>
          <Button variant="primary" type="submit" form="new-block" busy={busy} disabled={!branch}>
            Create block
          </Button>
        </>
      }
    >
      <form id="new-block" onSubmit={submit}>
        <ErrorLine error={error} />
        <div role="radiogroup" aria-label="Kind" className="mb-3 grid grid-cols-2 gap-1.5 sm:grid-cols-4">
          {KINDS.map((k) => (
            <button
              key={k}
              type="button"
              role="radio"
              aria-checked={kind === k}
              onClick={() => setKind(k)}
              className={cx(
                "rounded-md border px-2.5 py-2 text-left",
                kind === k ? "border-accent/60 bg-accent/5" : "border-line hover:border-line-strong",
              )}
            >
              <div className="text-xs font-medium">{KIND_LABEL[k]}</div>
              <div className="text-[10px] leading-tight text-muted">{KIND_HINT[k]}</div>
            </button>
          ))}
        </div>

        <Field label="Prompt">
          {(id) => (
            <textarea
              id={id}
              rows={4}
              value={prompt}
              onChange={(e) => setPrompt(e.target.value)}
              placeholder="What should the agent do?"
              className="w-full resize-y rounded-md border border-line-strong bg-bg px-2.5 py-2 text-[13px] placeholder:text-faint focus:border-accent/60 focus:outline-none"
            />
          )}
        </Field>
        <Field label="Title" hint="Defaults to the first line of the prompt.">
          {(id) => <Input id={id} value={title} onChange={(e) => setTitle(e.target.value)} />}
        </Field>

        <div className="grid gap-x-3 sm:grid-cols-2">
          <Field label="Branch">
            {(id) => (
              <Select id={id} value={branchSel} onChange={(e) => setBranchSel(e.target.value)}>
                <option value={NEW_BRANCH}>New branch…</option>
                {[...new Set([project.default_branch, ...branches])].map((b) => (
                  <option key={b} value={b}>
                    {b}
                  </option>
                ))}
              </Select>
            )}
          </Field>
          {branchSel === NEW_BRANCH ? (
            <Field label="New branch name">
              {(id) => (
                <Input id={id} className="font-mono" placeholder="feat/auth-api" value={newBranch} onChange={(e) => setNewBranch(e.target.value)} />
              )}
            </Field>
          ) : (
            <div />
          )}
          {isNew ? (
            <Field label="Fork from">
              {(id) => (
                <Select id={id} value={parentBranch} onChange={(e) => setParentBranch(e.target.value)}>
                  {[...new Set([project.default_branch, ...branches])].map((b) => (
                    <option key={b} value={b}>
                      {b}
                    </option>
                  ))}
                </Select>
              )}
            </Field>
          ) : null}
          <Field label="Agent">
            {(id) => (
              <Select id={id} value={harness} onChange={(e) => setHarness(e.target.value as HarnessKind)}>
                {HARNESSES.map((h) => (
                  <option key={h.kind} value={h.kind}>
                    {h.label}
                    {h.local ? " (local)" : ""}
                  </option>
                ))}
              </Select>
            )}
          </Field>
          <Field label="Node">
            {(id) => (
              <Select id={id} value={target} onChange={(e) => setTarget(e.target.value)}>
                <option value="">Let the scheduler pick</option>
                {runners.map((n) => (
                  <option key={n.id} value={n.id} disabled={n.status !== "online"}>
                    {n.name} · {n.isolation_tier}
                    {n.status !== "online" ? ` (${n.status})` : ""}
                  </option>
                ))}
              </Select>
            )}
          </Field>
          <Field label="Permissions" hint="Default: bypass on sandboxed nodes, auto on hosts.">
            {(id) => (
              <Select id={id} value={perm} onChange={(e) => setPerm(e.target.value as PermissionMode | "")}>
                <option value="">Default for node</option>
                <option value="auto">Auto-approve</option>
                <option value="ask">Ask every time</option>
                <option value="bypass">Bypass (sandbox only)</option>
              </Select>
            )}
          </Field>
        </div>

        {allBlocks.length ? (
          <fieldset className="mt-1">
            <legend className="mb-1 text-xs font-medium text-muted">Depends on</legend>
            <ul className="max-h-40 overflow-y-auto rounded-md border border-line">
              {allBlocks.map((b) => {
                const dep = deps.find((d) => d.block_id === b.id);
                return (
                  <li key={b.id} className="flex items-center gap-2 border-b border-line px-2.5 py-1.5 last:border-b-0">
                    <label className="flex min-w-0 flex-1 items-center gap-2 text-xs">
                      <input type="checkbox" checked={!!dep} onChange={() => toggleDep(b.id)} className="accent-[var(--color-accent)]" />
                      <span className="w-9 shrink-0 font-mono text-[10px] uppercase text-muted">{b.kind}</span>
                      <span className="truncate">{b.title}</span>
                      <span className="hidden shrink-0 font-mono text-[10px] text-faint sm:inline">{b.branch}</span>
                    </label>
                    {dep ? (
                      <label className="flex shrink-0 items-center gap-1 text-[11px] text-warn">
                        <input type="checkbox" checked={dep.require_approval} onChange={() => toggleGate(b.id)} />
                        approval gate
                      </label>
                    ) : null}
                  </li>
                );
              })}
            </ul>
          </fieldset>
        ) : null}
      </form>
    </Modal>
  );
}
