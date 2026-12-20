// The command that adds a computer to the Hub: the one place its text is made.
// `turnoutd join` enrolls, saves the Hub's address and registers turnoutd as a background service
// (crates/daemon/src/join.rs); the Hub never asks anyone to leave a terminal open.
import type { JoinTokenResponse } from "../bindings";
import { hubLink } from "../api/hub";

/** What a computer does besides forwarding (any computer can be a route). At least one is on. */
export type NodeRolesChoice = { chats: boolean; executors: boolean };

/** Where the Hub is for someone on another computer: the address this page uses. */
export function hubAddress(): string {
  return hubLink.get().base || location.origin;
}

/** `localhost` and friends mean "this computer" on the one that runs the command, not here. */
const isLoopback = (url: string) => {
  try {
    const host = new URL(url).hostname.replace(/^\[|\]$/g, "");
    return host === "localhost" || host.endsWith(".localhost") || host === "::1" || /^127\./.test(host);
  } catch {
    return false;
  }
};

const quote = (s: string) => (/^[\w.@/:+-]+$/.test(s) ? s : `'${s.replace(/'/g, `'\\''`)}'`);

/** The Hub's address as the command shows it: a placeholder when this page reaches it as localhost. */
export const hubAddressForCommand = (url: string) => (isLoopback(url) ? "<hub-url>" : url);

/** `turnoutd join <hub-url> --join-token <token> [--node-name n] [--run-chats off] [--host-sandboxes off]` */
export function joinCommand(t: JoinTokenResponse, name: string, roles: NodeRolesChoice, hub: string = hubAddress()): string {
  return [
    `turnoutd join ${quote(hubAddressForCommand(hub.replace(/\/+$/, "")))} --join-token ${t.token}`,
    name ? `--node-name ${quote(name)}` : "",
    roles.chats ? "" : "--run-chats off",
    roles.executors ? "" : "--host-sandboxes off",
  ]
    .filter(Boolean)
    .join(" ");
}
