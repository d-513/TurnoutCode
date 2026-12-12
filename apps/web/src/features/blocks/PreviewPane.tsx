// Web preview (Hub reverse proxy `<branch>.<project>.<domain>`) and remote GUI (noVNC over
// `WS /api/v1/blocks/{id}/vnc`). OWNER: W5.
import { useEffect, useRef, useState } from "react";
import type { Block, Project } from "../../bindings";
import { wsUrl } from "../../api/client";
import { slug } from "../../lib/format";
import { Button, Dot, Input } from "../../components/ui";
import { IconExternal, IconRefresh } from "../../components/icons";

const DOMAIN_KEY = "turnout.previewDomain";

export function previewUrl(block: Pick<Block, "branch">, project: Pick<Project, "name">, domain: string, scheme = location.protocol): string {
  return `${scheme}//${slug(block.branch)}.${slug(project.name)}.${domain.replace(/^\.+/, "")}/`;
}

export function PreviewPane({ block, project }: { block: Block; project: Project | undefined }) {
  const [domain, setDomain] = useState(() => localStorage.getItem(DOMAIN_KEY) ?? "turnout.local");
  const [nonce, setNonce] = useState(0);
  const url = project ? previewUrl(block, project, domain) : null;

  return (
    <div className="flex h-full min-h-0 flex-col">
      <div className="flex flex-wrap items-center gap-2 border-b border-line px-3 py-1.5">
        <span className="min-w-0 flex-1 truncate font-mono text-[11px] text-muted">{url ?? "…"}</span>
        <label className="flex items-center gap-1 text-[11px] text-faint">
          domain
          <Input
            aria-label="Preview domain"
            className="h-6 w-36 font-mono text-[11px]"
            value={domain}
            onChange={(e) => {
              setDomain(e.target.value);
              localStorage.setItem(DOMAIN_KEY, e.target.value);
            }}
          />
        </label>
        <Button size="sm" variant="ghost" aria-label="Reload preview" onClick={() => setNonce((n) => n + 1)}>
          <IconRefresh size={13} />
        </Button>
        {url ? (
          <a href={url} target="_blank" rel="noreferrer" className="inline-flex h-7 items-center gap-1 rounded px-2 text-xs text-muted hover:bg-hover hover:text-fg">
            <IconExternal size={13} /> Open
          </a>
        ) : null}
      </div>
      {url ? <iframe key={nonce} title="Web preview" src={url} className="min-h-0 w-full flex-1 bg-white" /> : null}
    </div>
  );
}

type VncState = "idle" | "connecting" | "connected" | "disconnected";

export function VncPane({ blockId }: { blockId: string }) {
  const host = useRef<HTMLDivElement>(null);
  const rfbRef = useRef<{ disconnect(): void } | null>(null);
  const [state, setState] = useState<VncState>("idle");
  const [error, setError] = useState<string | null>(null);

  const connect = async () => {
    if (!host.current) return;
    setError(null);
    setState("connecting");
    try {
      const { default: RFB } = await import("@novnc/novnc");
      const rfb = new RFB(host.current, wsUrl(`/blocks/${encodeURIComponent(blockId)}/vnc`));
      rfb.scaleViewport = true;
      rfb.resizeSession = true;
      rfb.addEventListener("connect", () => setState("connected"));
      rfb.addEventListener("disconnect", () => setState("disconnected"));
      rfbRef.current = rfb;
    } catch (e) {
      setError(String(e));
      setState("disconnected");
    }
  };

  useEffect(() => () => rfbRef.current?.disconnect(), []);

  return (
    <div className="flex h-full min-h-0 flex-col">
      <div className="flex items-center gap-2 border-b border-line px-3 py-1.5 text-[11px] text-muted">
        <Dot tone={state === "connected" ? "ok" : state === "connecting" ? "warn" : "muted"} pulse={state === "connecting"} />
        {state === "connected" ? "Remote desktop (Xvfb/Weston + WayVNC)" : state === "connecting" ? "Connecting…" : "Not connected"}
        {state === "idle" || state === "disconnected" ? (
          <Button size="sm" className="ml-auto" onClick={connect}>
            Connect
          </Button>
        ) : (
          <Button size="sm" variant="ghost" className="ml-auto" onClick={() => rfbRef.current?.disconnect()}>
            Disconnect
          </Button>
        )}
      </div>
      {error ? <p className="px-3 py-2 text-xs text-err">{error}</p> : null}
      <div ref={host} className="min-h-0 flex-1 bg-black" data-testid="vnc" />
    </div>
  );
}
