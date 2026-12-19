// "⌁ :20012 vite" in the chat's context bar: a plug whenever the chat has a port block, then what listens for it (found
// by its node), at most two and "+N". The plug opens what the block is, which variables carry it and every port. A web port opens in a new tab; any other copies the `turnout forward` command that reaches it.
import { useRef, useState } from "react";
import type { Block, ChatPorts as Ports, NodeId, OpenPort, Project } from "../../bindings";
import { api } from "../../api/client";
import { NEEDS_HUB, useHubLink } from "../../api/hub";
import { hubParts, usePreviewDomain } from "../../api/preview";
import { cx, IconButton, useHint } from "../../components/ui";
import { IconPlug } from "../../components/icons";
import { Popover } from "../../components/Popover";
import { copyText } from "../../lib/clipboard";
import { isTauri } from "../../lib/tauri";
import { useLocalNodeId } from "../../lib/localNode";
import { blockEnv, chatIsHere, forwardCommand, portLabel, portUrl, shownPorts, type PortContext } from "../../lib/ports";
import { useApp } from "../../store/app";

export function ChatPorts({ block, ports, project, node }: { block: Block; ports: Ports | null | undefined; project: Project | undefined; node: NodeId | null | undefined }) {
  const hint = useHint();
  const nodes = useApp((s) => s.nodes);
  const local = useLocalNodeId(nodes ?? []);
  const offline = useHubLink().state === "offline";
  const [copied, setCopied] = useState<number | null>(null);
  const [panel, setPanel] = useState(false);
  const anchor = useRef<HTMLSpanElement>(null);
  const onNode = chatIsHere(node, local, isTauri());
  const previewDomain = usePreviewDomain(!onNode && !offline);
  if (!ports) return null;
  const open = shownPorts(ports);
  const ctx: PortContext = { onNode, projectName: project?.name ?? "", previewDomain, hub: hubParts() };
  const quiet = "inline-flex shrink-0 items-center pointer-coarse:min-h-11 underline-offset-2 transition-colors hover:text-fg hover:underline disabled:opacity-50 disabled:no-underline";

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
      <span key={p.port} className="inline-flex shrink-0 items-center gap-1.5">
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

  // The bar keeps it short: what was left running, then pages, at most two; the panel has every port.
  const ranked = [...open.filter((p) => p.left_running), ...open.filter((p) => !p.left_running && p.web), ...open.filter((p) => !p.left_running && !p.web)];
  const inBar = ranked.slice(0, 2);
  const more = ranked.length - inBar.length;
  const range = `:${ports.start}–${ports.end}`;
  const listening = open.length ? `${open.length} listening` : "nothing listens yet";

  return (
    <span className="inline-flex shrink-0 items-center gap-x-2.5">
      <span ref={anchor} className={cx("inline-flex", inBar.length > 0 && "-mr-2")}>
        <IconButton
          label={`Ports ${range}, ${listening}`}
          aria-expanded={panel}
          onClick={() => setPanel((v) => !v)}
          className={cx("text-faint", panel && "bg-fg/[0.06] text-fg")}
        >
          <IconPlug size={14} />
        </IconButton>
      </span>
      {inBar.map(one)}
      {more > 0 ? (
        <button type="button" aria-label={`${more} more port${more === 1 ? "" : "s"}`} onClick={() => setPanel(true)} className={cx(quiet, "tabular-nums")}>
          +{more}
        </button>
      ) : null}
      {panel ? (
        <Popover anchor={anchor} align="end" onClose={() => setPanel(false)} className="w-[min(24rem,calc(100vw-1rem))]">
          <div className="flex flex-col gap-3 px-3 py-2.5 text-sm text-muted">
            <p>
              <span className="text-fg tabular-nums">{range}</span> is this chat's. Its agent, terminals and checks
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
            {open.length ? (
              <div className="flex flex-col gap-1">
                <span>Listening</span>
                {open.map((p) => (
                  <span key={p.port} className="flex">
                    {one(p)}
                  </span>
                ))}
              </div>
            ) : (
              <span>Nothing listens yet.</span>
            )}
          </div>
        </Popover>
      ) : null}
    </span>
  );
}
