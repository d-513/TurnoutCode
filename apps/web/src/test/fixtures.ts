// Test fixtures + a route-keyed fetch mock for the Hub API.
import { vi } from "vitest";
import { screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import type { Block, BranchGraph, BranchLane, GithubPr, Node, Project, SessionEvent, SessionPayload } from "../bindings";

let n = 0;
const id = (p: string) => `${p}-${String(++n).padStart(4, "0")}`;

export const project = (o: Partial<Project> = {}): Project => ({
  id: "p1",
  name: "api",
  bare_repo_path: "/var/lib/turnout/repos/p1.git",
  origin_url: "git@github.com:acme/api.git",
  github_owner: "acme",
  github_repo: "api",
  default_branch: "main",
  created_at: Date.now() - 86_400_000,
  ...o,
});

export const block = (o: Partial<Block> = {}): Block => ({
  id: id("b"),
  project_id: "p1",
  branch: "main",
  parent_branch: null,
  title: "Block",
  kind: "task",
  status: "completed",
  harness: "claude_code",
  permission_mode: "auto",
  target_node_id: null,
  plan_mode: false,
  files_changed: 2,
  lines_added: 10,
  lines_deleted: 3,
  created_at: ++n,
  updated_at: n,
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

export const pr = (o: Partial<GithubPr> = {}): GithubPr => ({
  project_id: "p1",
  pr_number: 42,
  branch: "feat/x",
  title: "Feat X",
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
    runner: { os: "linux", arch: "x86_64", harnesses: ["claude_code", "codex"], git_version: "2.47", gui: false },
    providers: [],
  },
  provider_instance: null,
  status: "online",
  last_seen_at: Date.now(),
  ...o,
});

export const event = (block_id: string, seq: number, payload: SessionPayload): SessionEvent => ({
  id: `e-${block_id}-${seq}`,
  block_id,
  seq,
  event_type: payload.type,
  payload,
  created_at: 1000 + seq,
});

type Handler = (body: unknown, url: URL) => unknown | Response;

/** Install a fetch mock keyed by `"METHOD /path"` (path without `/api/v1` and query). */
export function mockFetch(routes: Record<string, Handler>) {
  const fn = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
    const url = new URL(String(input), "http://hub.test");
    const key = `${init?.method ?? "GET"} ${url.pathname.replace(/^\/api\/v1/, "")}`;
    const h = routes[key];
    if (!h) return new Response(JSON.stringify({ code: "not_found", message: `no mock for ${key}` }), { status: 404 });
    const out = h(init?.body ? JSON.parse(String(init.body)) : undefined, url);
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
  return call[1]?.body ? JSON.parse(String(call[1].body)) : undefined;
}

/** Choose an option in a `Picker` (button + listbox) by its label. */
export async function pick(label: string, option: string | RegExp) {
  await userEvent.click(screen.getByRole("button", { name: new RegExp(`^${label}: `) }));
  await userEvent.click(within(screen.getByRole("listbox", { name: label })).getByRole("option", { name: option }));
}
