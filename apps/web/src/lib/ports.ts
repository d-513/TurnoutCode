// Where a chat's ports open. `portUrl` is the one place that decides: on the chat's own computer the
// port is simply `localhost`; anywhere else it goes through the Hub's preview host
// `<port>-<branch>.<project>.<domain>` (`crates/hub/src/proxy.rs`).
import type { BlockId, ChatPorts, OpenPort } from "../bindings";

/** The Hub's `git::slugify`: ASCII letters and digits lowercased, every other run one dash, no dashes at the ends. */
export function slugify(s: string): string {
  let out = "";
  for (const c of s) {
    if (/^[A-Za-z0-9]$/.test(c)) out += c.toLowerCase();
    else if (!out.endsWith("-")) out += "-";
  }
  return out.replace(/^-+|-+$/g, "");
}

export type PortContext = {
  /** This device is the chat's computer (the desktop app, whose daemon is the chat's node). */
  onNode: boolean;
  projectName: string;
  /** The Hub's `preview_domain` setting; `null` = not known yet: `localhost`, which always works. */
  previewDomain: string | null;
  /** Where the page talks to the Hub: `http://127.0.0.1:7878`. */
  hub: { protocol: string; hostname: string; port: string };
};

/** The address that opens a port of a chat. */
export function portUrl(block: { branch: string }, port: number, ctx: PortContext): string {
  if (ctx.onNode) return `http://localhost:${port}`;
  const domain = ctx.previewDomain?.trim() || "localhost";
  const at = ctx.hub.port ? `:${ctx.hub.port}` : "";
  return `${ctx.hub.protocol}//${port}-${slugify(block.branch)}.${slugify(ctx.projectName)}.${domain}${at}`;
}

/** Whether the chat runs on this computer: only the desktop app can say so, and only when it has a node. */
export function chatIsHere(chatNode: string | null | undefined, localNode: string | null, desktop: boolean): boolean {
  return desktop && !!chatNode && chatNode === localNode;
}

export const forwardCommand = (chat: BlockId, port: number) => `turnout forward ${chat} ${port}`;

/** ":20013 vite", or ":20013 → 3000 vite" for a port the chat bound inside its own network (`inner`). */
export const portLabel = (p: Pick<OpenPort, "port" | "process" | "inner">) =>
  `:${p.port}${p.inner != null ? ` → ${p.inner}` : ""}${p.process ? ` ${p.process}` : ""}`;

/** What the header shows: the ports that are open, lowest first (the node sends them so). */
export const shownPorts = (ports: ChatPorts | null | undefined): OpenPort[] => ports?.open ?? [];

/** The ports in words, for the top bar's plug: "nothing listens", "2 listen", "1 listens, 1 left running". */
export function portsWords(ports: Pick<ChatPorts, "open">): string {
  const n = ports.open.length;
  if (!n) return "nothing listens";
  const left = ports.open.filter((p) => p.left_running).length;
  return `${n} listen${n === 1 ? "s" : ""}${left ? `, ${left} left running` : ""}`;
}

/** What every process of the chat finds in its environment (`protocol::ports::block_env`), for the ports panel. */
export const blockEnv = (p: Pick<ChatPorts, "start" | "end">): [string, number][] => [
  ["PORT", p.start],
  ["API_PORT", p.start + 1],
  ["DB_PORT", p.start + 2],
  ["TURNOUT_PORT_RANGE_START", p.start],
  ["TURNOUT_PORT_RANGE_END", p.end],
];
