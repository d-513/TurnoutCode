// Delete branches, or only their folders to get disk space back. For one branch (its menu) or for many (the
// All branches panel). Says exactly what would be lost, and needs a separate yes for that.
import { useEffect, useMemo, useState, type ReactNode } from "react";
import type { BranchLane, BranchUsage, DeleteBranchesResponse, DeleteWhat, Project, RefusedBranch } from "../../bindings";
import { api, errorMessage } from "../../api/client";
import { loadGraph } from "../../store/app";
import { relativeTime } from "../../lib/format";
import { Button, cx, ErrorLine, Modal, Segmented, Spinner } from "../../components/ui";
import { Checkbox, SearchInput } from "../../components/form";
import { VirtualRows } from "../code/parts";
import { formatBytes, losses, measuring, offered, sizeText, suggested } from "./cleanup";
import { count, Ref } from "./Reconcile";
import { BranchName } from "../../components/BranchName";

const ROW = 52;

/** Large folders take a node longer than one answer waits. */
const AGAIN_MS = 3000;

export function CleanUpDialog({ project, lanes, branch, what: initial, onClose }: { project: Project; lanes: BranchLane[]; branch?: string; what: DeleteWhat; onClose: () => void }) {
  const [usage, setUsage] = useState<BranchUsage[] | null>(null);
  const [what, setWhat] = useState<DeleteWhat>(initial);
  const [picked, setPicked] = useState<ReadonlySet<string>>(new Set(branch ? [branch] : []));
  const [origin, setOrigin] = useState(false);
  const [chats, setChats] = useState(false);
  const [query, setQuery] = useState("");
  const [accepted, setAccepted] = useState(false);
  /** The second step of deleting many: what would be lost, branch by branch. */
  const [checking, setChecking] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [done, setDone] = useState<DeleteBranchesResponse | null>(null);
  const opened = useMemo(() => Date.now(), []);

  const [tries, setTries] = useState(0);
  useEffect(() => {
    let timer: ReturnType<typeof setTimeout> | undefined;
    let gone = false;
    const load = () =>
      api.branchUsage(project.id).then(
        (u) => {
          if (gone) return;
          setUsage(u);
          if (measuring(u)) timer = setTimeout(load, AGAIN_MS);
        },
        (e) => !gone && setError(errorMessage(e)),
      );
    setError(null);
    void load();
    return () => {
      gone = true;
      clearTimeout(timer);
    };
  }, [project.id, tries]);

  const here = useMemo(() => new Set(lanes.filter((l) => l.on_hub).map((l) => l.branch)), [lanes]);
  const list = useMemo(() => (usage ? offered(usage, { what, defaultBranch: project.default_branch, here }) : []), [usage, what, project.default_branch, here]);
  const free = list.filter((u) => !u.blocked);
  const chosen = free.filter((u) => picked.has(u.branch));
  const lost = chosen.map((u) => ({ u, what: losses(u, { what, origin }) })).filter((x) => x.what.length);
  const hints = free.filter((u) => suggested(u, what, opened));
  const one = branch ? (list.find((u) => u.branch === branch) ?? usage?.find((u) => u.branch === branch)) : undefined;

  const send = async (requests: { branches: string[]; force: boolean }[]) => {
    setBusy(true);
    setError(null);
    const refused: RefusedBranch[] = [];
    let changed = false;
    try {
      for (const { branches, force } of requests) {
        if (!branches.length) continue;
        const res = await api.deleteBranches(project.id, { branches, what, origin: what === "branch" && origin, chats: what === "branch" && chats, force });
        refused.push(...res.refused);
        changed ||= res.deleted.length > 0;
        setDone((d) => ({ deleted: [...(d?.deleted ?? []), ...res.deleted], refused: [...refused] }));
      }
    } catch (e) {
      setError(errorMessage(e));
    } finally {
      setBusy(false);
      if (changed) await loadGraph(project.id).catch(() => {});
    }
  };
  const go = () => {
    if (!branch && lost.length && !checking) return setChecking(true);
    // Forced only where the user saw what is lost: anything new on the others since then is refused, and shown.
    const forced = new Set(lost.map((x) => x.u.branch));
    const names = chosen.map((u) => u.branch);
    void send([
      { branches: names.filter((b) => !forced.has(b)), force: false },
      { branches: names.filter((b) => forced.has(b)), force: true },
    ]);
  };

  if (done) return <Results what={what} res={done} busy={busy} error={error} onForce={(r) => void send([{ branches: r.map((x) => x.branch), force: true }])} onClose={onClose} />;

  const options =
    what === "branch" ? (
      <div className="flex flex-col gap-2.5">
        {project.origin_url && (branch ? one?.on_origin : true) ? (
          <Checkbox checked={origin} onValue={(v) => (setOrigin(v), setAccepted(false))} label="Also on origin" description={origin ? "Other people lose it there too." : branch ? "Its copy on origin stays." : "Their copies on origin stay."} />
        ) : null}
        {!branch || one?.chats ? (
          <Checkbox
            checked={chats}
            onValue={setChats}
            label={branch ? `Also its ${one!.chats === 1 ? "chat" : `${one!.chats} chats`}` : "Also their chats"}
            description={chats ? "The conversations are deleted as well." : "Chats stay readable, and can go on on another branch."}
          />
        ) : null}
      </div>
    ) : null;
  const accept = lost.length ? (
    <Checkbox
      checked={accepted}
      onValue={setAccepted}
      label={lost.length === 1 ? "Delete it although this work is lost" : `Delete these ${lost.length} branches although their work is lost`}
    />
  ) : null;
  const ready = chosen.length > 0 && (!lost.length || accepted || (!branch && !checking));
  const action =
    what === "folders"
      ? `Free ${chosen.length ? sizeText(chosen).replace("size unknown", "space") : "space"}`
      : branch
        ? "Delete branch"
        : checking || !lost.length
          ? `Delete ${count(chosen.length, "branch", "branches")}`
          : "Check what would be lost";

  const footer = (
    <>
      {!branch && usage ? (
        <span className="mr-auto min-w-0 truncate text-xs text-muted tabular-nums">
          {chosen.length ? `${count(chosen.length, "branch", "branches")}, ${sizeText(chosen)}` : "Nothing selected"}
        </span>
      ) : null}
      <Button variant="ghost" onClick={checking ? () => setChecking(false) : onClose}>
        {checking ? "Back" : "Cancel"}
      </Button>
      <Button variant={what === "folders" ? "primary" : "danger"} busy={busy} disabled={!ready} onClick={go}>
        {action}
      </Button>
    </>
  );

  if (branch) {
    return (
      <Modal title={what === "branch" ? `Delete ${branch}?` : `Free disk space of ${branch}`} onClose={onClose} footer={footer}>
        <ErrorLine error={error} />
        {!usage && !error ? <Measuring /> : null}
        {usage && !one ? <p className="text-sm text-muted">Turnout has no copy of this branch, so there is nothing to delete here.</p> : null}
        {one ? (
          <div className="flex flex-col gap-4 text-sm leading-relaxed text-muted">
            {one.blocked ? (
              <p className="text-fg">Not now: {one.blocked}</p>
            ) : what === "folders" && !one.folders.length ? (
              <p>No node has a folder for it, so it takes up no space.</p>
            ) : (
              <>
                {one.folders.length ? <Folders usage={one} /> : null}
                {lost.length ? null : <p>{what === "folders" ? <FoldersHint one /> : one.merged_into ? <>It is merged into <Ref>{one.merged_into}</Ref>, so its commits stay there.</> : "Its commits are in other branches too, so no work is lost."}</p>}
                {lost.length ? <Lost items={lost[0].what} /> : null}
                {options}
                {accept}
              </>
            )}
          </div>
        ) : null}
      </Modal>
    );
  }

  if (checking) {
    return (
      <Modal title={lost.length === 1 ? "Work in one branch would be lost" : `Work in ${lost.length} branches would be lost`} size="lg" onClose={onClose} footer={footer}>
        <ErrorLine error={error} />
        <p className="mb-3 text-sm text-muted">
          This exists nowhere else.
          {chosen.length > lost.length ? ` The other ${chosen.length - lost.length === 1 ? "branch" : `${chosen.length - lost.length} branches`} can go without losing anything.` : ""}
        </p>
        <ul className="mb-4 max-h-[45vh] overflow-y-auto border-t border-line">
          {lost.map((x) => (
            <li key={x.u.branch} className="flex flex-wrap items-baseline gap-x-3 border-b border-line py-2">
              <BranchName name={x.u.branch} size={13} className="flex-1 text-xs text-fg" />
              <span className="text-xs text-err max-sm:order-last max-sm:w-full sm:max-w-[60%] sm:text-right">{x.what.join(", ")}</span>
              <button type="button" className="shrink-0 rounded text-xs text-muted underline underline-offset-2 hover:text-fg" onClick={() => setPicked((p) => without(p, x.u.branch))}>
                Keep it
              </button>
            </li>
          ))}
        </ul>
        {accept ?? <p className="text-sm text-fg">Nothing would be lost any more.</p>}
      </Modal>
    );
  }

  const words = query.toLowerCase().split(/\s+/).filter(Boolean);
  const shown = list.filter((u) => words.every((w) => u.branch.toLowerCase().includes(w)));
  const pickable = shown.filter((u) => !u.blocked);
  const all = pickable.length > 0 && pickable.every((u) => picked.has(u.branch));
  return (
    <Modal title="Clean up branches" size="lg" onClose={onClose} footer={footer}>
      <ErrorLine error={error} />
      {error && !usage ? (
        <Button size="sm" onClick={() => setTries((n) => n + 1)}>
          Try again
        </Button>
      ) : null}
      <Segmented<DeleteWhat>
        label="What to delete"
        size="md"
        value={what}
        onChange={(w) => {
          setWhat(w);
          setAccepted(false);
          // Picked because a folder can go is not picked to be deleted.
          setPicked(new Set());
        }}
        options={[
          { value: "folders", label: "Only folders" },
          { value: "branch", label: "Delete branches" },
        ]}
      />
      <p className="mt-2 mb-3 text-xs leading-relaxed text-pretty text-muted">{what === "folders" ? <FoldersHint /> : "The branches go everywhere in Turnout, together with their folders on your nodes."}</p>
      {!usage && !error ? <Measuring /> : null}
      {usage && !list.length ? <p className="py-4 text-sm text-muted">{what === "folders" ? "No branch has a folder on a node." : "There is only the default branch."}</p> : null}
      {list.length ? (
        <>
          {list.length > 10 ? <SearchInput aria-label="Search branches" placeholder="Branch name" value={query} onValue={setQuery} className="mb-2" /> : null}
          <div className="flex h-9 items-center gap-3 border-b border-line pr-2 text-xs text-muted">
            <Checkbox
              aria-label="Select all"
              checked={all}
              indeterminate={!all && pickable.some((u) => picked.has(u.branch))}
              disabled={!pickable.length}
              onValue={(v) => setPicked((p) => new Set(v ? [...p, ...pickable.map((u) => u.branch)] : [...p].filter((b) => !pickable.some((u) => u.branch === b))))}
            />
            {hints.length ? (
              <button type="button" className="min-w-0 rounded text-left text-fg underline underline-offset-2" onClick={() => setPicked(new Set(hints.map((u) => u.branch)))}>
                {what === "folders" ? "Select merged and quiet ones" : "Select merged ones"}, {sizeText(hints)}
              </button>
            ) : null}
            <span className="ml-auto shrink-0 max-sm:hidden">Size on disk</span>
          </div>
          <VirtualRows
            count={shown.length}
            rowHeight={ROW}
            role="list"
            aria-label="Branches to clean up"
            className="h-[min(44vh,26rem)]"
            render={(i, style) => (
              <UsageRow
                key={shown[i].branch}
                style={style}
                usage={shown[i]}
                lost={losses(shown[i], { what, origin })}
                checked={picked.has(shown[i].branch) && !shown[i].blocked}
                onCheck={(v) => {
                  setAccepted(false);
                  setPicked((p) => (v ? new Set([...p, shown[i].branch]) : without(p, shown[i].branch)));
                }}
              />
            )}
          />
          {options ? <div className="mt-3 border-t border-line pt-3">{options}</div> : null}
        </>
      ) : null}
    </Modal>
  );
}

const without = (s: ReadonlySet<string>, b: string) => new Set([...s].filter((x) => x !== b));

const FoldersHint = ({ one }: { one?: boolean }) => (
  <>
    {one ? "The branch, its commits and uncommitted changes stay" : "Branches, commits and uncommitted changes stay"} in Turnout. The next chat gets a new folder, and has to install packages and build again.
  </>
);

const Measuring = () => (
  <p role="status" className="flex items-center gap-2 py-4 text-sm text-muted">
    <Spinner /> Measuring the folders on your nodes
  </p>
);

function Lost({ items }: { items: ReactNode[] }) {
  return (
    <div role="alert" className="text-fg">
      This would be lost, it exists nowhere else:
      <ul className="mt-1 list-disc pl-5 text-err">
        {items.map((x, i) => (
          <li key={i}>{x}</li>
        ))}
      </ul>
    </div>
  );
}

function Folders({ usage: u }: { usage: BranchUsage }) {
  return (
    <ul className="border-t border-line">
      {u.folders.map((f) => (
        <li key={f.node_id + f.path} className="flex flex-wrap items-baseline gap-x-3 border-b border-line py-1.5 text-xs">
          <span className="shrink-0 text-fg">{f.node_name}</span>
          <span className="min-w-0 flex-1 truncate font-mono text-2xs text-faint" title={f.path}>
            {f.path}
          </span>
          <span className="shrink-0 text-fg tabular-nums">{f.bytes == null ? (f.node_online ? "measuring" : "offline") : formatBytes(f.bytes)}</span>
          {f.stashes.length ? (
            <span className="basis-full text-2xs text-warn" title={f.stashes.join("\n")}>
              {f.stashes.length === 1 ? "A stash" : `${f.stashes.length} stashes`} made on it there: {f.stashes[0]}
            </span>
          ) : null}
        </li>
      ))}
    </ul>
  );
}

function UsageRow({ usage: u, lost, checked, style, onCheck }: { usage: BranchUsage; lost: string[]; checked: boolean; style: React.CSSProperties; onCheck: (v: boolean) => void }) {
  const facts = [
    u.merged_into ? `Merged into ${u.merged_into}` : !u.last_activity_at ? "Left over" : `Last touched ${relativeTime(u.last_activity_at)}`,
    ...u.folders.map((f) => (f.node_online ? `on ${f.node_name}` : `on ${f.node_name} (offline)`)),
  ].join(", ");
  return (
    <label role="listitem" style={style} className={cx("flex items-center gap-3 border-b border-line-soft pr-2", u.blocked ? "cursor-not-allowed" : "cursor-pointer hover:bg-fg/[0.03]")}>
      <Checkbox aria-label={u.branch} checked={checked} disabled={!!u.blocked} onValue={onCheck} />
      <span className="min-w-0 flex-1">
        <BranchName name={u.branch} size={13} className={cx("flex text-xs leading-5", u.blocked ? "text-faint" : "text-fg")} />
        <span className="block truncate text-2xs text-faint">
          {u.blocked ?? (
            <>
              {facts}
              {lost.length ? <span className="text-warn">, would lose {lost.join(", ")}</span> : null}
            </>
          )}
        </span>
      </span>
      <span className={cx("shrink-0 text-xs tabular-nums", u.folders.length ? "text-fg" : "text-faint")}>{sizeText([u])}</span>
    </label>
  );
}

function Results({
  what,
  res,
  busy,
  error,
  onForce,
  onClose,
}: {
  what: DeleteWhat;
  res: DeleteBranchesResponse;
  busy: boolean;
  error: string | null;
  onForce: (refused: RefusedBranch[]) => void;
  onClose: () => void;
}) {
  const [accepted, setAccepted] = useState(false);
  const freed = res.deleted.reduce((n, d) => n + d.freed_bytes, 0);
  const notes = res.deleted.filter((d) => d.note);
  const forceable = res.refused.filter((r) => r.can_force);
  const n = res.deleted.length;
  return (
    <Modal
      title={n ? (what === "folders" ? `${formatBytes(freed)} freed` : `${count(n, "branch", "branches")} deleted`) : "Nothing was deleted"}
      onClose={onClose}
      footer={
        <>
          <Button variant={forceable.length ? "ghost" : "primary"} onClick={onClose}>
            {!forceable.length ? "Done" : forceable.length === 1 ? "Leave it" : "Leave them"}
          </Button>
          {forceable.length ? (
            <Button variant="danger" busy={busy} disabled={!accepted} onClick={() => onForce(forceable)}>
              Delete {forceable.length === 1 ? "it" : `these ${forceable.length}`} anyway
            </Button>
          ) : null}
        </>
      }
    >
      <ErrorLine error={error} />
      <div className="flex flex-col gap-4 text-sm leading-relaxed text-muted">
        {what === "branch" && freed ? <p>That freed {formatBytes(freed)} on your nodes.</p> : null}
        {notes.length ? <Reasons title="Worth knowing" items={notes.map((d) => [d.branch, d.note!])} /> : null}
        {res.refused.length ? <Reasons title={what === "folders" ? "Folders that were kept" : res.refused.length === 1 ? "One branch was kept" : `${res.refused.length} branches were kept`} items={res.refused.map((r) => [r.branch, r.reason])} /> : null}
        {forceable.length ? <Checkbox checked={accepted} onValue={setAccepted} label="I don't need this work any more" /> : null}
      </div>
    </Modal>
  );
}

function Reasons({ title, items }: { title: string; items: [string, string][] }) {
  return (
    <section>
      <h3 className="mb-1 text-xs font-medium text-fg">{title}</h3>
      <ul className="max-h-56 overflow-y-auto border-t border-line">
        {items.map(([b, why]) => (
          <li key={b} className="border-b border-line py-1.5">
            <span className="block truncate font-mono text-xs text-fg">{b}</span>
            <span className="block text-xs text-muted">{why}</span>
          </li>
        ))}
      </ul>
    </section>
  );
}
