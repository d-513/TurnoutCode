// Bring one or several branches into one: pick them, see what would happen, do it.
// The Hub merges in its own copy of the repository (crates/hub/src/scheduler/merge.rs), so no checkout is needed. Several
// go one after the other, fewest conflicts first; the first that conflicts stops it and goes to a Reconcile step in a chat
// on the branch that receives. The rest follow once that one is finished.
import { useEffect, useState, type ReactNode } from "react";
import type { BranchCompare, BranchLane, FileChange, MergeBranchesResponse, Project, UncommittedWork } from "../../bindings";
import { api, errorMessage } from "../../api/client";
import { mergeBranches, pushBranch, useApp } from "../../store/app";
import { Button, cx, ErrorLine, Modal, Skeleton } from "../../components/ui";
import { Checkbox, Field, SearchInput } from "../../components/form";
import { Picker } from "../../components/Popover";
import { pickable } from "../../lib/graph";
import { branchOptions } from "./ChatComposer";
import { AgentStarted, count, Note, ReconcileOptions, Ref, reconcileWith, useReconcileChoice } from "./Reconcile";
import { IconBranch, IconCheckCircle } from "../../components/icons";
import { VirtualRows } from "../code/parts";
import { BranchName } from "../../components/BranchName";

const MAX_ROWS = 8;

/** "a", "a and b", "a, b and c". */
export const listText = (xs: string[]) => (xs.length < 2 ? (xs[0] ?? "") : `${xs.slice(0, -1).join(", ")} and ${xs[xs.length - 1]}`);

/** What one branch brings, in a few words. */
export function summary(c: BranchCompare): string {
  if (c.status === "up_to_date") return "nothing new";
  const commits = count(c.commits.length, "commit");
  if (c.status === "conflicts") return `${commits}, both changed ${count(c.conflicts.length, "file")}`;
  return c.status === "fast_forward" ? `${commits}, moves ${c.base} forward` : `${commits}, no conflicts`;
}

export function BringTogetherDialog({
  project,
  heads: initialHeads,
  base: initialBase,
  branches,
  onClose,
}: {
  project: Project;
  heads: string[];
  base: string;
  branches: string[];
  onClose: () => void;
}) {
  const [heads, setHeads] = useState(initialHeads.filter((h) => h !== initialBase));
  const [base, setBase] = useState(initialBase);
  const [preview, setPreview] = useState<BranchCompare[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState<"merge" | "push" | null>(null);
  const [done, setDone] = useState<MergeBranchesResponse | null>(null);
  const [pushed, setPushed] = useState(false);
  const [adding, setAdding] = useState(false);
  /** Off unless chosen: a merge doesn't end a branch, like in git. */
  const [archive, setArchive] = useState(false);
  const [choice, setChoice] = useReconcileChoice(project.id, base);
  const lanes = useApp((s) => s.graphs[project.id]?.lanes);
  const baseLane = lanes?.find((l) => l.branch === base);
  const key = heads.join("\n");

  useEffect(() => {
    let stale = false;
    setPreview(null);
    setError(null);
    if (!key) return;
    api.mergePreview(project.id, { heads: key.split("\n"), base }).then(
      (c) => !stale && setPreview(c),
      (e) => !stale && setError(errorMessage(e)),
    );
    return () => {
      stale = true;
    };
  }, [project.id, key, base]);

  const go = async () => {
    setBusy("merge");
    setError(null);
    try {
      const reconcile = preview?.some((c) => c.status === "conflicts") ? reconcileWith(choice) : null;
      const res = await mergeBranches(project.id, { heads, base, message: null, reconcile, archive });
      if (res.outcome === "conflicts" && !res.chat) {
        // Committing leftover changes revealed conflicts the preview couldn't know about.
        setHeads([res.stopped_at!, ...res.remaining]);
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
    const merged = done.merged;
    return (
      <AgentStarted
        chat={done.chat}
        step={{ approve: choice.approve, then: done.remaining }}
        onClose={onClose}
        what={
          <>
            {merged.length ? <>{listText(merged)} went into <Ref>{base}</Ref>. </> : null}
            <Ref>{done.stopped_at ?? "a branch"}</Ref> and <Ref>{base}</Ref> changed the same lines. A Reconcile step in &ldquo;{done.chat.title}&rdquo; finishes that merge on <Ref>{base}</Ref>.
          </>
        }
      />
    );
  }
  if (done) {
    const behind = baseLane?.behind_origin ?? 0;
    const canPush = !!project.origin_url && !pushed && !behind;
    const merged = done.outcome === "merged";
    return (
      <Modal
        title={merged ? `Brought into ${base}` : "Nothing to bring in"}
        onClose={onClose}
        footer={
          <>
            <Button variant={merged && canPush ? "ghost" : "primary"} onClick={onClose}>
              Done
            </Button>
            {merged && canPush ? (
              <Button
                variant="primary"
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
                <Ref>{base}</Ref> now contains everything from {listText(done.merged)}
                {done.commit ? (
                  <>
                    {" "}
                    (<span className="font-mono text-xs">{done.commit.slice(0, 7)}</span>)
                  </>
                ) : null}
                .{archive ? " They are archived now: out of the timeline, still in Archived." : ""}{" "}
                {pushed
                  ? "Origin is up to date."
                  : behind
                    ? "Origin has newer commits, so pull them before you push."
                    : project.origin_url
                      ? "So far only here in Turnout. Push it to update origin."
                      : null}
              </>
            ) : (
              <>
                <Ref>{base}</Ref> already contains everything from {listText(heads)}.
              </>
            )}
          </p>
        </div>
      </Modal>
    );
  }

  const conflicting = preview?.find((c) => c.status === "conflicts") ?? null;
  const blocked = preview?.find((c) => c.blocked)?.blocked ?? null;
  const work = dedupe(preview?.flatMap((c) => c.uncommitted.filter((u) => u.files.length)) ?? []);
  const nothing = !!preview && preview.every((c) => c.status === "up_to_date") && !work.some((u) => heads.includes(u.branch));
  const canGo = !!preview && preview.length === heads.length && !blocked && !nothing && !!heads.length;
  const one = preview?.length === 1 ? preview[0] : null;
  const addable = pickable(branches, lanes, [base, ...heads]).filter((b) => b !== base && !heads.includes(b));
  const after = conflicting ? (preview ?? []).slice(preview!.indexOf(conflicting) + 1).map((c) => c.head) : [];

  return (
    <Modal
      title="Bring together"
      size="lg"
      onClose={onClose}
      footer={
        <>
          <Button variant="ghost" onClick={onClose}>
            Cancel
          </Button>
          <Button variant="primary" busy={busy === "merge"} disabled={!canGo} onClick={() => void go()}>
            {conflicting ? (preview!.indexOf(conflicting) ? "Bring in, then reconcile" : "Reconcile") : `Bring into ${base}`}
          </Button>
        </>
      }
    >
      <div className="mb-4 flex flex-col gap-3">
        <Field label="Into" className="mb-0!">
          {(id) => (
            <Picker
              id={id}
              label="Into"
              variant="field"
              mono
              icon={<IconBranch size={13} />}
              value={base}
              options={branchOptions(branches, lanes, [base])}
              searchable
              onChange={(b) => {
                setBase(b);
                setHeads((hs) => hs.filter((h) => h !== b));
              }}
              className="w-auto max-w-72 min-w-44"
            />
          )}
        </Field>
        <div>
          <h3 className="mb-1.5 text-xs font-medium text-muted">{heads.length > 1 ? "Bring in, in this order" : "Bring in"}</h3>
          <Heads
            heads={preview && preview.length === heads.length ? preview.map((c) => c.head) : heads}
            preview={preview}
            stops={conflicting?.head ?? null}
            onLeave={(h) => setHeads((hs) => hs.filter((x) => x !== h))}
          />
          {addable.length || heads.length ? (
            adding ? (
              <BranchChooser
                branches={pickable(branches, lanes, heads).filter((b) => b !== base)}
                chosen={heads}
                lanes={lanes}
                onToggle={(b, on) => setHeads((hs) => (on ? [...hs, b] : hs.filter((x) => x !== b)))}
                onDone={() => setAdding(false)}
              />
            ) : (
              <Button size="sm" variant="ghost" className="mt-2" onClick={() => setAdding(true)}>
                Add branches
              </Button>
            )
          ) : null}
        </div>
        {heads.length ? (
          <Checkbox
            label={`Archive ${listText(heads)} after merging`}
            description="Puts it away like git branch -d would, but keeps the branch and its history. Without this it stays where it is, and can be merged again."
            checked={archive}
            onValue={setArchive}
          />
        ) : null}
      </div>

      <ErrorLine error={error} />
      {!heads.length ? (
        <p className="text-sm text-muted">Choose what to bring into {base}.</p>
      ) : !preview ? (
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
              <Ref>{base}</Ref> already contains everything from {listText(heads)}.
            </p>
          ) : conflicting ? (
            <Note tone="warn">
              {preview.indexOf(conflicting) ? <>What comes before goes in now. </> : null}
              <Ref>{conflicting.head}</Ref> and <Ref>{base}</Ref> changed the same lines in {count(conflicting.conflicts.length, "file")}, so it stops there: a Reconcile step in a chat
              on <Ref>{base}</Ref> finishes that merge{after.length ? `, then ${listText(after)} follow` : ""}. <Ref>{base}</Ref> doesn&apos;t change until then.
            </Note>
          ) : (
            <p className="text-sm text-muted">
              {work.length ? "No conflicts in what is committed so far; the files below are checked when you bring them in." : "No conflicts. One click, no agent."}{" "}
              {one && one.behind > 0 ? `${base} has ${count(one.behind, "commit")} of its own, which stay.` : null}
            </p>
          )}

          {conflicting && !blocked ? <ReconcileOptions projectId={project.id} branch={base} choice={choice} onChange={setChoice} /> : null}

          {conflicting ? (
            <Section title={`Changed on both sides (${conflicting.head})`}>
              <Rows items={conflicting.conflicts} render={(f) => <span className="truncate font-mono text-xs text-warn">{f}</span>} />
            </Section>
          ) : null}

          {work.map((u) => (
            <Uncommitted key={u.branch} work={u} />
          ))}

          {one?.commits.length ? (
            <Section title={count(one.commits.length, "commit")}>
              <Rows items={one.commits} render={(c) => <span className="truncate text-sm text-fg">{c.replace(/^[0-9a-f]{7,40} /, "")}</span>} />
            </Section>
          ) : null}
          {one?.files.length ? (
            <Section title={count(one.files.length, "changed file")}>
              <Rows items={one.files} render={(f) => <FileRow file={f} />} />
            </Section>
          ) : null}
        </div>
      )}
    </Modal>
  );
}

const HEAD_ROW = 36;
const CHOICE_ROW = 34;

/** What comes in, in order; only the rows in view are drawn, however many there are. */
function Heads({ heads, preview, stops, onLeave }: { heads: string[]; preview: BranchCompare[] | null; stops: string | null; onLeave: (h: string) => void }) {
  if (!heads.length) return null;
  return (
    <VirtualRows
      count={heads.length}
      rowHeight={HEAD_ROW}
      role="list"
      aria-label="Branches to bring in"
      className="border-y border-line-soft"
      style={{ height: Math.min(heads.length, 8) * HEAD_ROW }}
      render={(i, style) => {
        const h = heads[i];
        const c = preview?.find((x) => x.head === h);
        return (
          <div key={h} role="listitem" style={style} className={cx("flex min-w-0 items-center gap-3", i > 0 && "border-t border-line-soft")}>
            {heads.length > 1 ? <span className="w-6 shrink-0 text-right font-mono text-2xs text-faint tabular-nums">{i + 1}</span> : null}
            <BranchName name={h} size={13} className="flex-1 text-xs text-fg" />
            <span className={h === stops ? "shrink-0 text-xs text-warn" : "shrink-0 text-xs text-faint max-sm:hidden"}>{c ? summary(c) : "…"}</span>
            <Button size="xs" variant="ghost" aria-label={`Leave out ${h}`} onClick={() => onLeave(h)}>
              Leave out
            </Button>
          </div>
        );
      }}
    />
  );
}

/** Every branch that could come in, searchable, ticked when it does. */
function BranchChooser({
  branches,
  chosen,
  lanes,
  onToggle,
  onDone,
}: {
  branches: string[];
  chosen: string[];
  lanes: BranchLane[] | undefined;
  onToggle: (b: string, on: boolean) => void;
  onDone: () => void;
}) {
  const [q, setQ] = useState("");
  const options = branchOptions(branches, lanes, chosen);
  const shown = q.trim() ? options.filter((o) => o.label.toLowerCase().includes(q.trim().toLowerCase())) : options;
  return (
    <div className="mt-3 flex flex-col gap-2">
      <div className="flex items-center gap-2">
        <SearchInput autoFocus value={q} onValue={setQ} aria-label="Find a branch" placeholder={`Find among ${branches.length} branches`} className="flex-1" />
        <Button size="sm" variant="ghost" onClick={onDone}>
          Done
        </Button>
      </div>
      {shown.length ? (
        <VirtualRows
          count={shown.length}
          rowHeight={CHOICE_ROW}
          role="list"
          aria-label="Branches you can bring in"
          style={{ height: Math.min(shown.length, 7) * CHOICE_ROW }}
          render={(i, style) => {
            const o = shown[i];
            return (
              <div key={o.value} role="listitem" style={style} className="flex items-center">
                <Checkbox
                  checked={chosen.includes(o.value)}
                  onValue={(on) => onToggle(o.value, on)}
                  label={
                    <span className="flex min-w-0 items-baseline gap-2">
                      <BranchName name={o.value} size={13} className="text-xs" />
                      {o.hint ? <span className="truncate text-2xs text-faint">{o.hint}</span> : null}
                    </span>
                  }
                  className="min-w-0 flex-1"
                />
              </div>
            );
          }}
        />
      ) : (
        <p className="text-xs text-faint">Nothing found</p>
      )}
    </div>
  );
}

function dedupe(work: UncommittedWork[]): UncommittedWork[] {
  const seen = new Set<string>();
  return work.filter((u) => !seen.has(u.branch) && !!seen.add(u.branch));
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
    <ul className="divide-y divide-line-soft rounded-lg bg-field px-3 outline -outline-offset-1 outline-line">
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
        {u.node_online ? `Committed for you on ${u.node_name ?? "its node"} before it comes in.` : `On ${u.node_name ?? "a node"}, which is offline.`}
      </p>
    </Section>
  );
}
