// Committing from wherever uncommitted work is shown: the chat, the timeline, the Code page's Changes.
// One form: a message (an agent on the branch's node suggests one; what the user types wins), the files,
// Commit and Commit and push. While an agent works on the branch the commit waits for the end of its turn.
import { NEEDS_HUB, useHubLink } from "../../api/hub";
import { useEffect, useRef, useState, type CSSProperties } from "react";
import type { BranchLane, CommitOutcome, CommitSuggestion, FileDiff, PendingCommit, Project, ProjectId, UncommittedInfo, UnfinishedKind, UnfinishedOp } from "../../bindings";
import { api, errorMessage } from "../../api/client";
import { cancelCommit, commitBranch, createBlock, notify, useApp } from "../../store/app";
import { href, navigate } from "../../lib/router";
import { splitRequest } from "./split";
import { harnessLabel, relativeTime } from "../../lib/format";
import { Button, cx, Modal, Spinner, toneText, useHint } from "../../components/ui";
import { Popover } from "../../components/Popover";
import { TextArea } from "../../components/form";
import { CHANGE } from "../code/tree";
import { keys, mod } from "../code/keys";
import { BranchName } from "../../components/BranchName";
import { IconAlert, IconChevronDown, IconCode, IconCommit, IconUncommitted } from "../../components/icons";

export const UNFINISHED: Record<UnfinishedKind, { what: string; end: string }> = {
  merge: { what: "merge", end: "finish the merge" },
  rebase: { what: "rebase", end: "go on with the rebase" },
  cherry_pick: { what: "cherry-pick", end: "finish the cherry-pick" },
  revert: { what: "revert", end: "finish the revert" },
};

/** What Git would call the commit that ends `u`. */
export const standardMessage = (u: UnfinishedOp, branch: string) => (u.kind === "merge" ? `Merge ${u.theirs ?? "the other branch"} into ${branch}` : `Finish the ${UNFINISHED[u.kind].what}`);

/** An agent is at work on the branch: a commit now would wait for its turn to end. */
export const agentAtWork = (lane: BranchLane | undefined) => !!lane?.blocks.some((b) => b.status === "running" || b.status === "needs_approval");

/** Something to commit: changed files, or an unfinished merge. */
export const canCommit = (lane: BranchLane | undefined) => !!lane && (!!lane.dirty?.files || !!lane.dirty?.unfinished);

// Asked once per state of the work (`version`), however often the form opens.
const asked = new Map<string, Promise<CommitSuggestion>>();
export const forgetSuggestions = () => asked.clear();

function useSuggestion(projectId: ProjectId, branch: string, version: string | null) {
  const [got, setGot] = useState<{ key: string; data?: CommitSuggestion; failed?: boolean } | null>(null);
  const key = version === null ? null : `${projectId}\n${branch}\n${version}`;
  useEffect(() => {
    if (key === null) return;
    let live = true;
    let p = asked.get(key);
    if (!p) {
      p = api.suggestCommit(projectId, branch);
      asked.set(key, p);
      p.catch(() => asked.delete(key));
    }
    p.then(
      (data) => live && setGot({ key, data }),
      () => live && setGot({ key, failed: true }),
    );
    return () => {
      live = false;
    };
  }, [key]);
  const mine = got?.key === key ? got : null;
  return { data: mine?.data, loading: key !== null && !mine };
}

export function CommitForm({
  projectId,
  branch,
  message,
  onMessage,
  version,
  autoSuggest,
  files,
  unfinished,
  working,
  blocked,
  canPush,
  beforeCommit,
  onDone,
  lane,
  onLeave,
  autoFocus,
  className,
  style,
}: {
  projectId: ProjectId;
  branch: string;
  message: string;
  onMessage: (message: string) => void;
  /** Changes whenever the uncommitted work does; a new one asks for a new suggestion. */
  version: string;
  /** Ask for a suggestion at once, else only when the user wants one. */
  autoSuggest: boolean;
  /** Listed when given. */
  files?: FileDiff[] | null;
  unfinished?: UnfinishedOp | null;
  /** An agent works on the branch: the commit is made when its turn ends. */
  working: boolean;
  /** Why it can't be committed now. */
  blocked?: string | null;
  canPush: boolean;
  /** Runs first; throwing stops the commit and says why. */
  beforeCommit?: () => Promise<void>;
  onDone?: (res: CommitOutcome) => void;
  /** The branch as the timeline has it: offers to split the work into several commits. */
  lane?: BranchLane;
  /** A chat was started for the split. */
  onLeave?: () => void;
  autoFocus?: boolean;
  className?: string;
  style?: CSSProperties;
}) {
  const [wanted, setWanted] = useState(autoSuggest);
  const s = useSuggestion(projectId, branch, wanted ? version : null);
  const [busy, setBusy] = useState<"commit" | "push" | "split" | null>(null);
  // The user's own words are never replaced, not even by a suggestion that arrives later.
  const typed = useRef(message.trim() !== "");
  useEffect(() => {
    if (s.data && !typed.current) onMessage(s.data.message);
  }, [s.data]);

  const standard = unfinished ? standardMessage(unfinished, branch) : "";
  const text = message.trim() || standard;
  const after = working ? " after this turn" : "";
  const submit = async (push: boolean) => {
    if (!text || busy || blocked) return;
    setBusy(push ? "push" : "commit");
    try {
      await beforeCommit?.();
    } catch (e) {
      notify("error", `Not committed: ${errorMessage(e)}`);
      setBusy(null);
      return;
    }
    try {
      const res = await commitBranch(projectId, { branch, message: text, push });
      typed.current = false;
      onMessage("");
      onDone?.(res);
    } catch {
      // Said by `commitBranch`.
    }
    setBusy(null);
  };

  const groups = !unfinished && lane ? (s.data?.groups ?? []) : [];
  const split = async () => {
    if (!lane || busy) return;
    setBusy("split");
    try {
      const b = await createBlock(projectId, splitRequest(lane, groups, s.data?.agent ?? null));
      onLeave?.();
      navigate({ name: "block", blockId: b.id, tab: "session" });
    } catch (e) {
      notify("error", `Not split: ${errorMessage(e)}`);
    }
    setBusy(null);
  };

  const suggested = s.data?.message;
  const by = s.data ? (s.data.agent ? `Suggested by ${harnessLabel(s.data.agent)}` : "Suggested from the changed files") : null;
  return (
    <section aria-label="Commit" className={cx("flex flex-col gap-2", className)} style={style}>
      {unfinished ? (
        <p className="rounded-md bg-warn/10 px-2.5 py-2 text-sm text-fg">
          The {UNFINISHED[unfinished.kind].what}
          {unfinished.theirs ? <> of <span className="font-mono text-xs">{unfinished.theirs}</span></> : null} is unfinished.{" "}
          {unfinished.conflicts.length
            ? `Resolve ${unfinished.conflicts.length === 1 ? "1 file" : `${unfinished.conflicts.length} files`}, then commit to ${UNFINISHED[unfinished.kind].end}.`
            : `Commit to ${UNFINISHED[unfinished.kind].end}.`}
        </p>
      ) : null}
      <TextArea
        autoGrow
        rows={2}
        maxHeight={180}
        autoFocus={autoFocus}
        aria-label="Commit message"
        placeholder={s.loading && !standard ? "Writing a message…" : standard || `Message, ${keys("Mod+Enter")} to commit`}
        value={message}
        onValue={(m) => {
          typed.current = m.trim() !== "";
          onMessage(m);
        }}
        onKeyDown={(e) => {
          if (!mod(e) || e.key !== "Enter") return;
          e.preventDefault();
          void submit(false);
        }}
      />
      <div className="flex min-h-6 flex-wrap items-center gap-x-3 gap-y-1 text-xs text-faint" aria-live="polite">
        {!wanted ? (
          <Button variant="ghost" size="xs" className="-ml-2" onClick={() => setWanted(true)}>
            Suggest a message
          </Button>
        ) : s.loading ? (
          <span className="inline-flex items-center gap-2">
            <Spinner /> Writing a suggestion
          </span>
        ) : by ? (
          <span>{by}</span>
        ) : (
          <span>No suggestion this time</span>
        )}
        {suggested && message.trim() !== suggested ? (
          <Button variant="ghost" size="xs" onClick={() => onMessage(suggested)}>
            Use the suggestion
          </Button>
        ) : null}
      </div>
      {files?.length ? <FileList projectId={projectId} branch={branch} files={files} onInspect={onLeave} /> : null}
      {working ? <p className="text-xs text-muted">An agent is working on {branch}. The commit is made when its turn ends.</p> : null}
      {blocked ? <p className="text-xs text-muted">{blocked}</p> : null}
      {groups.length >= 2 ? (
        <p className="text-xs text-muted">
          These look like {groups.length} things: {groups.map((g) => g.message).join("; ")}.
        </p>
      ) : null}
      <div className="flex flex-wrap items-center justify-end gap-2">
        {groups.length >= 2 ? (
          <Button
            size="sm"
            variant="ghost"
            className="mr-auto"
            busy={busy === "split"}
            disabled={!!busy || working}
            title={working ? "An agent is working on this branch" : "An agent commits them one by one, without changing code"}
            onClick={() => void split()}
          >
            Split into {groups.length} commits
          </Button>
        ) : null}
        {canPush ? (
          <Button size="sm" busy={busy === "push"} disabled={!text || !!blocked || !!busy} onClick={() => void submit(true)}>
            Commit and push{after}
          </Button>
        ) : null}
        <Button variant="primary" size="sm" icon={<IconCommit size={14} />} busy={busy === "commit"} disabled={!text || !!blocked || !!busy} title={blocked ?? `Commit everything on ${branch}`} onClick={() => void submit(false)}>
          {unfinished ? `Commit and ${UNFINISHED[unfinished.kind].end}` : "Commit"}
          {after}
        </Button>
      </div>
    </section>
  );
}

function FileList({
  projectId,
  branch,
  files,
  onInspect,
}: {
  projectId: ProjectId;
  branch: string;
  files: FileDiff[];
  onInspect?: () => void;
}) {
  const added = files.reduce((n, f) => n + f.added, 0);
  const deleted = files.reduce((n, f) => n + f.deleted, 0);
  return (
    <div className="text-xs">
      <p className="flex h-6 items-center gap-2 text-muted">
        <span className="font-medium text-fg">{`${files.length} file${files.length === 1 ? "" : "s"}`}</span>
        <span className="tabular-nums">
          <span className="text-ok">+{added}</span> <span className="text-err">−{deleted}</span>
        </span>
      </p>
      <ul className="max-h-48 overflow-y-auto border-t border-line-soft">
        {files.map((f) => {
          const at = f.path.lastIndexOf("/");
          const c = CHANGE[f.status];
          return (
            <li key={f.path} title={`${c.label}: ${f.path}`} className="border-b border-line-soft">
              <a
                href={href({ name: "code", projectId, branch, path: f.path, view: "changes" })}
                onClick={() => onInspect?.()}
                className="flex h-6 items-center gap-2 rounded px-0.5 hover:bg-fg/[0.045]"
              >
                <span className={cx("w-3 shrink-0 text-center font-mono text-2xs font-bold", toneText(c.tone))} aria-label={c.label}>
                  {c.letter}
                </span>
                <span className="shrink-0 text-fg">{f.path.slice(at + 1)}</span>
                <span className="min-w-0 flex-1 truncate text-faint">{at > 0 ? f.path.slice(0, at) : ""}</span>
                {f.binary ? (
                  <span className="shrink-0 text-faint">binary</span>
                ) : (
                  <span className="shrink-0 tabular-nums">
                    <span className="text-ok">+{f.added}</span> <span className="text-err">−{f.deleted}</span>
                  </span>
                )}
              </a>
            </li>
          );
        })}
      </ul>
    </div>
  );
}

/**
 * Unified uncommitted-changes & quick-commit widget: shows uncommitted status and lets the user
 * quick-commit (including AI message generation and push) directly from an inline popover without
 * navigating away to the Code tab, while still offering a one-click link to inspect diffs in Code.
 */
export function CommitWidget({
  project,
  lane,
  dirty,
  projectId,
  branch,
  size = "full",
  align = "end",
  className,
}: {
  project: Project | undefined;
  lane: BranchLane | undefined;
  dirty?: UncommittedInfo | null;
  projectId: ProjectId;
  branch: string;
  /** `full`: uncommitted count + Commit cue (top bar); `label`: "N uncommitted"; `count`: "N". */
  size?: "full" | "label" | "count";
  align?: "start" | "end";
  className?: string;
}) {
  const [open, setOpen] = useState(false);
  const anchor = useRef<HTMLButtonElement>(null);
  const nodes = useApp((s) => s.nodes);
  const hint = useHint();
  const offline = useHubLink().state === "offline";
  const info = dirty ?? lane?.dirty ?? null;
  const filesCount = info?.files ?? 0;
  const unfinished = info?.unfinished ?? null;

  if (lane?.pending_commit) {
    return (
      <span className={cx("inline-flex min-w-0 shrink-0 items-center gap-2", className)}>
        {filesCount > 0 ? (
          <span data-testid="uncommitted" className="inline-flex shrink-0 items-center gap-1 text-2xs font-medium text-warn">
            <IconUncommitted size={12} className="shrink-0" />
            <span className="tabular-nums">{filesCount}</span>
          </span>
        ) : null}
        <PendingCommitNote projectId={projectId} branch={branch} pending={lane.pending_commit} />
      </span>
    );
  }
  if (!filesCount && !unfinished) return null;

  const node = info?.node_name ? nodes?.find((n) => n.name === info.node_name) : undefined;
  const online = !info?.node_name || (node ? node.status === "online" || node.status === "draining" : info.node_online);
  const where = info?.node_name ? `on ${info.node_name}` : "kept in Turnout";
  const countText =
    filesCount > 0
      ? `${filesCount} uncommitted file${filesCount === 1 ? "" : "s"}`
      : unfinished
        ? `Unfinished ${UNFINISHED[unfinished.kind].what}`
        : "Uncommitted changes";
  const title = info
    ? `${countText} ${where}, synced ${relativeTime(info.synced_at)}.${online ? "" : ` ${info.node_name} is offline, so anything newer is not here yet.`}`
    : countText;
  const working = agentAtWork(lane);

  return (
    <>
      {size === "full" ? (
        <button
          ref={anchor}
          type="button"
          data-testid="uncommitted"
          aria-haspopup="dialog"
          aria-expanded={open}
          aria-label={`${title} Quick commit or inspect diff`}
          {...hint(title)}
          onClick={() => setOpen((o) => !o)}
          className={cx(
            "inline-flex h-7 shrink-0 items-center gap-1.5 rounded-lg border border-line bg-overlay/80 px-2 text-xs hover:border-line-strong hover:bg-fg/[0.06] pointer-coarse:h-10",
            open && "border-line-strong bg-fg/[0.06]",
            className,
          )}
        >
          <span className="inline-flex items-center gap-1 font-medium text-warn">
            <IconUncommitted size={12} className="shrink-0" />
            <span className="whitespace-nowrap tabular-nums">
              {filesCount > 0 ? `${filesCount} uncommitted` : unfinished ? `Unfinished ${UNFINISHED[unfinished.kind].what}` : "Uncommitted"}
            </span>
            {!online ? (
              <span className="inline-flex shrink-0 items-center gap-0.5">
                <IconAlert size={11} />
                offline
              </span>
            ) : null}
          </span>
          <span aria-hidden className="h-3 w-px bg-line-strong" />
          <span className="inline-flex items-center gap-1 font-medium text-fg">
            <IconCommit size={13} className="shrink-0" />
            <span className="whitespace-nowrap">{working ? "Commit after turn" : "Commit"}</span>
          </span>
          <IconChevronDown size={11} className="shrink-0 text-faint" />
        </button>
      ) : (
        <button
          ref={anchor}
          type="button"
          data-testid="uncommitted"
          aria-haspopup="dialog"
          aria-expanded={open}
          aria-label={`${title} Quick commit or inspect diff`}
          {...hint(title)}
          onClick={(e) => {
            e.stopPropagation();
            setOpen((o) => !o);
          }}
          className={cx(
            "inline-flex min-w-0 shrink-0 items-center gap-1 rounded px-1 py-0.5 text-2xs font-medium text-warn hover:bg-warn/10",
            open && "bg-warn/10",
            className,
          )}
        >
          <IconUncommitted size={12} className="shrink-0" />
          {size === "count" ? <span className="tabular-nums">{filesCount}</span> : <span className="whitespace-nowrap">{filesCount} uncommitted</span>}
          {!online ? (
            <span className="inline-flex shrink-0 items-center gap-1">
              <IconAlert size={11} />
              {size === "count" ? null : "offline"}
            </span>
          ) : null}
        </button>
      )}
      {open ? (
        <Popover anchor={anchor} align={align} onClose={() => setOpen(false)} className="w-[min(28rem,calc(100vw-1rem))] p-3">
          <CommitPopoverBody
            project={project}
            projectId={projectId}
            branch={branch}
            lane={lane}
            info={info}
            online={online}
            where={where}
            offline={offline}
            onClose={() => setOpen(false)}
          />
        </Popover>
      ) : null}
    </>
  );
}

function CommitPopoverBody({
  project,
  projectId,
  branch,
  lane,
  info,
  online,
  where,
  offline,
  onClose,
}: {
  project: Project | undefined;
  projectId: ProjectId;
  branch: string;
  lane: BranchLane | undefined;
  info: UncommittedInfo | null;
  online: boolean;
  where: string;
  offline: boolean;
  onClose: () => void;
}) {
  const [message, setMessage] = useState("");
  const [files, setFiles] = useState<FileDiff[] | null>(null);
  useEffect(() => {
    let live = true;
    api.codeDiff(projectId, { branch }).then(
      (d) => live && setFiles(d.files.filter((f) => f.status !== "env")),
      () => live && setFiles([]),
    );
    return () => {
      live = false;
    };
  }, [projectId, branch]);
  return (
    <div role="dialog" aria-label={`Commit on ${branch}`} className="flex flex-col gap-2.5" style={{ "--control-h": "32px" } as CSSProperties}>
      <div className="flex items-start justify-between gap-2 border-b border-line-soft pb-2">
        <div className="min-w-0">
          <BranchName name={branch} size={13} className="text-xs font-medium text-fg" />
          {info ? (
            <p className="mt-0.5 truncate text-xs text-faint">
              {where}, synced {relativeTime(info.synced_at)}
              {!online ? <span className="ml-1.5 text-warn">Node offline</span> : null}
            </p>
          ) : null}
        </div>
        <a
          href={href({ name: "code", projectId, branch, view: "changes" })}
          onClick={onClose}
          className="inline-flex h-7 shrink-0 items-center gap-1 rounded-lg px-2 text-xs font-medium text-muted hover:bg-fg/[0.06] hover:text-fg"
        >
          <IconCode size={13} />
          Inspect diff
        </a>
      </div>
      <CommitForm
        projectId={projectId}
        branch={branch}
        message={message}
        onMessage={setMessage}
        version={`${info?.synced_at ?? 0}`}
        autoSuggest={!offline}
        autoFocus
        files={files}
        unfinished={info?.unfinished}
        working={agentAtWork(lane)}
        blocked={offline ? NEEDS_HUB : null}
        canPush={!!project?.origin_url}
        onDone={onClose}
        lane={lane}
        onLeave={onClose}
      />
    </div>
  );
}

/** The form in a small dialog, for the chat and the timeline. */
export function CommitDialog({ project, lane, onClose }: { project: Project; lane: BranchLane; onClose: () => void }) {
  const [message, setMessage] = useState("");
  const [files, setFiles] = useState<FileDiff[] | null>(null);
  const branch = lane.branch;
  useEffect(() => {
    let live = true;
    api.codeDiff(project.id, { branch }).then(
      (d) => live && setFiles(d.files.filter((f) => f.status !== "env")),
      () => live && setFiles([]),
    );
    return () => {
      live = false;
    };
  }, [project.id, branch]);
  return (
    <Modal title="Commit" description={<BranchName name={branch} />} onClose={onClose}>
      <div style={{ "--control-h": "32px" } as CSSProperties}>
        <CommitForm
          projectId={project.id}
          branch={branch}
          message={message}
          onMessage={setMessage}
          version={`${lane.dirty?.synced_at ?? 0}`}
          autoSuggest
          autoFocus
          files={files}
          unfinished={lane.dirty?.unfinished}
          working={agentAtWork(lane)}
          canPush={!!project.origin_url}
          onDone={onClose}
          lane={lane}
          onLeave={onClose}
        />
      </div>
    </Modal>
  );
}

/**
 * Next to uncommitted work: opens the dialog. Once a commit waits for an agent's turn it says so, and can
 * be called off.
 */
export function CommitButton({ project, lane, className }: { project: Project | undefined; lane: BranchLane | undefined; className?: string }) {
  const [open, setOpen] = useState(false);
  const offline = useHubLink().state === "offline";
  if (!project || !lane) return null;
  if (lane.pending_commit) return <PendingCommitNote projectId={project.id} branch={lane.branch} pending={lane.pending_commit} className={className} />;
  if (!canCommit(lane)) return null;
  return (
    <>
      <button
        type="button"
        className={cx(link, "inline-flex items-center gap-1 font-medium text-fg", className)}
        disabled={offline}
        title={offline ? NEEDS_HUB : undefined}
        onClick={() => setOpen(true)}
      >
        <IconCommit size={14} className="shrink-0" />
        {agentAtWork(lane) ? "Commit after this turn" : "Commit"}
      </button>
      {open ? <CommitDialog project={project} lane={lane} onClose={() => setOpen(false)} /> : null}
    </>
  );
}

const link = "shrink-0 underline-offset-2 hover:underline disabled:opacity-45";

/** A commit that waits for the end of an agent's turn, and the way to call it off. */
export function PendingCommitNote({ projectId, branch, pending, className }: { projectId: ProjectId; branch: string; pending: PendingCommit; className?: string }) {
  const [busy, setBusy] = useState(false);
  return (
    <span className={cx("inline-flex min-w-0 shrink-0 items-center gap-2 text-muted", className)} title={pending.message}>
      <span className="truncate">Commits after this turn{pending.push ? ", then pushes" : ""}</span>
      <button
        type="button"
        disabled={busy}
        className={cx(link, "text-fg")}
        onClick={async () => {
          setBusy(true);
          await cancelCommit(projectId, branch).catch(() => {});
          setBusy(false);
        }}
      >
        Cancel
      </button>
    </span>
  );
}

/** The branch's lane, as the app has it. */
export const useLane = (projectId: ProjectId | undefined, branch: string | undefined) =>
  useApp((s) => (projectId && branch ? s.graphs[projectId]?.lanes.find((l) => l.branch === branch) : undefined));
