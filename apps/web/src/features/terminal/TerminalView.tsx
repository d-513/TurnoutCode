// The Terminal page (`#/projects/:id/terminal?branch=&node=`): shells on a branch's folder on a node, not on a chat.
//
// The branch's Terminal place. The branch is the breadcrumb's (`PageBranch`); the node is picked in the top bar
// (none: where the branch is). A terminal
// opens where the branch is; asking for another node moves the branch there, after a yes, which ends what runs on the
// old one. Several terminals per place, as tabs ("Terminal 1", "Terminal 2"); each keeps its scrollback on its node and
// is attached again when the page comes back. Opening the page on a place with no shell opens one.
//
// Offline (rule 4): the shells keep running on their nodes, but they are reached only through the Hub, so the page
// lists what it last knew and says so; nothing opens or attaches until the Hub is back.
import { lazy, Suspense, useCallback, useEffect, useRef, useState, type ReactNode } from "react";
import type { BranchTerminals, Node, NodeId, OpenPort, ProjectId, Terminal, TerminalId } from "../../bindings";
import { api, errorMessage, HubError } from "../../api/client";
import { NEEDS_HUB, useHubLink } from "../../api/hub";
import { hubParts, usePreviewDomain } from "../../api/preview";
import { PageHeader } from "../../components/Layout";
import { Picker } from "../../components/Popover";
import { Button, cx, EmptyState, ErrorLine, Skeleton, Spinner } from "../../components/ui";
import { IconCpu, IconPlus, IconServer, IconX } from "../../components/icons";
import { ELSEWHERE } from "../../lib/apps";
import { useLocalNodeId } from "../../lib/localNode";
import { chatIsHere, portLabel, portUrl, shownPorts, type PortContext } from "../../lib/ports";
import { navigate } from "../../lib/router";
import { shownTerminal, terminalNote, terminalPlace, terminalTitle } from "../../lib/shells";
import { isTauri } from "../../lib/tauri";
import { loadGraph, loadNodes, notify, useApp } from "../../store/app";
import { Confirm } from "../artifacts/dialogs";
import { runnerOptions } from "../graph/ChatComposer";

// xterm.js is heavy: only with a terminal to show.
const TerminalPane = lazy(() => import("./TerminalPane").then((m) => ({ default: m.TerminalPane })));

/** `GET /projects/{id}/terminals?branch=`, again whenever the Hub says a terminal of the project or a lease changed. */
function useBranchTerminals(projectId: ProjectId, branch: string | undefined) {
  const rev = useApp((s) => s.terminalRevs[projectId] ?? 0);
  const connection = useApp((s) => s.connection);
  const [data, setData] = useState<{ key: string; value: BranchTerminals } | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [again, setAgain] = useState(0);
  const key = `${projectId}\n${branch ?? ""}`;
  useEffect(() => {
    if (!branch) return;
    let live = true;
    api.branchTerminals(projectId, branch).then(
      (value) => {
        if (!live) return;
        setData({ key, value });
        setError(null);
      },
      (e) => live && setError(errorMessage(e)),
    );
    return () => {
      live = false;
    };
  }, [key, rev, connection, again]);
  const reload = useCallback(() => setAgain((n) => n + 1), []);
  return { data: data?.key === key ? data.value : null, error, reload };
}

export function TerminalView({ projectId, branch: asked, node: askedNode }: { projectId: ProjectId; branch?: string; node?: string }) {
  const project = useApp((s) => s.projects?.find((p) => p.id === projectId));
  const nodes = useApp((s) => s.nodes);
  const graph = useApp((s) => s.graphs[projectId]);
  const offline = useHubLink().state === "offline";
  const branch = asked ?? project?.default_branch;
  const { data, error, reload } = useBranchTerminals(projectId, branch);
  const [picked, setPicked] = useState<TerminalId | null>(null);
  const [busy, setBusy] = useState<"open" | "close" | null>(null);
  const [moving, setMoving] = useState<{ from: string; to: string } | null>(null);
  const [failed, setFailed] = useState<string | null>(null);

  useEffect(() => {
    if (!graph) void loadGraph(projectId).catch(() => {});
    if (!nodes) void loadNodes().catch(() => {});
  }, [projectId]);

  const holder = data?.node_id ?? null;
  const place = terminalPlace(holder, (askedNode as NodeId | undefined) ?? null);
  const nameOf = (id: NodeId | null) => nodes?.find((n) => n.id === id)?.name ?? "another node";
  // Only the node that has the branch has its terminals; asked for another one, there are none yet.
  const here = place.move ? [] : (data?.terminals ?? []);
  const shown = shownTerminal(here, picked);

  const go = (to: { branch?: string; node?: string }) => {
    setPicked(null);
    setFailed(null);
    navigate({ name: "terminal", projectId, branch: to.branch ?? branch, ...(to.node ? { node: to.node } : {}) });
  };

  const open = async (move: boolean) => {
    if (!branch) return;
    setBusy("open");
    setFailed(null);
    try {
      // No node asked for: wherever the branch is when the Hub gets this.
      const t = await api.openTerminal(projectId, { branch, node_id: (askedNode as NodeId | undefined) ?? null, move_branch: move });
      setPicked(t.id);
      // Where it is now: the branch's node, which the address doesn't need to name.
      if (askedNode) navigate({ name: "terminal", projectId, branch });
      reload();
    } catch (e) {
      if (e instanceof HubError && e.body.code === ELSEWHERE) setMoving({ from: nameOf(holder), to: nameOf(place.node) });
      else setFailed(errorMessage(e));
    } finally {
      setBusy(null);
    }
  };

  const close = async (t: Terminal) => {
    setBusy("close");
    try {
      await api.closeTerminal(t.id);
      if (t.id === shown?.id) setPicked(null);
      reload();
    } catch (e) {
      notify("error", errorMessage(e));
    } finally {
      setBusy(null);
    }
  };

  // A place without a shell gets one when the page opens (not when it would move the branch, nor offline).
  const opened = useRef<string | null>(null);
  const placeKey = `${branch}\n${place.node ?? ""}`;
  useEffect(() => {
    if (!data || offline || place.move || busy || data.terminals.some((t) => t.state !== "exited")) return;
    if (opened.current === placeKey) return;
    opened.current = placeKey;
    void open(false);
  }, [data, offline, placeKey]);

  const node = nodes?.find((n) => n.id === place.node);
  const actions = (
    <>
      <NodeChoice nodes={nodes ?? []} node={node} holder={holder} onChange={(id) => go({ node: id === holder ? undefined : id })} disabled={offline} />
    </>
  );

  return (
    <div className="flex h-full min-h-0 flex-col bg-bg">
      <PageHeader title="Terminal" actions={actions} />
      {here.length ? (
        <Tabs
          list={here}
          shown={shown}
          onPick={setPicked}
          onClose={close}
          onNew={() => void open(place.move)}
          opening={busy === "open"}
          closing={busy === "close"}
          offline={offline || !branch}
          projectName={project?.name ?? ""}
        />
      ) : null}
      <ErrorLine error={failed ?? (error && !data ? error : null)} className="mx-4 mt-3 mb-0" />
      {offline ? <p className="mx-4 mt-3 text-xs text-muted">The shells keep running on their node. {NEEDS_HUB}</p> : null}
      <div className="flex min-h-0 flex-1 flex-col">
        {!data ? (
          error ? null : (
            <div className="flex flex-col gap-3 p-6" aria-busy="true" aria-label="Loading">
              <Skeleton className="h-8 w-48" />
              <Skeleton className="h-40 rounded-xl" />
            </div>
          )
        ) : shown && !offline ? (
          <Suspense fallback={<Centered><Spinner /></Centered>}>
            <TerminalPane key={shown.id} terminalId={shown.id} ended={shown.state === "exited" ? terminalNote(shown) : null} />
          </Suspense>
        ) : place.move ? (
          <Centered>
            <EmptyState
              title={`${branch} is on ${nameOf(holder)}`}
              className="max-w-md border-none"
              action={
                <Button onClick={() => setMoving({ from: nameOf(holder), to: nameOf(place.node) })} disabled={offline || !!data.busy}>
                  Move it to {nameOf(place.node)}
                </Button>
              }
            >
              {data.busy ? `It can't move now: ${data.busy}.` : `A terminal on ${nameOf(place.node)} needs the branch there.`}
            </EmptyState>
          </Centered>
        ) : (
          <Centered>
            <EmptyState title={busy === "open" ? "Opening a terminal" : "No terminal"} className="max-w-md border-none">
              {busy === "open" ? <Spinner /> : `A shell in ${branch ?? "the branch"}'s folder${node ? ` on ${node.name}` : ""}.`}
            </EmptyState>
          </Centered>
        )}
      </div>
      {moving ? (
        <Confirm title={`Move ${branch} to ${moving.to}?`} action="Move and open" onConfirm={() => open(true)} onClose={() => setMoving(null)}>
          <p className="text-sm text-muted">
            {branch} is on {moving.from}. For a terminal on {moving.to} the branch, with its uncommitted files, goes there, and its terminals and
            commands on {moving.from} end. Commit what matters first if you are unsure.
          </p>
        </Confirm>
      ) : null}
    </div>
  );
}

function Centered({ children }: { children: ReactNode }) {
  return <div className="flex flex-1 items-center justify-center p-6 text-center text-xs text-muted">{children}</div>;
}

/** The node the terminal is on, in the top bar, like the chat's node in its message bar. */
function NodeChoice({ nodes, node, holder, onChange, disabled }: { nodes: Node[]; node: Node | undefined; holder: NodeId | null; onChange: (id: NodeId) => void; disabled: boolean }) {
  const options = runnerOptions(nodes).map((o) => (o.value === holder ? { ...o, hint: "Has the branch" } : o));
  if (node && !options.some((o) => o.value === node.id)) options.unshift({ value: node.id, label: node.name, icon: <IconServer size={13} />, hint: node.status, disabled: true });
  return (
    <Picker
      label="Node"
      icon={node?.isolation_tier === "sandboxed" ? <IconCpu size={12} /> : <IconServer size={12} />}
      value={node?.id ?? ""}
      display={node?.name ?? "Any node"}
      options={options}
      onChange={onChange}
      disabled={disabled}
    />
  );
}

/** One tab per terminal of the place, each with its own ×, a + after them, and what listens in the one shown. */
function Tabs({
  list,
  shown,
  onPick,
  onClose,
  onNew,
  opening,
  closing,
  offline,
  projectName,
}: {
  list: Terminal[];
  shown: Terminal | null;
  onPick: (id: TerminalId) => void;
  onClose: (t: Terminal) => void;
  onNew: () => void;
  opening: boolean;
  closing: boolean;
  offline: boolean;
  projectName: string;
}) {
  return (
    <div className="flex min-h-9 shrink-0 items-center gap-1 border-b border-line px-2 pointer-coarse:min-h-11">
      <div role="tablist" aria-label="Terminals" className="scrollbar-none flex min-w-0 items-center gap-1 overflow-x-auto">
        {list.map((t) => {
          const active = t.id === shown?.id;
          return (
            <div
              key={t.id}
              data-tab
              onAuxClick={(e) => {
                if (e.button === 1 && !offline && !closing) {
                  e.preventDefault();
                  onClose(t);
                }
              }}
              onMouseDown={(e) => e.button === 1 && e.preventDefault()}
              className={cx(
                "group relative inline-flex h-9 shrink-0 items-center pl-2.5 text-sm font-medium transition-colors pointer-coarse:h-11",
                active ? "text-fg" : "text-muted hover:text-fg",
                t.state === "exited" && !active && "text-faint",
              )}
            >
              <button type="button" role="tab" aria-selected={active} onClick={() => onPick(t.id)} className="h-full rounded-sm outline-offset-[-2px]">
                {terminalTitle(t)}
              </button>
              <button
                type="button"
                aria-label={`Close ${terminalTitle(t).toLowerCase()}`}
                title={offline ? NEEDS_HUB : "Close"}
                disabled={offline || closing}
                onClick={() => onClose(t)}
                className={cx(
                  "mx-1 inline-flex size-5 items-center justify-center rounded-sm text-faint transition-colors hover:bg-fg/[0.08] hover:text-fg focus-visible:opacity-100 focus-visible:outline-2 focus-visible:outline-offset-1 focus-visible:outline-fg disabled:cursor-not-allowed disabled:opacity-40 pointer-coarse:size-9",
                  active ? "opacity-100" : "opacity-0 group-hover:opacity-100 pointer-coarse:opacity-100",
                )}
              >
                <IconX size={12} />
              </button>
              {active ? <span className="absolute inset-x-2 bottom-0 h-0.5 bg-fg" /> : null}
            </div>
          );
        })}
      </div>
      <button
        type="button"
        aria-label="New terminal"
        title={offline ? NEEDS_HUB : "New terminal"}
        aria-busy={opening || undefined}
        disabled={offline || opening}
        onClick={onNew}
        className="inline-flex size-7 shrink-0 items-center justify-center rounded-md text-muted transition-colors hover:bg-fg/[0.06] hover:text-fg focus-visible:outline-2 focus-visible:outline-offset-1 focus-visible:outline-fg disabled:cursor-not-allowed disabled:opacity-40 pointer-coarse:size-11"
      >
        <IconPlus size={14} />
      </button>
      {shown ? <Ports terminal={shown} offline={offline} projectName={projectName} /> : null}
    </div>
  );
}

/** "Ports :20900 python3": what listens in the terminal (it has a port block of its own, `$PORT`). */
function Ports({ terminal, offline, projectName }: { terminal: Terminal; offline: boolean; projectName: string }) {
  const nodes = useApp((s) => s.nodes);
  const local = useLocalNodeId(nodes ?? []);
  const onNode = chatIsHere(terminal.node_id, local, isTauri());
  const previewDomain = usePreviewDomain(!onNode && !offline);
  const ports = terminal.ports;
  if (!ports) return null;
  const open = shownPorts(ports);
  const ctx: PortContext = { onNode, projectName, previewDomain, hub: hubParts() };
  const one = (p: OpenPort) =>
    p.web && (onNode || !offline) ? (
      <a key={p.port} href={portUrl(terminal, p.port, ctx)} target="_blank" rel="noopener noreferrer" className="tabular-nums underline-offset-2 hover:text-fg hover:underline">
        {portLabel(p)}
      </a>
    ) : (
      <span key={p.port} className="tabular-nums">
        {portLabel(p)}
      </span>
    );
  return (
    <span className="ml-3 hidden min-w-0 items-baseline gap-1.5 truncate text-xs text-muted sm:inline-flex">
      <span>Ports</span>
      {open.length ? open.map(one) : <span className="text-faint tabular-nums">:{ports.start}–{ports.end}</span>}
    </span>
  );
}
