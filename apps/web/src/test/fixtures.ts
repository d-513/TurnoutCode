// Test fixtures + a route-keyed fetch mock for the Hub API.
import { vi } from "vitest";
import { screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import type { Block, BranchGraph, BranchLane, Dashboard, PullRequest, HarnessKind, Node, Project, SessionEvent, SessionPayload, Work } from "../bindings";

let n = 0;
const id = (p: string) => `${p}-${String(++n).padStart(4, "0")}`;

export const project = (o: Partial<Project> = {}): Project => ({
  id: "p1",
  name: "api",
  bare_repo_path: "/var/lib/turnout/repos/p1.git",
  origin_url: "git@github.com:acme/api.git",
  forge: "github",
  repo: "acme/api",
  default_branch: "main",
  default_use_browser: true,
  default_desktop_mode: "off",
  created_at: Date.now() - 86_400_000,
  ...o,
});

export const block = (o: Partial<Block> = {}): Block => ({
  id: id("b"),
  project_id: "p1",
  branch: "main",
  parent_branch: null,
  title: "Block",
  status: "completed",
  harness: "claude_code",
  permission_mode: "auto",
  target_node_id: null,
  model: null,
  effort: "high",
  use_browser: true,
  desktop_mode: "off",
  files_changed: 2,
  lines_added: 10,
  lines_deleted: 3,
  created_at: ++n,
  updated_at: n,
  pinned_at: null,
  reconciling: false,
  reviewer: false,
  started_by: null,
  family_paused: false,
  ...o,
});

export const lane = (o: Partial<BranchLane> = {}): BranchLane => ({
  branch: "main",
  parent_branch: null,
  blocks: [],
  lease: null,
  pr: null,
  behind_origin: 0,
  ahead_origin: 0,
  ...o,
});

export const graph = (lanes: BranchLane[], deps: BranchGraph["dependencies"] = []): BranchGraph => ({
  project_id: "p1",
  lanes,
  dependencies: deps,
});

export const pr = (o: Partial<PullRequest> = {}): PullRequest => ({
  project_id: "p1",
  forge: "github",
  number: 42,
  branch: "feat/x",
  title: "Feat X",
  url: "https://github.com/acme/api/pull/42",
  state: "open",
  ci_status: "success",
  unresolved_cnt: 0,
  updated_at: 1,
  ...o,
});

export const node = (o: Partial<Node> = {}): Node => ({
  id: id("n"),
  parent_node_id: null,
  name: "laptop",
  endpoint_id: "abcdef0123456789abcdef",
  isolation_tier: "host",
  capabilities: {
    runner: {
      os: "linux",
      arch: "x86_64",
      harnesses: ["claude_code", "codex"],
      git_version: "2.47",
      gui: false,
      host_gui: false,
      host_gui_backend: null,
    },
    built_in: [],
  },
  sandbox_backend: null,
  provider_instance: null,
  project_id: null,
  status: "online",
  last_seen_at: Date.now(),
  ...o,
});

export const dashboard = (o: Partial<Dashboard> = {}): Dashboard => ({
  project_id: "p1",
  name: "fan-out",
  title: "Fan-out",
  description: "One post per finished test",
  branches: [],
  events: [],
  timers: {},
  problem: null,
  has_page: true,
  has_backend: true,
  mode: "read_project",
  dropped_from: null,
  sandbox_default: false,
  mode_seen: "m1",
  tell: false,
  tell_changed: false,
  tell_seen: "t1",
  paused: false,
  data_bytes: 2048,
  last_error: null,
  updated_at: 1000,
  ...o,
});

/** `turn`: the `seq` of the message it belongs to. */
export const event = (block_id: string, seq: number, payload: SessionPayload, turn = 1): SessionEvent => ({
  id: `e-${block_id}-${seq}`,
  block_id,
  seq,
  event_type: payload.type,
  payload,
  turn: `e-${block_id}-${payload.type === "user_prompt" ? seq : turn}`,
  created_at: 1000 + seq,
});

/** An agent at work on the message with that `seq`. */
export const work = (block_id: string, turn = 1, harness: HarnessKind = "claude_code"): Work => ({ turn: `e-${block_id}-${turn}`, harness, since: 1000, can_steer: null });

/** "Codex took over". */
export const handoff = (from: HarnessKind, to: HarnessKind) => ({ type: "handoff", from, to }) as SessionPayload;

type Handler = (body: unknown, url: URL) => unknown | Response;

/** Install a fetch mock keyed by `"METHOD /path"` (path without `/api/v1` and query). */
export function mockFetch(routes: Record<string, Handler>) {
  const fn = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
    const url = new URL(String(input), "http://hub.test");
    const key = `${init?.method ?? "GET"} ${url.pathname.replace(/^\/api\/v1/, "")}`;
    const h = routes[key];
    if (!h) return new Response(JSON.stringify({ code: "not_found", message: `no mock for ${key}` }), { status: 404 });
    // JSON bodies are parsed; files (artifacts) are handed over as they are.
    const out = h(typeof init?.body === "string" ? JSON.parse(init.body) : init?.body, url);
    if (out instanceof Response) return out;
    return new Response(JSON.stringify(out), { status: 200, headers: { "Content-Type": "application/json" } });
  });
  vi.stubGlobal("fetch", fn);
  return fn;
}

/** Find the parsed JSON body of the first call matching `"METHOD /path"`. */
export function callBody(fn: ReturnType<typeof mockFetch>, key: string): unknown {
  const call = fn.mock.calls.find(([input, init]) => {
    const url = new URL(String(input), "http://hub.test");
    return `${init?.method ?? "GET"} ${url.pathname.replace(/^\/api\/v1/, "")}` === key;
  });
  if (!call) throw new Error(`no call to ${key}`);
  const body = call[1]?.body;
  return typeof body === "string" ? JSON.parse(body) : body;
}

/** Choose an option in a `Picker` (button + listbox) by its label. */
export async function pick(label: string, option: string | RegExp) {
  await userEvent.click(screen.getByRole("button", { name: new RegExp(`^${label}: `) }));
  await userEvent.click(within(screen.getByRole("listbox", { name: label })).getByRole("option", { name: option }));
}

/** Opens the panel behind the message bar's agent button; returns it. */
export async function openRunSettings() {
  await userEvent.click(screen.getByRole("button", { name: /^Agent and how it works/ }));
  return screen.getByRole("dialog", { name: "Agent and how it works" });
}

/** A choice in that panel (agent, access); the panel stays open. */
export async function chooseRun(group: "Agent" | "Access", option: string | RegExp) {
  const panel = screen.queryByRole("dialog", { name: "Agent and how it works" }) ?? (await openRunSettings());
  await userEvent.click(within(within(panel).getByRole("radiogroup", { name: group })).getByRole("radio", { name: option }));
}
