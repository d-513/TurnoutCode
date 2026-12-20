// The Application page (`#/projects/:id/app`): the commands of a project's `.turnout.toml` (`[[commands]]`) running on
// its branches. A branch is listed when something runs there or a chat has a port open, and the default branch always.
// Each command can be started on a node (where the branch is, or one you pick: that moves the branch, after asking),
// shows its state, output and ports, and stops. `docs/Applications.md` is the whole story.
//
// Laid out like a dev tool's run panel: per branch a header (name, what runs, the node), then one line per command
// (kind icon, name, state with how long it has been up, its page, icon actions) that opens into a terminal-like pane.
// This page may put icons on buttons (DESIGN.md, "Icons"): Start, Stop and Restart are read at a glance.
import { BranchName, branchGlyph } from "../../components/BranchName";
import { useEffect, useMemo, useState } from "react";
import type { AppCommand, AppRun, BranchApps, CommandKind, Node, NodeId, OpenPort, Project, ProjectId } from "../../bindings";
import { api, errorMessage, HubError } from "../../api/client";
import { NEEDS_HUB, useHubLink } from "../../api/hub";
import { hubParts, usePreviewDomain } from "../../api/preview";
import { PageHeader } from "../../components/Layout";
import { EndMark, StatusMark } from "../../components/status";
import { Button, ButtonLink, cx, EmptyState, ErrorLine, IconButton, Skeleton, Spinner, toneText, useCopied, useHint } from "../../components/ui";
import { Select } from "../../components/form";
import {
  IconBranch,
  IconChat,
  IconCheck,
  IconChevron,
  IconCopy,
  IconEyeOff,
  IconExternal,
  IconGlobe,
  IconPlay,
  IconPlug,
  IconRestart,
  IconServer,
  IconService,
  IconStop,
  IconTask,
  IconX,
} from "../../components/icons";
import { branchSummary, commandRows, defaultNode, ELSEWHERE, EXAMPLE, mainPort, runMark, runnableNodes, runOver, runWhen, runWords, type CommandRow } from "../../lib/apps";
import { pickable } from "../../lib/graph";
import { href } from "../../lib/router";
import { isTauri } from "../../lib/tauri";
import { useLocalNodeId } from "../../lib/localNode";
import { chatIsHere, portUrl, type PortContext } from "../../lib/ports";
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

/** The time, again every second while something runs (uptimes count up). */
function useNow(on: boolean): number {
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    if (!on) return;
    const t = setInterval(() => setNow(Date.now()), 1000);
    return () => clearInterval(t);
  }, [on]);
  return now;
}

/** `branch`: the branch the page was opened from (its tab): shown, and first. */
export function AppsView({ projectId, branch }: { projectId: ProjectId; branch?: string }) {
  const project = useApp((s) => s.projects?.find((p) => p.id === projectId));
  const nodes = useApp((s) => s.nodes);
  const graph = useApp((s) => s.graphs[projectId]);
  const offline = useHubLink().state === "offline";
  const [added, add, forget] = useAdded(projectId);
  const asked = useMemo(() => (branch && !added.includes(branch) ? [...added, branch] : added), [added, branch]);
  const { apps, error } = useProjectApps(projectId, asked);
  const now = useNow(!!apps?.branches.some((b) => b.runs.some((r) => !runOver(r.state))));

  useEffect(() => {
    if (!graph) void loadGraph(projectId).catch(() => {});
  }, [projectId, graph === undefined]);

  const shown = new Set(apps?.branches.map((b) => b.branch));
  const more = pickable(graph?.branches ?? graph?.lanes.map((l) => l.branch) ?? [], graph?.lanes)
    .filter((b) => !shown.has(b))
    .sort();

  return (
    <>
      <PageHeader
        title="Application"
        actions={
          more.length ? (
            <Select
              label="Show branch"
              value={null}
              placeholder="Branch…"
              icon={<IconBranch size={14} className="text-faint" />}
              options={more.map((b) => ({ value: b, label: b, icon: branchGlyph() }))}
              onChange={add}
              mono
              className="max-w-40 desk:max-w-56"
            />
          ) : null
        }
      />
      <div className="mx-auto w-full max-w-5xl px-4 pt-5 pb-10 desk:px-8 desk:pt-7">
        <ErrorLine error={error && !apps ? error : null} />
        {apps === null ? (
          error ? null : (
            <div className="flex flex-col gap-3" aria-busy="true" aria-label="Loading">
              <Skeleton className="h-8 w-48" />
              <Skeleton className="h-14 rounded-xl" />
              <Skeleton className="h-14 rounded-xl" />
            </div>
          )
        ) : (
          <div className="flex flex-col gap-12">
            {[...apps.branches].sort((x, y) => Number(y.branch === branch) - Number(x.branch === branch)).map((b) => (
              <BranchSection
                key={b.branch}
                projectId={projectId}
                project={project}
                branch={b}
                nodes={nodes ?? []}
                offline={offline}
                now={now}
                onForget={added.includes(b.branch) && !b.default ? () => forget(b.branch) : undefined}
              />
            ))}
          </div>
        )}
      </div>
    </>
  );
}

// --- one branch -----------------------------------------------------------------------------

function BranchSection({
  projectId,
  project,
  branch: b,
  nodes,
  offline,
  now,
  onForget,
}: {
  projectId: ProjectId;
  project: Project | undefined;
  branch: BranchApps;
  nodes: Node[];
  offline: boolean;
  now: number;
  onForget?: () => void;
}) {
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
  const summary = branchSummary(b);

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

  const withPorts = b.chats.filter((c) => c.ports.open.length);
  return (
    <section aria-label={b.branch}>
      <header className="flex flex-wrap items-center gap-x-3 gap-y-2 pb-3">
        <div className="flex min-w-0 items-center gap-2">
          <h2 className="min-w-0 text-base font-semibold text-fg">
            <BranchName name={b.branch} size={16} />
          </h2>
          {b.default ? <span className="text-xs text-faint">default</span> : null}
          {onForget ? (
            <IconButton label="Hide this branch" size="xs" onClick={onForget}>
              <IconEyeOff size={14} />
            </IconButton>
          ) : null}
        </div>
        {summary ? (
          <p className="text-xs text-muted tabular-nums">
            {summary.running ? `${summary.running} running` : null}
            {summary.running && summary.failed ? ", " : null}
            {summary.failed ? <span className={toneText("err")}>{summary.failed} failed</span> : null}
          </p>
        ) : null}
        <div className="ml-auto flex items-center gap-2 text-xs text-muted">
          <span className="whitespace-nowrap">{b.node_id ? "Runs on" : "Starts on"}</span>
          {choices.length ? (
            <Select
              label={`Node for ${b.branch}`}
              value={target}
              icon={<IconServer size={14} className="text-faint" />}
              options={choices.map((n) => ({ value: n.id, label: n.name, hint: n.id === b.node_id ? "has the branch" : undefined }))}
              onChange={setPicked}
              disabled={offline}
              className="max-w-48"
            />
          ) : (
            <span className="inline-flex items-center gap-1.5 text-faint">
              <IconServer size={14} />
              no computer is up
            </span>
          )}
        </div>
      </header>
      {moving ? (
        <p className="mb-3 text-xs text-muted">
          {b.busy ? `${b.branch} can't move to ${nameOf(target)} now: ${b.busy}.` : `Starting a command there moves ${b.branch} from ${nameOf(b.node_id)} to ${nameOf(target)}. What runs on ${nameOf(b.node_id)} stops.`}
        </p>
      ) : null}
      <ErrorLine error={b.config_error ? `.turnout.toml has a mistake: ${b.config_error}` : null} />

      {rows.length ? (
        <ul className="divide-y divide-line border-y border-line">
          {rows.map((r) => (
            <Row
              key={r.name}
              row={r}
              branch={b}
              ctx={ctxFor(r.run?.node_id)}
              now={now}
              open={open === r.name}
              busy={busy === r.name || (!!r.run && busy === r.run.id)}
              offline={offline}
              onToggle={() => setOpen(open === r.name ? null : r.name)}
              onStart={() => void start(r.name)}
              onStop={() => r.run && void act(r.run.id, () => api.stopApp(r.run!.id))}
              onRestart={() => r.run && void act(r.run.id, () => api.restartApp(r.run!.id))}
              onClear={() => r.run && void act(r.run.id, () => api.forgetApp(r.run!.id))}
            />
          ))}
        </ul>
      ) : b.config_error ? null : (
        <NoCommands projectId={projectId} branch={b.branch} />
      )}

      {withPorts.length ? (
        <div className="mt-5">
          <h3 className="flex items-center gap-2 text-xs font-medium text-muted">
            <IconChat size={14} className="text-faint" />
            Listening in chats of this branch
          </h3>
          <ul className="mt-2 flex flex-col gap-1.5">
            {withPorts.map((c) => (
              <li key={c.block_id} className="flex flex-wrap items-center gap-x-4 gap-y-1 pl-6">
                <a href={href({ name: "block", blockId: c.block_id, tab: "session" })} className="inline-flex min-w-0 items-center gap-2 text-sm text-fg hover:underline">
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
        <Confirm title={`Move ${b.branch} to ${asking.to}?`} action="Move and start" onConfirm={() => start(asking.command, true)} onClose={() => setAsking(null)}>
          <p className="text-sm text-muted">
            {b.branch} is on {asking.from}. To run <span className="font-mono text-fg">{asking.command}</span> on {asking.to}, the branch, with its uncommitted files, goes there, and what runs on {asking.from} stops. Commit what matters first if you are unsure.
          </p>
        </Confirm>
      ) : null}
    </section>
  );
}

/** A branch without `[[commands]]`: what they are, the snippet to start from, and that an agent can write it. */
function NoCommands({ projectId, branch }: { projectId: ProjectId; branch: string }) {
  const [copied, copy] = useCopied();
  return (
    <div className="grid gap-6 border-y border-line py-6 desk:grid-cols-[minmax(0,1fr)_minmax(0,1.1fr)]">
      <EmptyState title={`Nothing to run on ${branch} yet`}>
        <p>
          List the commands of your app in <code className="font-mono text-fg">.turnout.toml</code> at the branch's top folder. Each one runs in the background in the branch's folder, with ports of its own (
          <code className="font-mono text-fg">$PORT</code>, <code className="font-mono text-fg">$API_PORT</code>, …), and its page opens from here.
        </p>
        <ul className="mt-4 flex flex-col gap-3">
          <li className="flex gap-2.5">
            <IconService size={16} className="mt-0.5 shrink-0 text-faint" />
            <span>
              <span className="font-medium text-fg">Service</span>, the default: keeps running until you stop it. A dev server, an API, a worker.
            </span>
          </li>
          <li className="flex gap-2.5">
            <IconTask size={16} className="mt-0.5 shrink-0 text-faint" />
            <span>
              <span className="font-medium text-fg">Task</span> (<code className="font-mono text-fg">kind = "task"</code>): ends by itself. Tests, a build, a migration.
            </span>
          </li>
        </ul>
        <div className="mt-5">
          <ButtonLink href={href({ name: "new-chat", projectId, branch })} variant="secondary" size="sm" icon={<IconChat size={14} />}>
            Ask an agent to add them
          </ButtonLink>
        </div>
      </EmptyState>
      <div className="min-w-0 self-start overflow-hidden rounded-xl bg-surface outline -outline-offset-1 outline-line">
        <div className="flex min-h-9 items-center gap-2 border-b border-line py-1 pr-1 pl-3">
          <span className="flex-1 font-code text-xs text-muted">.turnout.toml</span>
          <Button size="xs" variant="ghost" icon={copied ? <IconCheck size={14} /> : <IconCopy size={14} />} onClick={() => copy(EXAMPLE)}>
            {copied ? "Copied" : "Copy"}
          </Button>
        </div>
        <pre className="overflow-x-auto px-3 py-2.5 font-code text-xs leading-[1.6] text-fg">
          <Toml text={EXAMPLE} />
        </pre>
      </div>
    </div>
  );
}

/** The snippet's TOML with its keys a step quieter than their values. */
function Toml({ text }: { text: string }) {
  return (
    <>
      {text.split("\n").map((l, i) => {
        const m = /^(\w+)( = )(.*)$/.exec(l);
        return (
          <span key={i} className="block min-h-[1.6em]">
            {m ? (
              <>
                <span className="text-muted">{m[1]}</span>
                <span className="text-faint">{m[2]}</span>
                {m[3]}
              </>
            ) : (
              <span className="text-faint">{l}</span>
            )}
          </span>
        );
      })}
    </>
  );
}

// --- one command ----------------------------------------------------------------------------

const KIND: Record<CommandKind, { icon: typeof IconService; words: string }> = {
  service: { icon: IconService, words: "Service: keeps running until stopped" },
  task: { icon: IconTask, words: "Task: ends by itself" },
};

function Row({
  row,
  branch,
  ctx,
  now,
  open,
  busy,
  offline,
  onToggle,
  onStart,
  onStop,
  onRestart,
  onClear,
}: {
  row: CommandRow;
  branch: BranchApps;
  ctx: PortContext;
  now: number;
  open: boolean;
  busy: boolean;
  offline: boolean;
  onToggle: () => void;
  onStart: () => void;
  onStop: () => void;
  onRestart: () => void;
  onClear: () => void;
}) {
  const hint = useHint();
  const { run, command } = row;
  const live = !!run && !runOver(run.state);
  const gate = offline ? NEEDS_HUB : undefined;
  const kind = KIND[run?.kind ?? command?.kind ?? "service"];
  const Kind = kind.icon;
  const line = run?.line ?? command?.run ?? "";
  return (
    <li className={cx(open && "pb-4")}>
      <div className="grid grid-cols-[minmax(0,1fr)_auto] items-center gap-x-3 gap-y-1 py-2.5 sm:grid-cols-[minmax(0,1fr)_12rem_auto]">
        <button
          type="button"
          aria-expanded={open}
          onClick={onToggle}
          {...hint(open ? "Hide the output" : "Show the output")}
          className="group col-start-1 row-start-1 flex min-w-0 items-center gap-3 rounded-md text-left"
        >
          <IconChevron size={14} className={cx("shrink-0 text-faint transition-transform duration-150 group-hover:text-fg", open && "rotate-90")} />
          <span {...hint(kind.words)} className="shrink-0 text-faint">
            <Kind size={16} aria-label={kind.words} />
          </span>
          <span className="flex min-w-0 flex-col">
            <span className="font-mono text-sm font-medium break-all text-fg group-hover:underline group-hover:underline-offset-2">{row.name}</span>
            {command?.description ? (
              <span className="truncate text-xs text-muted">{command.description}</span>
            ) : row.command ? null : (
              <span className="text-xs text-faint">Not in .turnout.toml any more</span>
            )}
          </span>
        </button>
        <RunState run={run} now={now} />
        <span className="col-start-2 row-start-1 flex shrink-0 items-center justify-end gap-0.5 sm:col-start-3">
          {live ? (
            <>
              <IconButton label={gate ?? "Restart"} disabled={busy || !!gate} onClick={onRestart}>
                <IconRestart size={16} />
              </IconButton>
              <Button size="sm" variant="secondary" disabled={busy || !!gate} {...hint(gate)} icon={<IconStop size={14} />} onClick={onStop}>
                Stop
              </Button>
            </>
          ) : (
            <>
              {run ? (
                <IconButton label={gate ?? "Remove from the list"} disabled={busy || !!gate} onClick={onClear}>
                  <IconX size={16} />
                </IconButton>
              ) : null}
              {command ? (
                <Button
                  size="sm"
                  variant="secondary"
                  busy={busy}
                  disabled={!!gate || !!branch.config_error}
                  {...hint(gate)}
                  icon={<IconPlay size={14} />}
                  onClick={onStart}
                >
                  {run ? (
                    <>
                      Run<span className="max-sm:hidden"> again</span>
                    </>
                  ) : (
                    "Start"
                  )}
                </Button>
              ) : null}
            </>
          )}
        </span>
      </div>
      {run ? <RunDetails run={run} command={command} branch={branch.branch} ctx={ctx} offline={offline} /> : null}
      {open ? (
        <div className="mt-2 flex flex-col gap-2 sm:pl-[3.375rem]">
          <RunOutput run={run} line={line} cwd={run?.cwd ?? command?.cwd} />
          {run?.started_by ? (
            <p className="flex items-center gap-1.5 text-xs text-faint">
              <IconChat size={14} />
              Started by{" "}
              <a href={href({ name: "block", blockId: run.started_by, tab: "session" })} className="underline underline-offset-2 hover:text-fg">
                a chat
              </a>
            </p>
          ) : null}
        </div>
      ) : null}
    </li>
  );
}

/** The state of a command, as the chat list says it: a shape, words and, where it means something, how long. */
function RunState({ run, now }: { run: AppRun | null; now: number }) {
  const hint = useHint();
  const mark = runMark(run);
  const glyph =
    mark === "busy" ? (
      <Spinner size={12} className="text-fg" />
    ) : mark === "failed" ? (
      <EndMark kind="cross" className="text-err" />
    ) : mark === "passed" ? (
      <EndMark kind="check" className="text-ok" />
    ) : (
      <span className="size-1.5 rounded-full bg-faint" />
    );
  return (
    <span {...hint(run?.reason ?? undefined)} className={cx("col-start-1 row-start-2 inline-flex min-w-0 items-center gap-2 pl-[3.375rem] text-xs sm:col-start-2 sm:row-start-1 sm:pl-0", mark === "failed" ? toneText("err") : run ? "text-fg" : "text-faint")}>
      <span className="inline-flex size-3 shrink-0 items-center justify-center">{glyph}</span>
      <span className={cx(mark === "busy" && "font-medium")}>{run ? runWords(run) : "Not running"}</span>
      {run ? <span className="text-faint tabular-nums">{runWhen(run, now)}</span> : null}
    </span>
  );
}

/** Under the command: its page and ports while it runs, why it ended when it did badly, ports something left running. */
function RunDetails({ run, command, branch, ctx, offline }: { run: AppRun; command: AppCommand | null; branch: string; ctx: PortContext; offline: boolean }) {
  const open = run.ports?.open ?? [];
  const main = mainPort(run, command);
  const over = runOver(run.state);
  const pad = "-mt-1 pb-2.5 pl-[3.375rem]";
  if (!open.length) {
    if (run.ports && !over)
      return (
        <p className={cx(pad, "flex items-center gap-1.5 text-xs text-faint tabular-nums")}>
          <IconPlug size={14} />
          Ports :{run.ports.start}–{run.ports.end}, nothing listens yet
        </p>
      );
    if (run.reason && over) return <p className={cx(pad, "text-xs", run.state === "failed" || run.exit_code ? toneText("err") : "text-muted")}>{run.reason}</p>;
    return null;
  }
  return (
    <div className={cx(pad, "flex flex-wrap items-center gap-x-4 gap-y-1.5")}>
      {main?.web && !offline && !over ? (
        <a
          href={portUrl({ branch }, main.port, ctx)}
          target="_blank"
          rel="noopener noreferrer"
          className="inline-flex h-7 items-center gap-1.5 rounded-md px-2 -ml-2 text-sm font-medium text-fg hover:bg-fg/[0.05] pointer-coarse:h-10"
        >
          <IconGlobe size={15} />
          <span className="underline underline-offset-2">Open :{main.port}</span>
          {main.title ? <span className="max-w-56 truncate font-normal text-muted">{main.title}</span> : null}
          <IconExternal size={13} className="text-faint" />
        </a>
      ) : null}
      <PortLinks branch={branch} ports={open.filter((p) => over || p.port !== main?.port || !main?.web)} ctx={ctx} offline={offline} runId={over ? run.id : undefined} />
    </div>
  );
}

function PortLinks({ branch, ports, ctx, offline, runId }: { branch: string; ports: OpenPort[]; ctx: PortContext; offline: boolean; runId?: string }) {
  const hint = useHint();
  return (
    <>
      {ports.map((p) => {
        const what = `:${p.port}${p.inner != null ? ` → ${p.inner}` : ""}`;
        return (
          <span key={p.port} className="inline-flex items-center gap-1.5 text-xs text-muted">
            {p.web ? <IconGlobe size={14} className="text-faint" /> : <IconPlug size={14} className="text-faint" />}
            {p.web && !offline ? (
              <a href={portUrl({ branch }, p.port, ctx)} target="_blank" rel="noopener noreferrer" className="font-medium text-fg tabular-nums underline-offset-2 hover:underline">
                {what}
              </a>
            ) : (
              <span className="tabular-nums text-fg">{what}</span>
            )}
            <span className="text-faint">{p.title ?? p.process}</span>
            {runId ? (
              <>
                <span className="text-faint">left running</span>
                <button
                  type="button"
                  disabled={offline}
                  {...hint(offline ? NEEDS_HUB : `Stop what listens on :${p.port}`)}
                  onClick={() => void api.stopAppPort(runId, p.port).catch((e) => notify("error", errorMessage(e)))}
                  className="inline-flex items-center gap-1 text-fg underline underline-offset-2 disabled:opacity-50"
                >
                  <IconStop size={12} />
                  Stop
                </button>
              </>
            ) : null}
          </span>
        );
      })}
    </>
  );
}
