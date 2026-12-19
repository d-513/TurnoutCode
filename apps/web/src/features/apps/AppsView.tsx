// The Application page (`#/projects/:id/app`): the commands of a project's `.turnout.toml` (`[[commands]]`) running on
// its branches. A branch is listed when something runs there or a chat has a port open, and the default branch always.
// Each command can be started on a node (where the branch is, or one you pick: that moves the branch, after asking),
// shows its state, output and ports, and stops. `docs/Applications.md` is the whole story.
import { useEffect, useState } from "react";
import type { AppCommand, AppRun, BranchApps, Node, NodeId, OpenPort, Project, ProjectId } from "../../bindings";
import { api, errorMessage, HubError } from "../../api/client";
import { NEEDS_HUB, useHubLink } from "../../api/hub";
import { hubParts, usePreviewDomain } from "../../api/preview";
import { PageHeader } from "../../components/Layout";
import { StatusMark } from "../../components/status";
import { Button, cx, CopyButton, EmptyState, ErrorLine, Skeleton, Spinner, toneText, useHint } from "../../components/ui";
import { Select } from "../../components/form";
import { chatPorts, commandRows, cliLine, defaultNode, ELSEWHERE, EXAMPLE, mainPort, runFailed, runnableNodes, runOver, runWords, type CommandRow } from "../../lib/apps";
import { relativeTime } from "../../lib/format";
import { href } from "../../lib/router";
import { isTauri } from "../../lib/tauri";
import { useLocalNodeId } from "../../lib/localNode";
import { chatIsHere, portLabel, portUrl, type PortContext } from "../../lib/ports";
import { loadGraph, notify, useApp } from "../../store/app";
import { Confirm } from "../artifacts/dialogs";
import { RunOutput } from "./RunOutput";
import { useProjectApps } from "./useApps";

const KEPT = (p: ProjectId) => `turnout.apps.branches.${p}`;

/** Branches the user added to the page (they stay until the page forgets them: runs or ports keep a branch there anyway). */
function useAdded(projectId: ProjectId): [string[], (b: string) => void, (b: string) => void] {
  const [list, setList] = useState<string[]>(() => {
    try {
      return JSON.parse(localStorage.getItem(KEPT(projectId)) ?? "[]") as string[];
    } catch {
      return [];
    }
  });
  const save = (next: string[]) => {
    setList(next);
    try {
      localStorage.setItem(KEPT(projectId), JSON.stringify(next));
    } catch {
      /* Not kept. */
    }
  };
  return [list, (b) => !list.includes(b) && save([...list, b]), (b) => save(list.filter((x) => x !== b))];
}

export function AppsView({ projectId }: { projectId: ProjectId }) {
  const project = useApp((s) => s.projects?.find((p) => p.id === projectId));
  const nodes = useApp((s) => s.nodes);
  const graph = useApp((s) => s.graphs[projectId]);
  const offline = useHubLink().state === "offline";
  const [added, add, forget] = useAdded(projectId);
  const { apps, error } = useProjectApps(projectId, added);

  useEffect(() => {
    if (!graph) void loadGraph(projectId).catch(() => {});
  }, [projectId, graph === undefined]);

  const shown = new Set(apps?.branches.map((b) => b.branch));
  const more = (graph?.branches ?? graph?.lanes.map((l) => l.branch) ?? []).filter((b) => !shown.has(b)).sort();

  return (
    <>
      <PageHeader
        title="Application"
        actions={
          more.length ? (
            <Select label="Show branch" value={null} placeholder="Another branch…" options={more.map((b) => ({ value: b, label: b }))} onChange={add} mono className="max-w-56" />
          ) : null
        }
      />
      <div className="mx-auto w-full max-w-4xl px-4 py-5 md:px-8 md:py-7">
        <ErrorLine error={error && !apps ? error : null} />
        {apps === null ? (
          error ? null : (
            <div className="flex flex-col gap-3" aria-busy="true" aria-label="Loading">
              <Skeleton className="h-24 rounded-xl" />
              <Skeleton className="h-24 rounded-xl" />
            </div>
          )
        ) : (
          apps.branches.map((b) => (
            <BranchSection key={b.branch} projectId={projectId} project={project} branch={b} nodes={nodes ?? []} offline={offline} onForget={added.includes(b.branch) && !b.default ? () => forget(b.branch) : undefined} />
          ))
        )}
      </div>
    </>
  );
}

// --- one branch -----------------------------------------------------------------------------

function BranchSection({ projectId, project, branch: b, nodes, offline, onForget }: { projectId: ProjectId; project: Project | undefined; branch: BranchApps; nodes: Node[]; offline: boolean; onForget?: () => void }) {
  const hint = useHint();
  const local = useLocalNodeId(nodes);
  const [picked, setPicked] = useState<NodeId | null>(null);
  const [open, setOpen] = useState<string | null>(null);
  const [asking, setAsking] = useState<{ command: string; from: string; to: string } | null>(null);
  const [busy, setBusy] = useState<string | null>(null);
  const previewDomain = usePreviewDomain(!offline);
  const rows = commandRows(b);
  const choices = runnableNodes(nodes, b.node_id);
  const fallback = defaultNode(b, nodes, undefined);
  // What a start goes to: the pick, else where the branch is, else what the Hub would choose.
  const target = picked && choices.some((n) => n.id === picked) ? picked : (fallback?.node.id ?? null);
  const nameOf = (id: NodeId | null | undefined) => nodes.find((n) => n.id === id)?.name ?? "another node";
  const moving = !!b.node_id && !!target && target !== b.node_id;
  const ctxFor = (node: NodeId | null | undefined): PortContext => ({ onNode: chatIsHere(node, local, isTauri()), projectName: project?.name ?? "", previewDomain, hub: hubParts() });

  const start = async (command: string, move = false) => {
    setBusy(command);
    try {
      const run = await api.startApp(projectId, { branch: b.branch, command, node_id: picked ?? null, move_branch: move });
      setOpen(run.command);
    } catch (e) {
      if (e instanceof HubError && e.body.code === ELSEWHERE) setAsking({ command, from: nameOf(b.node_id), to: nameOf(picked) });
      else notify("error", errorMessage(e));
    } finally {
      setBusy(null);
    }
  };

  const act = async (what: string, f: () => Promise<unknown>) => {
    setBusy(what);
    try {
      await f();
    } catch (e) {
      notify("error", errorMessage(e));
    } finally {
      setBusy(null);
    }
  };

  const alsoOpen = chatPorts(b);
  return (
    <section aria-label={b.branch} className="mb-12 last:mb-0">
      <div className="flex flex-wrap items-baseline gap-x-3 gap-y-1">
        <h2 className="font-mono text-base font-semibold break-all text-fg">{b.branch}</h2>
        {b.default ? <span className="text-xs text-faint">default branch</span> : null}
        {onForget ? (
          <button type="button" onClick={onForget} className="text-xs text-faint underline underline-offset-2 hover:text-fg">
            Hide
          </button>
        ) : null}
        <span className="ml-auto flex items-center gap-2 text-xs text-muted">
          <span className="hidden sm:inline">{b.node_id ? "On" : "Starts on"}</span>
          {choices.length ? (
            <Select
              label={`Node for ${b.branch}`}
              value={target}
              options={choices.map((n) => ({ value: n.id, label: n.name, hint: n.id === b.node_id ? "has the branch" : undefined }))}
              onChange={setPicked}
              disabled={offline}
              className="max-w-44"
            />
          ) : (
            <span className="text-faint">no computer is up</span>
          )}
        </span>
      </div>
      {moving ? (
        <p className="mt-1 text-xs text-muted">
          {b.busy ? `${b.branch} can't move to ${nameOf(target)} now: ${b.busy}.` : `Starting there moves ${b.branch} from ${nameOf(b.node_id)}. What runs here stops.`}
        </p>
      ) : null}
      <ErrorLine error={b.config_error ? `.turnout.toml has a mistake: ${b.config_error}` : null} className="mt-2" />

      {rows.length ? (
        <ul className="mt-3 divide-y divide-line border-y border-line">
          {rows.map((r) => (
            <Row
              key={r.name}
              row={r}
              branch={b}
              ctx={ctxFor(r.run?.node_id)}
              open={open === r.name}
              busy={busy === r.name || (!!r.run && busy === r.run.id)}
              offline={offline}
              onToggle={() => setOpen(open === r.name ? null : r.name)}
              onStart={() => void start(r.name)}
              onStop={() => r.run && void act(r.run.id, () => api.stopApp(r.run!.id))}
              onRestart={() => r.run && void act(r.run.id, () => api.restartApp(r.run!.id))}
              onClear={() => r.run && void act(r.run.id, () => api.forgetApp(r.run!.id))}
              hint={hint}
            />
          ))}
        </ul>
      ) : b.config_error ? null : (
        <EmptyState title="No commands on this branch" className="mt-3">
          <p>
            List what can run in <code className="font-mono text-fg">.turnout.toml</code> at the branch's top folder, for instance:
          </p>
          <pre className="mt-2 overflow-x-auto border-y border-line bg-surface px-3 py-2 font-mono text-xs text-fg">{EXAMPLE}</pre>
          <p className="mt-2">
            <CopyButton text={EXAMPLE} label="Copy the example" />
          </p>
        </EmptyState>
      )}

      {alsoOpen.length ? (
        <div className="mt-3 text-sm">
          <p className="text-xs text-faint">Open in chats of this branch</p>
          <ul className="mt-1 flex flex-col gap-1">
            {b.chats
              .filter((c) => c.ports.open.length)
              .map((c) => (
                <li key={c.block_id} className="flex flex-wrap items-baseline gap-x-3 gap-y-0.5">
                  <a href={href({ name: "block", blockId: c.block_id, tab: "session" })} className="inline-flex min-w-0 items-center gap-1.5 text-muted underline-offset-2 hover:text-fg hover:underline">
                    <StatusMark status={c.status} label={false} />
                    <span className="truncate">{c.title}</span>
                  </a>
                  <PortLinks branch={b.branch} ports={c.ports.open} ctx={ctxFor(b.node_id)} offline={offline} />
                </li>
              ))}
          </ul>
        </div>
      ) : null}

      {asking ? (
        <Confirm
          title={`Move ${b.branch} to ${asking.to}?`}
          action="Move and start"
          onConfirm={() => start(asking.command, true)}
          onClose={() => setAsking(null)}
        >
          <p className="text-sm text-muted">
            {b.branch} is on {asking.from}. To run <span className="font-mono text-fg">{asking.command}</span> on {asking.to}, the branch, with its uncommitted files, goes there, and what runs on {asking.from} stops. Commit what matters first if you are unsure.
          </p>
        </Confirm>
      ) : null}
    </section>
  );
}

// --- one command ----------------------------------------------------------------------------

function Row({
  row,
  branch,
  ctx,
  open,
  busy,
  offline,
  onToggle,
  onStart,
  onStop,
  onRestart,
  onClear,
  hint,
}: {
  row: CommandRow;
  branch: BranchApps;
  ctx: PortContext;
  open: boolean;
  busy: boolean;
  offline: boolean;
  onToggle: () => void;
  onStart: () => void;
  onStop: () => void;
  onRestart: () => void;
  onClear: () => void;
  hint: ReturnType<typeof useHint>;
}) {
  const { run, command } = row;
  const live = !!run && !runOver(run.state);
  const gate = offline ? NEEDS_HUB : undefined;
  const line = run?.line ?? command?.run ?? "";
  return (
    <li className="py-2.5">
      <div className="flex flex-wrap items-center gap-x-3 gap-y-1.5">
        <button type="button" aria-expanded={open} onClick={onToggle} {...hint(open ? "Hide the output" : run ? "Show the output" : "Show the command")} className="flex min-w-0 flex-1 basis-48 flex-col items-start text-left">
          <span className="font-mono text-sm font-medium break-all text-fg">{row.name}</span>
          {command?.description ? <span className="text-xs text-muted">{command.description}</span> : row.command ? null : <span className="text-xs text-faint">Not in .turnout.toml any more</span>}
        </button>
        {run ? <RunState run={run} /> : null}
        <span className="ml-auto flex shrink-0 items-center gap-1">
          {live ? (
            <>
              <Button size="sm" variant="ghost" busy={busy} disabled={!!gate} {...hint(gate ?? "Stop it and start it again")} onClick={onRestart}>
                Restart
              </Button>
              <Button size="sm" variant="ghost" disabled={busy || !!gate} {...hint(gate)} onClick={onStop}>
                Stop
              </Button>
            </>
          ) : (
            <>
              {command ? (
                <Button size="sm" variant={run ? "ghost" : "secondary"} busy={busy} disabled={!!gate || !!branch.config_error} {...hint(gate)} onClick={onStart}>
                  {run ? "Start again" : "Start"}
                </Button>
              ) : null}
              {run ? (
                <Button size="sm" variant="ghost" disabled={busy || !!gate} {...hint(gate ?? "Remove it from the list")} onClick={onClear}>
                  Clear
                </Button>
              ) : null}
            </>
          )}
        </span>
      </div>
      {run ? <RunPorts run={run} command={command} branch={branch.branch} ctx={ctx} offline={offline} /> : null}
      {open ? (
        <div className="mt-2 flex flex-col gap-2">
          <p className="font-mono text-xs break-all text-faint">
            {run?.cwd || command?.cwd ? `${run?.cwd ?? command?.cwd}/ ` : ""}$ {line}
          </p>
          {run ? <RunOutput run={run} /> : <p className="text-xs text-muted">Not started. Its output shows here.</p>}
          {run?.started_by ? (
            <p className="text-xs text-faint">
              Started by{" "}
              <a href={href({ name: "block", blockId: run.started_by, tab: "session" })} className="underline underline-offset-2 hover:text-fg">
                a chat
              </a>
              .
            </p>
          ) : null}
        </div>
      ) : null}
      {!run && !open && command ? <p className="sr-only">{cliLine("<project>", branch.branch, row.name)}</p> : null}
    </li>
  );
}

function RunState({ run }: { run: AppRun }) {
  const failed = runFailed(run);
  return (
    <span className={cx("inline-flex items-baseline gap-1.5 text-xs", failed ? toneText("err") : "text-muted")} title={run.reason ?? undefined}>
      {run.state === "starting" || run.state === "running" ? <Spinner size={12} className="self-center text-fg" /> : null}
      <span>{runWords(run)}</span>
      <span className="text-faint tabular-nums">{relativeTime(run.state === "running" || run.state === "starting" ? run.started_at : (run.ended_at ?? run.started_at))}</span>
    </span>
  );
}

/** What a run listens on: the first web port is opened by its name; the rest by number. */
function RunPorts({ run, command, branch, ctx, offline }: { run: AppRun; command: AppCommand | null; branch: string; ctx: PortContext; offline: boolean }) {
  const open = run.ports?.open ?? [];
  const main = mainPort(run, command);
  if (!open.length) {
    return run.ports && !runOver(run.state) ? (
      <p className="mt-1 text-xs text-faint tabular-nums">
        Ports :{run.ports.start}–{run.ports.end} · nothing listens yet
      </p>
    ) : run.reason && runOver(run.state) ? (
      <p className={cx("mt-1 text-xs", runFailed(run) ? toneText("err") : "text-muted")}>{run.reason}</p>
    ) : null;
  }
  return (
    <div className="mt-1 flex flex-wrap items-baseline gap-x-2 gap-y-0.5 text-sm">
      {main?.web && !offline ? (
        <a href={portUrl({ branch }, main.port, ctx)} target="_blank" rel="noopener noreferrer" className="font-medium text-fg underline underline-offset-2">
          Open {portLabel(main)}
        </a>
      ) : null}
      <PortLinks branch={branch} ports={open.filter((p) => p.port !== main?.port || !main?.web)} ctx={ctx} offline={offline} runId={runOver(run.state) ? run.id : undefined} />
    </div>
  );
}

function PortLinks({ branch, ports, ctx, offline, runId }: { branch: string; ports: OpenPort[]; ctx: PortContext; offline: boolean; runId?: string }) {
  const hint = useHint();
  return (
    <>
      {ports.map((p) => (
        <span key={p.port} className="inline-flex items-baseline gap-1.5 text-xs text-muted">
          {p.web && !offline ? (
            <a href={portUrl({ branch }, p.port, ctx)} target="_blank" rel="noopener noreferrer" className="underline underline-offset-2 hover:text-fg">
              {portLabel(p)}
            </a>
          ) : (
            <span className="tabular-nums">{portLabel(p)}</span>
          )}
          {p.title ? <span className="text-faint">{p.title}</span> : null}
          {runId ? (
            <>
              <span className="text-faint">left running</span>
              <button type="button" disabled={offline} {...hint(offline ? NEEDS_HUB : `Stop what listens on :${p.port}`)} onClick={() => void api.stopAppPort(runId, p.port).catch((e) => notify("error", errorMessage(e)))} className="underline underline-offset-2 hover:text-fg disabled:opacity-50">
                Stop
              </button>
            </>
          ) : null}
        </span>
      ))}
    </>
  );
}
