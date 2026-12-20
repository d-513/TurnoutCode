// The chat's ports in the top bar, condensed: a plug and how many listen (just the plug while nothing does). Shown
// whenever the chat has a port block. It opens the panel with the rest: the block, the variables that carry it, and
// one line per port that listens. A web port opens in a new tab; any other copies the `turnout forward` command that
// reaches it.
import { useRef, useState } from "react";
import type { Block, ChatPorts as Ports, NodeId, OpenPort, Project } from "../../bindings";
import { api } from "../../api/client";
import { NEEDS_HUB, useHubLink } from "../../api/hub";
import { hubParts, usePreviewDomain } from "../../api/preview";
import { cx, useHint } from "../../components/ui";
import { Popover } from "../../components/Popover";
import { IconGlobe, IconPlug } from "../../components/icons";
import { copyText } from "../../lib/clipboard";
import { isTauri } from "../../lib/tauri";
import { useLocalNodeId } from "../../lib/localNode";
import { blockEnv, chatIsHere, forwardCommand, portLabel, portUrl, portsWords, shownPorts, type PortContext } from "../../lib/ports";
import { useApp } from "../../store/app";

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
  const quiet = "underline-offset-2 transition-colors hover:text-fg hover:underline disabled:opacity-50 disabled:no-underline";

  const row = (p: OpenPort) => {
    const needsHub = !(p.web && onNode) && offline;
    const label = portLabel(p);
    const main =
      p.web && !needsHub ? (
        <a href={portUrl(block, p.port, ctx)} target="_blank" rel="noopener noreferrer" {...hint(`Open ${label} in a new tab`)} className={cx(quiet, "text-fg")}>
          {label}
        </a>
      ) : (
        <button
          type="button"
          disabled={needsHub || p.web}
          {...hint(needsHub ? NEEDS_HUB : p.web ? undefined : `Copy ${forwardCommand(block.id, p.port)}`)}
          onClick={() => void copyText(forwardCommand(block.id, p.port)).then((ok) => ok && setCopied(p.port))}
          className={cx(quiet, "text-fg")}
        >
          {copied === p.port ? `${label} copied` : label}
        </button>
      );
    return (
      <li key={p.port} className="flex min-w-0 items-center gap-2 font-mono text-xs tabular-nums">
        {p.web ? <IconGlobe size={13} className="shrink-0 text-faint" /> : <IconPlug size={13} className="shrink-0 text-faint" />}
        <span className="min-w-0 truncate">{main}</span>
        {p.left_running ? (
          <>
            <span className="shrink-0 font-sans text-faint">left running</span>
            <button
              type="button"
              disabled={offline}
              {...hint(offline ? NEEDS_HUB : `Stop what listens on ${label}`)}
              onClick={() => void api.stopPort(block.id, p.port).catch(() => {})}
              className={cx(quiet, "ml-auto shrink-0 font-sans text-fg")}
            >
              Stop
            </button>
          </>
        ) : null}
      </li>
    );
  };

  return (
    <span className="inline-flex shrink-0 items-center">
      <button
        ref={anchor}
        type="button"
        aria-expanded={panel}
        aria-label={`Ports, ${portsWords(ports)}`}
        {...hint(`Ports ${ports.start}–${ports.end}: ${portsWords(ports)}`)}
        onClick={() => setPanel((v) => !v)}
        className="inline-flex items-center gap-1 tabular-nums transition-colors hover:text-fg"
      >
        <IconPlug size={14} className={cx("shrink-0", !open.length && "text-faint")} />
        {open.length ? open.length : null}
      </button>
      {panel ? (
        <Popover anchor={anchor} align="end" onClose={() => setPanel(false)} className="w-[min(24rem,calc(100vw-1rem))]">
          <div className="flex flex-col gap-3 px-3 py-2.5 text-sm text-muted">
            {open.length ? <ul className="flex flex-col gap-1.5">{open.map(row)}</ul> : <p>Nothing listens yet.</p>}
            <p className="border-t border-line pt-2.5">
              <span className="text-fg tabular-nums">
                :{ports.start}–{ports.end}
              </span>{" "}
              is this chat's. Its agent, terminals and checks get these variables, so a dev server started on{" "}
              <code className="font-mono text-fg">$PORT</code> stays out of the way of other chats.
            </p>
            <dl className="grid grid-cols-[auto_1fr] gap-x-4 gap-y-0.5 font-mono text-xs">
              {blockEnv(ports).map(([k, v]) => (
                <div key={k} className="contents">
                  <dt>{k}</dt>
                  <dd className="text-fg tabular-nums">{v}</dd>
                </div>
              ))}
            </dl>
          </div>
        </Popover>
      ) : null}
    </span>
  );
}
