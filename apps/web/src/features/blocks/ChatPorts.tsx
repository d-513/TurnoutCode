// "Ports :20012 vite · :20013 node" in the chat header: what listens for this chat, found by its node. Shown whenever
// the chat has a port block (then "Ports :20010–20019" with nothing open); the label opens what the block is and
// which variables carry it. A web port opens in a new tab; any other copies the `turnout forward` command that reaches it.
import { useEffect, useRef, useState } from "react";
import type { Block, ChatPorts as Ports, NodeId, OpenPort, Project } from "../../bindings";
import { api } from "../../api/client";
import { hubLink, NEEDS_HUB, useHubLink } from "../../api/hub";
import { useHint } from "../../components/ui";
import { Popover } from "../../components/Popover";
import { copyText } from "../../lib/clipboard";
import { isTauri } from "../../lib/tauri";
import { useLocalNodeId } from "../../lib/localNode";
import { blockEnv, chatIsHere, forwardCommand, portLabel, portUrl, shownPorts, type PortContext } from "../../lib/ports";
import { useApp } from "../../store/app";

let domain: Promise<string | null> | null = null;
/** The Hub's preview domain, asked once. */
function usePreviewDomain(wanted: boolean): string | null {
  const [value, setValue] = useState<string | null>(null);
  useEffect(() => {
    if (!wanted) return;
    domain ??= api.getHubSettings().then(
      (s) => s.preview_domain,
      () => {
        domain = null;
        return null;
      },
    );
    let live = true;
    void domain.then((d) => live && setValue(d));
    return () => {
      live = false;
    };
  }, [wanted]);
  return value;
}

function hubParts(): PortContext["hub"] {
  const base = hubLink.get().base;
  const u = new URL(base || location.origin);
  return { protocol: u.protocol, hostname: u.hostname, port: u.port };
}

export function ChatPorts({ block, ports, project, node }: { block: Block; ports: Ports | null | undefined; project: Project | undefined; node: NodeId | null | undefined }) {
  const hint = useHint();
  const nodes = useApp((s) => s.nodes);
  const local = useLocalNodeId(nodes ?? []);
  const offline = useHubLink().state === "offline";
  const [copied, setCopied] = useState<number | null>(null);
  const [panel, setPanel] = useState(false);
  const anchor = useRef<HTMLButtonElement>(null);
  const onNode = chatIsHere(node, local, isTauri());
  const previewDomain = usePreviewDomain(!onNode && !offline);
  if (!ports) return null;
  const open = shownPorts(ports);
  const ctx: PortContext = { onNode, projectName: project?.name ?? "", previewDomain, hub: hubParts() };
  const quiet = "shrink-0 underline-offset-2 transition-colors hover:text-fg hover:underline disabled:opacity-50 disabled:no-underline";

  const one = (p: OpenPort) => {
    const needsHub = !(p.web && onNode) && offline;
    const label = portLabel(p);
    const main =
      p.web && !needsHub ? (
        <a
          href={portUrl(block, p.port, ctx)}
          target="_blank"
          rel="noopener noreferrer"
          {...hint(`Open ${label} in a new tab`)}
          className={quiet}
        >
          {label}
        </a>
      ) : (
        <button
          type="button"
          disabled={needsHub || p.web}
          {...hint(needsHub ? NEEDS_HUB : p.web ? undefined : `Copy ${forwardCommand(block.id, p.port)}`)}
          onClick={() => void copyText(forwardCommand(block.id, p.port)).then((ok) => ok && setCopied(p.port))}
          className={quiet}
        >
          {copied === p.port ? `${label} copied` : label}
        </button>
      );
    return (
      <span key={p.port} className="inline-flex shrink-0 items-baseline gap-1.5">
        {main}
        {p.left_running ? (
          <>
            <span className="text-faint">left running</span>
            <button
              type="button"
              disabled={offline}
              {...hint(offline ? NEEDS_HUB : `Stop what listens on ${label}`)}
              onClick={() => void api.stopPort(block.id, p.port).catch(() => {})}
              className={quiet}
            >
              Stop
            </button>
          </>
        ) : null}
      </span>
    );
  };

  const list = (
    <>
      {open.map((p, i) => (
        <span key={p.port} className="inline-flex items-baseline gap-1.5">
          {i > 0 ? <span className="text-faint">·</span> : null}
          {one(p)}
        </span>
      ))}
    </>
  );

  return (
    <span className="inline-flex shrink-0 items-baseline gap-1.5">
      <button
        ref={anchor}
        type="button"
        aria-expanded={panel}
        {...hint("This chat's ports: the block Turnout gave it and what listens")}
        onClick={() => setPanel((v) => !v)}
        className={quiet}
      >
        Ports
      </button>
      {open.length ? list : <span className="text-faint tabular-nums">:{ports.start}–{ports.end}</span>}
      {panel ? (
        <Popover anchor={anchor} align="end" onClose={() => setPanel(false)} className="w-[min(24rem,calc(100vw-1rem))]">
          <div className="flex flex-col gap-3 px-3 py-2.5 text-sm text-muted">
            <p>
              <span className="text-fg">:{ports.start}–{ports.end}</span> is this chat's. Its agent, terminals and checks
              get these variables, so a dev server started on <code className="font-mono text-fg">$PORT</code> stays out of the way of
              other chats.
            </p>
            <dl className="grid grid-cols-[auto_1fr] gap-x-4 gap-y-0.5 font-mono text-xs">
              {blockEnv(ports).map(([k, v]) => (
                <div key={k} className="contents">
                  <dt>{k}</dt>
                  <dd className="text-fg tabular-nums">{v}</dd>
                </div>
              ))}
            </dl>
            <div className="flex flex-wrap items-baseline gap-x-1.5 gap-y-1">
              {open.length ? (
                <>
                  <span>Listening:</span>
                  {list}
                </>
              ) : (
                <span>Nothing listens yet.</span>
              )}
            </div>
          </div>
        </Popover>
      ) : null}
    </span>
  );
}
