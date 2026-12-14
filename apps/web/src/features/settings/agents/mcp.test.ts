import { describe, expect, it } from "vitest";
import { addressOf, isPlaceholder, joinCommand, missingValues, parseMcp, splitCommand, suggestName } from "./mcp";
import { columns, foldSame, matrix, sideBySide, unifiedPatch } from "./compare";
import { parsePatch } from "../../code/parsePatch";

const one = (s: string) => {
  const r = parseMcp(s);
  expect(r.error).toBeNull();
  expect(r.servers).toHaveLength(1);
  return r.servers[0];
};

describe("parseMcp", () => {
  it("reads Claude / Cursor JSON, with comments, trailing commas and a code fence", () => {
    const s = one('```json\n{\n  // from the docs\n  "mcpServers": {\n    "github": { "command": "npx", "args": ["-y", "gh-mcp",], "env": { "T": "a//b" }, "cwd": "/x" },\n  },\n}\n```');
    expect(s).toEqual({ name: "github", config: { command: "npx", args: ["-y", "gh-mcp"], env: { T: "a//b" }, cwd: "/x" }, ignored: [] });
  });

  it("reads VS Code, opencode, a fragment and a lone definition", () => {
    expect(one('{"inputs":[],"servers":{"s":{"type":"http","url":"https://x.dev/mcp","headers":{"A":"${input:key}"}}}}').config).toEqual({
      type: "http",
      url: "https://x.dev/mcp",
      headers: { A: "${input:key}" },
    });
    expect(one('{"mcp":{"s":{"type":"local","command":["bun","x","srv"],"environment":{"K":"v"},"enabled":true}}}')).toEqual({
      name: "s",
      config: { command: "bun", args: ["x", "srv"], env: { K: "v" } },
      ignored: [],
    });
    expect(one('"linear": { "url": "https://mcp.linear.app/mcp" },').name).toBe("linear");
    expect(one('{ "url": "https://mcp.linear.app/sse" }')).toMatchObject({ name: "linear", config: { type: "sse" } });
  });

  it("reads Codex TOML", () => {
    const r = parseMcp(`model = "gpt-5" # other settings are fine
[mcp_servers.context7]
command = "npx"
args = [
  "-y",
  "@upstash/context7-mcp", # latest
]
startup_timeout_sec = 20

[mcp_servers.context7.env]
KEY = 'a"b'

[mcp_servers."fig ma"]
url = "https://mcp.figma.com/mcp"
bearer_token_env_var = "FIGMA_TOKEN"
http_headers = { "X-Region" = "us-east-1" }
`);
    expect(r.error).toBeNull();
    expect(r.servers).toEqual([
      { name: "context7", config: { command: "npx", args: ["-y", "@upstash/context7-mcp"], env: { KEY: 'a"b' } }, ignored: ["startup_timeout_sec"] },
      { name: "fig ma", config: { type: "http", url: "https://mcp.figma.com/mcp", headers: { "X-Region": "us-east-1", Authorization: "Bearer ${FIGMA_TOKEN}" } }, ignored: [] },
    ]);
    expect(missingValues(r.servers[1].config)).toEqual([]);
    expect(parseMcp('[mcp_servers.x]\ncommand = "npx').error).toMatch(/Line 2/);
  });

  it("reads `mcp add` command lines", () => {
    expect(one('$ claude mcp add --transport http --scope user linear https://mcp.linear.app/mcp \\\n  --header "Authorization: Bearer abc"')).toMatchObject({
      name: "linear",
      config: { type: "http", url: "https://mcp.linear.app/mcp", headers: { Authorization: "Bearer abc" } },
    });
    expect(one("claude mcp add airtable --env KEY=v OTHER=w -- npx -y airtable-mcp-server --env prod").config).toEqual({
      command: "npx",
      args: ["-y", "airtable-mcp-server", "--env", "prod"],
      env: { KEY: "v", OTHER: "w" },
    });
    expect(one("codex mcp add docs --url https://docs.dev/mcp").config).toMatchObject({ url: "https://docs.dev/mcp" });
    expect(one(`claude mcp add-json w '{"type":"stdio","command":"srv","args":["a b"]}'`)).toMatchObject({ name: "w", config: { command: "srv", args: ["a b"] } });
    expect(parseMcp("claude mcp add a -- one\nclaude mcp add b -- two").servers.map((s) => s.name)).toEqual(["a", "b"]);
    expect(parseMcp("claude mcp add a").error).toMatch(/command or URL is missing/);
  });

  it("reads a bare command or URL and says so when it can't tell", () => {
    expect(one("npx -y @modelcontextprotocol/server-postgres postgres://x")).toMatchObject({ name: "postgres" });
    expect(one("https://mcp.sentry.dev/mcp").name).toBe("sentry");
    expect(parseMcp("")).toEqual({ servers: [], error: null });
    expect(parseMcp("hello there").error).toMatch(/can't tell/);
    expect(parseMcp('{"mcpServers": {').error).toMatch(/isn't complete/);
    expect(parseMcp('{"a":{"foo":1}}').error).toMatch(/no command or URL/);
  });
});

describe("helpers", () => {
  it("splits and joins command lines without loss", () => {
    const words = ["npx", "a b", `it's "x"`, "", "C:\\dir", "$HOME"];
    expect(splitCommand(joinCommand(words))).toEqual(words);
  });
  it("names servers after what they are", () => {
    const local = (...args: string[]) => suggestName({ command: "npx", args, env: {} });
    expect(local("-y", "@playwright/mcp@latest")).toBe("playwright");
    expect(local("-y", "mcp-server-fetch")).toBe("fetch");
  });
  it("tells placeholders from values", () => {
    for (const v of ["YOUR_API_KEY", "<token>", "${input:x}", "sk-xxxxxxx", "Bearer •••", "sk-..."]) expect(isPlaceholder(v), v).toBe(true);
    for (const v of ["sk-abc123", "Bearer ${MY_TOKEN}", "my-database", "production", "https://x.dev/a?b=1", "true"]) expect(isPlaceholder(v), v).toBe(false);
    expect(addressOf({ command: "npx", args: ["a b"], env: {} })).toBe("npx 'a b'");
  });
});

describe("compare", () => {
  it("aligns changed lines and folds the rest", () => {
    const base = Array.from({ length: 20 }, (_, i) => `l${i}`);
    const rows = sideBySide(base.join("\n"), [...base.slice(0, 10), "new", ...base.slice(11), "end"].join("\n"));
    expect(rows.filter((r) => !r.same)).toEqual([
      { left: "l10", right: "new", l: 11, r: 11, same: false },
      { left: undefined, right: "end", l: undefined, r: 21, same: false },
    ]);
    expect(foldSame(rows).filter((f) => "hidden" in f)).toEqual([{ hidden: 7 }, { hidden: 3 }]);
    const patch = parsePatch(unifiedPatch(rows));
    expect(patch.filter((r) => r.kind === "add")).toEqual([
      { kind: "add", text: "new", new: 11 },
      { kind: "add", text: "end", new: 21 },
    ]);
  });

  it("puts nodes that agree on everything in one column", () => {
    const n = (id: string, state: "in_sync" | "differs") => ({
      node_id: id,
      node_name: id,
      sandbox: true,
      reachable: true,
      installed: true,
      signed_in: true,
      entries: [{ kind: "file" as const, name: "a", state }],
    });
    const nodes = [n("a", "in_sync"), n("b", "differs"), n("c", "in_sync")];
    expect(columns(nodes, matrix({ harness: "codex", nodes })).map((g) => g.map((x) => x.node_id))).toEqual([["a", "c"], ["b"]]);
  });
});
