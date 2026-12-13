// Live preview: web app via the Hub reverse proxy (`<branch>.<project>.<domain>`) and the remote
// GUI desktop via noVNC (`WS /api/v1/blocks/{id}/vnc`), behind one browser-chrome bar.
// OWNER: W5 (Team B — session workspace).
import { useEffect, useRef, useState, type ReactNode } from "react";
import type { Block, Project } from "../../bindings";
import { wsUrl } from "../../api/client";
import { slug } from "../../lib/format";
import { href } from "../../lib/router";
import { Button, cx, Dot, EmptyState, IconButton, Segmented, Tooltip } from "../../components/ui";
import { IconExternal, IconGlobe, IconMonitor, IconRefresh, IconSettings } from "../../components/icons";

const DOMAIN_KEY = "turnout.previewDomain";

export type PreviewMode = "web" | "desktop";

export function previewUrl(block: Pick<Block, "branch">, project: Pick<Project, "name">, domain: string, scheme = location.protocol): string {
  return `${scheme}//${slug(block.branch)}.${slug(project.name)}.${domain.replace(/^\.+/, "")}/`;
}

/**
 * Preview surface. `live` = the session has (or is getting) a workspace with a port slot;
 * `guiUnavailable` = reason the assigned node can't stream a desktop, if any.
 */
export function PreviewPane({
  block,
  project,
  mode = "web",
  live = true,
  guiUnavailable,
}: {
  block: Block;
  project: Project | undefined;
  mode?: PreviewMode;
  live?: boolean;
  guiUnavailable?: string | null;
}) {
  const [domain, setDomain] = useState(() => localStorage.getItem(DOMAIN_KEY) ?? "turnout.local");
  const [editing, setEditing] = useState(false);
  const [nonce, setNonce] = useState(0);
  const url = project ? previewUrl(block, project, domain) : null;

  const switchMode = (m: PreviewMode) => {
    location.hash = href({ name: "block", blockId: block.id, tab: m === "web" ? "preview" : "desktop" });
  };

  return (
    <div className="flex h-full min-h-0 flex-1 flex-col bg-bg p-2 md:p-3">
      <div className="flex min-h-0 flex-1 flex-col overflow-hidden rounded-xl border border-line bg-surface shadow-card">
        {/* Browser chrome */}
        <div className="flex h-10 shrink-0 items-center gap-1.5 border-b border-line px-2">
          <Segmented<PreviewMode>
            label="Preview source"
            value={mode}
            onChange={switchMode}
            options={[
              { value: "web", label: "Web", icon: <IconGlobe size={12} /> },
              { value: "desktop", label: "Desktop", icon: <IconMonitor size={12} /> },
            ]}
          />
          {mode === "web" ? (
            <>
              <IconButton label="Reload preview" size="xs" disabled={!url || !live} onClick={() => setNonce((n) => n + 1)}>
                <IconRefresh size={13} />
              </IconButton>
              <div className="flex h-7 min-w-0 flex-1 items-center gap-1.5 rounded-md bg-black/25 px-2.5 ring-1 ring-inset ring-line">
                <Dot tone={live ? "ok" : "muted"} className="size-1.5" label={live ? "Preview live" : "No preview running"} />
                {editing ? (
                  <label className="flex min-w-0 flex-1 items-center gap-1 font-mono text-2xs text-faint">
                    <span className="shrink-0">*.{slug(project?.name ?? "project")}.</span>
                    <input
                      autoFocus
                      aria-label="Preview domain"
                      className="min-w-0 flex-1 bg-transparent text-fg focus:outline-none"
                      value={domain}
                      onChange={(e) => {
                        setDomain(e.target.value);
                        localStorage.setItem(DOMAIN_KEY, e.target.value);
                      }}
                      onBlur={() => setEditing(false)}
                      onKeyDown={(e) => (e.key === "Enter" || e.key === "Escape") && setEditing(false)}
                    />
                  </label>
                ) : (
                  <span className="min-w-0 flex-1 truncate font-mono text-2xs text-muted" title={url ?? undefined}>
                    {url ? <UrlText url={url} /> : "Resolving preview address…"}
                  </span>
                )}
                <Tooltip content="Preview domain">
                  <button
                    type="button"
                    aria-label="Edit preview domain"
                    onClick={() => setEditing((v) => !v)}
                    className={cx("-mr-1 rounded p-0.5 text-ghost transition-colors hover:text-fg", editing && "text-fg")}
                  >
                    <IconSettings size={12} />
                  </button>
                </Tooltip>
              </div>
              {url ? (
                <Tooltip content="Open in new tab">
                  <a
                    href={url}
                    target="_blank"
                    rel="noreferrer"
                    aria-label="Open preview in new tab"
                    className="inline-flex size-6 shrink-0 items-center justify-center rounded-[5px] text-muted transition-colors hover:bg-white/[0.05] hover:text-fg"
                  >
                    <IconExternal size={13} />
                  </a>
                </Tooltip>
              ) : null}
            </>
          ) : null}
        </div>

        {mode === "desktop" ? (
          guiUnavailable ? (
            <Blank icon={<IconMonitor size={18} />} title="No desktop on this node">
              {guiUnavailable}
            </Blank>
          ) : (
            <VncPane blockId={block.id} />
          )
        ) : url && live ? (
          <iframe key={nonce} title="Web preview" src={url} className="min-h-0 w-full flex-1 border-0 bg-white" />
        ) : (
          <Blank icon={<IconGlobe size={18} />} title="No preview running">
            Start the session and run your dev server on <code className="font-mono text-fg">$PORT</code> — it will appear here and at a
            shareable branch URL.
          </Blank>
        )}
      </div>
    </div>
  );
}

function UrlText({ url }: { url: string }) {
  const m = /^(\w+:\/\/)([^/]+)(.*)$/.exec(url);
  if (!m) return <>{url}</>;
  return (
    <>
      <span className="text-ghost">{m[1]}</span>
      <span className="text-fg">{m[2]}</span>
      <span className="text-ghost">{m[3]}</span>
    </>
  );
}

function Blank({ icon, title, children }: { icon: ReactNode; title: string; children: ReactNode }) {
  return (
    <div className="dot-grid flex flex-1 items-center justify-center p-6">
      <EmptyState icon={icon} title={title} className="max-w-md border-none bg-transparent">
        {children}
      </EmptyState>
    </div>
  );
}

type VncState = "idle" | "connecting" | "connected" | "disconnected";

const VNC_LABEL: Record<VncState, string> = {
  idle: "Not connected",
  connecting: "Connecting…",
  connected: "Streaming remote desktop",
  disconnected: "Disconnected",
};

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

  const idle = state === "idle" || state === "disconnected";

  return (
    <div className="flex min-h-0 flex-1 flex-col">
      <div className="flex h-8 shrink-0 items-center gap-2 border-b border-line-soft px-3 text-2xs text-faint">
        <Dot tone={state === "connected" ? "ok" : state === "connecting" ? "warn" : "muted"} pulse={state === "connecting"} className="size-1.5" />
        {VNC_LABEL[state]}
        {state === "connected" ? <span className="text-ghost">· Xvfb/Weston + WayVNC</span> : null}
        {!idle ? (
          <Button size="xs" variant="ghost" className="ml-auto" onClick={() => rfbRef.current?.disconnect()}>
            Disconnect
          </Button>
        ) : null}
      </div>
      {error ? <p className="border-b border-line-soft px-3 py-2 text-xs text-err">{error}</p> : null}
      <div className="relative min-h-0 flex-1 bg-black">
        <div ref={host} className="absolute inset-0" data-testid="vnc" />
        {idle ? (
          <div className="dot-grid absolute inset-0 flex items-center justify-center bg-bg p-6">
            <EmptyState
              icon={<IconMonitor size={18} />}
              title={state === "disconnected" ? "Desktop stream ended" : "Remote desktop"}
              className="max-w-md border-none bg-transparent"
              action={
                <Button variant="primary" size="sm" onClick={connect}>
                  {state === "disconnected" ? "Reconnect" : "Connect"}
                </Button>
              }
            >
              Watch and drive GUI apps running in the session's workspace.
            </EmptyState>
          </div>
        ) : null}
      </div>
    </div>
  );
}
