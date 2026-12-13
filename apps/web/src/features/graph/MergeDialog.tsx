// Merge one branch into another: pick the target, see what would happen, do it.
// The Hub merges in its own copy of the repository (crates/hub/src/scheduler/merge.rs), so no
// checkout is needed; conflicts change nothing and can be handed to an agent.
import { useEffect, useState, type ReactNode } from "react";
import type { BranchCompare, FileChange, MergeBranchesResponse, Project, UncommittedWork } from "../../bindings";
import { api, errorMessage } from "../../api/client";
import { mergeBranches, pushBranch, useApp } from "../../store/app";
import { Button, ErrorLine, Modal, Skeleton } from "../../components/ui";
import { Picker } from "../../components/Popover";
import { branchOptions } from "./ChatComposer";
import { AgentOptions, AgentStarted, count, Note, Ref, useAgentChoice } from "./Reconcile";
import { IconArrowRight, IconArrowUp, IconBranch, IconCheckCircle, IconMerge, IconSparkle } from "../../components/icons";

const MAX_ROWS = 8;

export function MergeDialog({
  project,
  head: initialHead,
  base: initialBase,
  branches,
  onClose,
}: {
  project: Project;
  head: string;
  base: string;
  branches: string[];
  onClose: () => void;
}) {
  const [head, setHead] = useState(initialHead);
  const [base, setBase] = useState(initialBase);
  const [compare, setCompare] = useState<BranchCompare | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState<"merge" | "agent" | "push" | null>(null);
  const [done, setDone] = useState<MergeBranchesResponse | null>(null);
  const [pushed, setPushed] = useState(false);
  const [choice, setChoice] = useAgentChoice(project.id, head);
  const lanes = useApp((s) => s.graphs[project.id]?.lanes);
  const baseBehind = lanes?.find((l) => l.branch === base)?.behind_origin ?? 0;

  useEffect(() => {
    let stale = false;
    setCompare(null);
    setError(null);
    api.compareBranches(project.id, head, base).then(
      (c) => !stale && setCompare(c),
      (e) => !stale && setError(errorMessage(e)),
    );
    return () => {
      stale = true;
    };
  }, [project.id, head, base]);

  const merge = async (withAgent: boolean) => {
    setBusy(withAgent ? "agent" : "merge");
    setError(null);
    try {
      const res = await mergeBranches(project.id, {
        head,
        base,
        resolve_with_agent: withAgent,
        ...(withAgent ? { harness: choice.harness, auto_finish: choice.autoFinish } : {}),
      });
      if (res.outcome === "conflicts" && !res.chat) {
        // Committing the leftover changes revealed conflicts the preview couldn't know about.
        setCompare(await api.compareBranches(project.id, head, base));
      } else {
        setDone(res);
      }
    } catch (e) {
      setError(errorMessage(e));
    } finally {
      setBusy(null);
    }
  };

  if (done?.chat) {
    return (
      <AgentStarted
        chat={done.chat}
        autoFinish={choice.autoFinish}
        onClose={onClose}
        what={
          <>
            It is working out how <Ref>{head}</Ref> and <Ref>{base}</Ref> fit together, on <Ref>{head}</Ref>.
          </>
        }
      />
    );
  }
  if (done) {
    const canPush = !!project.origin_url && !pushed && !baseBehind;
    const merged = done.outcome === "merged";
    return (
      <Modal
        title={merged ? `Merged into ${base}` : "Nothing to merge"}
        onClose={onClose}
        footer={
          <>
            <Button variant={merged && canPush ? "ghost" : "primary"} onClick={onClose}>
              Done
            </Button>
            {merged && canPush ? (
              <Button
                variant="primary"
                icon={<IconArrowUp size={14} />}
                busy={busy === "push"}
                onClick={async () => {
                  setBusy("push");
                  await pushBranch(project.id, base).then(
                    () => setPushed(true),
                    () => {},
                  );
                  setBusy(null);
                }}
              >
                Push {base} to origin
              </Button>
            ) : null}
          </>
        }
      >
        <div className="flex gap-3 text-sm leading-relaxed text-muted">
          <IconCheckCircle size={18} className="mt-0.5 shrink-0 text-ok" />
          <p>
            {merged ? (
              <>
                <Ref>{base}</Ref> now contains everything from <Ref>{head}</Ref>
                {done.commit ? (
                  <>
                    {" "}
                    (<span className="font-mono text-xs">{done.commit.slice(0, 7)}</span>)
                  </>
                ) : null}
                .{" "}
                {pushed
                  ? "Origin is up to date."
                  : baseBehind
                    ? "Origin has newer commits, so pull them before you push."
                    : project.origin_url
                      ? "So far only here in Turnout. Push it to update origin."
                      : null}
              </>
            ) : (
              <>
                <Ref>{base}</Ref> already contains everything from <Ref>{head}</Ref>.
              </>
            )}
          </p>
        </div>
      </Modal>
    );
  }

  const conflicts = compare?.status === "conflicts";
  const work = compare?.uncommitted.filter((u) => u.files.length) ?? [];
  const nothing = compare?.status === "up_to_date" && !work.some((u) => u.branch === head);
  const blocked = compare?.blocked ?? null;
  const canMerge = !!compare && !blocked && !nothing;
  const options = (not: string) => branchOptions(branches.filter((b) => b !== not), lanes);

  return (
    <Modal
      title="Merge branches"
      size="lg"
      onClose={onClose}
      footer={
        <>
          <Button variant="ghost" onClick={onClose}>
            Cancel
          </Button>
          {conflicts ? (
            <Button variant="primary" icon={<IconSparkle size={14} />} busy={busy === "agent"} disabled={!canMerge} onClick={() => void merge(true)}>
              Let an agent merge them
            </Button>
          ) : (
            <Button variant="primary" icon={<IconMerge size={14} />} busy={busy === "merge"} disabled={!canMerge} onClick={() => void merge(false)}>
              Merge into {base}
            </Button>
          )}
        </>
      }
    >
      <div className="mb-4 flex flex-wrap items-center gap-2">
        <Picker label="Merge branch" variant="field" mono icon={<IconBranch size={13} />} value={head} options={options(base)} searchable onChange={setHead} className="w-auto max-w-64 min-w-40" />
        <span className="inline-flex items-center gap-1.5 text-xs text-muted">
          into <IconArrowRight size={13} className="text-faint" />
        </span>
        <Picker label="Into branch" variant="field" mono icon={<IconBranch size={13} />} value={base} options={options(head)} searchable onChange={setBase} className="w-auto max-w-64 min-w-40" />
      </div>

      <ErrorLine error={error} />
      {!compare ? (
        error ? null : (
          <div className="flex flex-col gap-2" aria-busy="true" aria-label="Comparing branches">
            <Skeleton className="h-4 w-2/3" />
            <Skeleton className="h-20 w-full" />
          </div>
        )
      ) : (
        <div className="flex flex-col gap-4">
          {blocked ? (
            <Note tone="warn">{blocked}</Note>
          ) : nothing ? (
            <p className="text-sm text-muted">
              <Ref>{base}</Ref> already contains everything from <Ref>{head}</Ref>.
            </p>
          ) : conflicts ? (
            <Note tone="warn">
              Both branches changed the same lines in {count(compare.conflicts.length, "file")}, so this needs someone to look at both. An agent can do that
              on <Ref>{head}</Ref>. <Ref>{base}</Ref> stays as it is until the merge is finished.
            </Note>
          ) : (
            <p className="text-sm text-muted">
              {work.length ? "No conflicts in what is committed so far; the files below are checked when you merge." : "No conflicts."}{" "}
              {compare.behind > 0 ? `${base} has ${count(compare.behind, "commit")} of its own, which stay.` : null}
            </p>
          )}

          {conflicts && !blocked ? <AgentOptions choice={choice} onChange={setChoice} /> : null}

          {conflicts ? (
            <Section title="Changed on both sides">
              <Rows items={compare.conflicts} render={(f) => <span className="truncate font-mono text-xs text-warn">{f}</span>} />
            </Section>
          ) : null}

          {work.map((u) => (
            <Uncommitted key={u.branch} work={u} />
          ))}

          {compare.commits.length ? (
            <Section title={count(compare.commits.length, "commit")}>
              <Rows items={compare.commits} render={(c) => <span className="truncate text-sm text-fg">{c.replace(/^[0-9a-f]{7,40} /, "")}</span>} />
            </Section>
          ) : null}
          {compare.files.length ? (
            <Section title={count(compare.files.length, "changed file")}>
              <Rows items={compare.files} render={(f) => <FileRow file={f} />} />
            </Section>
          ) : null}
        </div>
      )}
    </Modal>
  );
}

function Section({ title, children }: { title: string; children: ReactNode }) {
  return (
    <section>
      <h3 className="mb-1.5 text-xs font-medium text-muted">{title}</h3>
      {children}
    </section>
  );
}

function Rows<T>({ items, render }: { items: T[]; render: (t: T) => ReactNode }) {
  const [all, setAll] = useState(false);
  const shown = all ? items : items.slice(0, MAX_ROWS);
  return (
    <ul className="divide-y divide-line-soft rounded-lg bg-black/20 px-3 ring-1 ring-inset ring-line">
      {shown.map((it, i) => (
        <li key={i} className="flex min-h-8 min-w-0 items-center gap-3 py-1">
          {render(it)}
        </li>
      ))}
      {items.length > shown.length ? (
        <li>
          <button type="button" onClick={() => setAll(true)} className="h-8 text-xs text-muted hover:text-fg">
            Show {items.length - shown.length} more
          </button>
        </li>
      ) : null}
    </ul>
  );
}

function FileRow({ file: f }: { file: FileChange }) {
  return (
    <>
      <span className="min-w-0 flex-1 truncate font-mono text-xs text-fg">{f.path}</span>
      <span className="shrink-0 font-mono text-2xs tabular-nums text-faint">
        {f.added == null ? (
          "binary"
        ) : (
          <>
            <span className="text-ok/80">+{f.added}</span> <span className="text-err/80">−{f.deleted ?? 0}</span>
          </>
        )}
      </span>
    </>
  );
}

function Uncommitted({ work: u }: { work: UncommittedWork }) {
  return (
    <Section title={`${count(u.files.length, "uncommitted file")} on ${u.branch}`}>
      <Rows items={u.files} render={(f) => <span className="truncate font-mono text-xs text-fg">{f}</span>} />
      <p className="mt-1.5 text-xs text-faint">
        {u.node_online ? `Committed for you on ${u.node_name ?? "its node"} before merging.` : `On ${u.node_name ?? "a node"}, which is offline.`}
      </p>
    </Section>
  );
}
