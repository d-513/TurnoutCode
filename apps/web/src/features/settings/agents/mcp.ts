// MCP server definitions as people find them in docs (JSON for Claude, Cursor, VS Code, Antigravity,
// opencode or Zed, Codex TOML, `claude mcp add …` lines, a bare command or URL), turned into the one
// shape Turnout stores: `{command, args, env}` or `{type, url, headers}`, as in
// crates/protocol/src/agent_setup.rs::canonical_mcp. `${NAME}` in a value is filled in from the
// variables when a chat starts. Pure, no React.

/** Not editable here, but kept when a server is. */
type Extra = { cwd?: string; disabled?: boolean };
export type McpConfig =
  | ({ command: string; args: string[]; env: Record<string, string> } & Extra)
  | ({ type: "http" | "sse"; url: string; headers: Record<string, string> } & Extra);

export type McpServer = {
  name: string;
  config: McpConfig;
  /** Settings in the source that Turnout has no use for. */
  ignored: string[];
};

export type ParsedMcp = { servers: McpServer[]; error: string | null };

/** `paths` entry for one server instead of a file when copying from a node. */
export const MCP_PREFIX = "mcp:";

/** What the Hub puts in place of a secret. Must never be sent back as a value. */
export const MASK = "•••";
export const isMasked = (v: string) => v.includes(MASK);

/** Values docs leave for the reader: `YOUR_API_KEY`, `<token>`, `${input:key}`, `xxxx`, `...`. Not `${NAME}`. */
export function isPlaceholder(value: string): boolean {
  const v = value.replace(/\$\{[A-Za-z_]\w*(?::-[^}]*)?\}/g, "");
  return (
    isMasked(v) ||
    /<[^<>]+>|\$\{(?:input|prompt):[^}]+\}|\b(?:your|insert|replace)[-_ ][\w -]*|\b(?:changeme|todo)\b|x{4,}|\.{3}$|…/i.test(v)
  );
}

type Dict = Record<string, unknown>;
const isDict = (v: unknown): v is Dict => !!v && typeof v === "object" && !Array.isArray(v);
/** opencode writes `{env:NAME}`, Cursor `${env:NAME}`. */
const refs = (s: string) => s.replace(/\$?\{env:(\w+)\}/g, "${$1}");
const text = (v: unknown): string => (typeof v === "string" ? refs(v) : v == null ? "" : typeof v === "object" ? JSON.stringify(v) : String(v));
const dict = (v: unknown): Record<string, string> => (isDict(v) ? Object.fromEntries(Object.entries(v).map(([k, x]) => [k, text(x)])) : {});

/** Any agent's definition of one server, or `null` when it has neither a command nor a URL. */
export function normalizeServer(v: unknown): Omit<McpServer, "name"> | null {
  if (!isDict(v)) return null;
  const { command, args, env, environment, url, serverUrl, httpUrl, headers, http_headers, env_http_headers, bearer_token_env_var, type, transport, cwd, enabled, disabled, ...rest } = v;
  const harmless = ["name", "description", "source"];
  const ignored = Object.keys(rest).filter((k) => !harmless.includes(k));
  const extra: Extra = { ...(cwd ? { cwd: text(cwd) } : {}), ...(disabled === true || enabled === false ? { disabled: true } : {}) };
  const address = text(url) || text(serverUrl) || text(httpUrl);
  if (address) {
    const kind = `${text(type)} ${text(transport)}`.toLowerCase();
    const sse = kind.includes("sse") || (!kind.trim() && /\/sse\/?$/.test(address));
    const h = { ...dict(headers), ...dict(http_headers) };
    // Codex names variables here instead of giving values.
    for (const [k, name] of Object.entries(dict(env_http_headers))) h[k] = `\${${name}}`;
    if (bearer_token_env_var) h.Authorization = `Bearer \${${text(bearer_token_env_var)}}`;
    return { config: { type: sse ? "sse" : "http", url: address, headers: h, ...extra }, ignored };
  }
  const line = Array.isArray(command) ? command.map(text) : command ? (Array.isArray(args) ? [text(command)] : splitCommand(text(command))) : [];
  if (!line[0]) return null;
  return {
    config: { command: line[0], args: [...line.slice(1), ...(Array.isArray(args) ? args.map(text) : [])], env: { ...dict(env), ...dict(environment) }, ...extra },
    ignored,
  };
}

// --- shell-ish words ----------------------------------------------------------------------

/** Split a command line the way a shell would (quotes and backslashes, no expansion). */
export function splitCommand(line: string): string[] {
  const out: string[] = [];
  let word = "";
  let inWord = false;
  let quote = "";
  for (let i = 0; i < line.length; i++) {
    const c = line[i];
    if (quote) {
      if (c === quote) quote = "";
      else if (c === "\\" && quote === '"' && /["\\$`]/.test(line[i + 1] ?? "")) word += line[++i];
      else word += c;
    } else if (c === '"' || c === "'") {
      quote = c;
      inWord = true;
    } else if (c === "\\" && i + 1 < line.length) {
      word += line[++i];
      inWord = true;
    } else if (/\s/.test(c)) {
      if (inWord) out.push(word);
      word = "";
      inWord = false;
    } else {
      word += c;
      inWord = true;
    }
  }
  if (inWord) out.push(word);
  return out;
}

/** The inverse of `splitCommand`, for showing and editing. */
export const joinCommand = (words: string[]): string =>
  words.map((w) => (w && !/[\s"'\\]/.test(w) ? w : /'/.test(w) ? `"${w.replace(/["\\$`]/g, "\\$&")}"` : `'${w}'`)).join(" ");

/** `npx -y @acme/mcp-server-linear@latest` → `linear`; `https://mcp.linear.app/mcp` → `linear`. */
export function suggestName(config: McpConfig): string {
  if ("url" in config) {
    try {
      const parts = new URL(config.url).hostname.split(".").filter((p) => !["www", "mcp", "api"].includes(p));
      return /^[\d]+$/.test(parts[0] ?? "") ? "server" : (parts.length > 2 ? parts[parts.length - 2] : parts[0]) || "server";
    } catch {
      return "server";
    }
  }
  const runner = /(?:^|\/)(?:npx|bunx|uvx|pnpm|npm|docker|node|python3?|uv|deno)$/.test(config.command);
  const pick = runner ? config.args.find((a) => !a.startsWith("-") && !["run", "dlx", "exec", "tool"].includes(a)) : config.command;
  const base = (pick ?? config.command).replace(/(.)@[^/@]*$/, "$1").replace(/\/+$/, "");
  const [scope, last = scope] = base.startsWith("@") ? base.slice(1).split("/") : [base.split("/").pop() ?? ""];
  const strip = (s: string) => s.replace(/\.\w+$/, "").replace(/^(?:mcp-server|server|mcp)-|-(?:mcp-server|mcp|server)$/g, "");
  const name = strip(last);
  return (["mcp", "mcp-server", "server", ""].includes(name) ? strip(scope) : name) || "server";
}

// --- JSON ---------------------------------------------------------------------------------

/** Docs are full of comments and trailing commas. */
function relaxedJson(src: string): unknown {
  const clean = src
    .replace(/("(?:\\.|[^"\\])*")|\/\/[^\n]*|\/\*[\s\S]*?\*\//g, (_, s: string | undefined) => s ?? "")
    .replace(/("(?:\\.|[^"\\])*")|,(\s*[}\]])/g, (_, s: string | undefined, end: string) => s ?? end);
  try {
    return JSON.parse(clean);
  } catch (e) {
    // A fragment copied out of a larger object: `"linear": { … }`.
    if (/^\s*"/.test(clean)) return JSON.parse(`{${clean.trim().replace(/,$/, "")}}`);
    throw e;
  }
}

const CONTAINERS = ["mcpServers", "servers", "mcp_servers", "context_servers", "mcp"];

function fromObject(v: unknown): ParsedMcp {
  if (!isDict(v)) return { servers: [], error: "Expected an object with servers in it." };
  const single = normalizeServer(v);
  if (single) return { servers: [{ name: text(v.name) || suggestName(single.config), ...single }], error: null };
  const key = CONTAINERS.find((k) => isDict(v[k]));
  if (key) return fromObject(v[key]);
  const servers: McpServer[] = [];
  const bad: string[] = [];
  for (const [name, def] of Object.entries(v)) {
    const s = normalizeServer(def);
    if (s) servers.push({ name, ...s });
    else if (isDict(def)) bad.push(name);
  }
  if (bad.length) return { servers, error: `${bad.join(", ")}: no command or URL found.` };
  return { servers, error: servers.length ? null : "No MCP server found in there." };
}

// --- TOML (the part of it agent configs use) ------------------------------------------------

class Toml {
  private i = 0;
  constructor(private s: string) {}

  parse(): Dict {
    const root: Dict = {};
    let at = root;
    for (;;) {
      this.skip(true);
      if (this.i >= this.s.length) return root;
      if (this.s[this.i] === "[") {
        if (this.s[this.i + 1] === "[") this.fail("lists of tables aren't supported here");
        this.i++;
        at = this.table(root, this.key("]"));
      } else {
        const path = this.key("=");
        const last = path.pop()!;
        this.table(at, path)[last] = this.value();
      }
      this.skip(false);
      if (this.i < this.s.length && this.s[this.i] !== "\n") this.fail("unexpected text");
    }
  }
  private fail(why: string): never {
    throw new Error(`Line ${this.s.slice(0, this.i).split("\n").length}: ${why}`);
  }
  private skip(newlines: boolean) {
    for (; this.i < this.s.length; this.i++) {
      const c = this.s[this.i];
      if (c === "#") while (this.i + 1 < this.s.length && this.s[this.i + 1] !== "\n") this.i++;
      else if (!(c === " " || c === "\t" || c === "\r" || (newlines && c === "\n"))) return;
    }
  }
  private table(from: Dict, path: string[]): Dict {
    return path.reduce((d, k) => {
      if (k === "__proto__") this.fail("invalid name");
      if (!isDict(d[k])) d[k] = {};
      return d[k] as Dict;
    }, from);
  }
  private key(end: string): string[] {
    const out: string[] = [];
    for (;;) {
      this.skip(false);
      const c = this.s[this.i];
      if (c === '"' || c === "'") out.push(this.string());
      else {
        const m = /^[\w-]+/.exec(this.s.slice(this.i));
        if (!m) this.fail("expected a name");
        out.push(m[0]);
        this.i += m[0].length;
      }
      this.skip(false);
      const next = this.s[this.i++];
      if (next === end) return out;
      if (next !== ".") this.fail(`expected "${end}"`);
    }
  }
  private string(): string {
    const q = this.s[this.i];
    const end = this.s.startsWith(q.repeat(3), this.i) ? q.repeat(3) : q;
    let j = this.i + end.length;
    while (j < this.s.length && !this.s.startsWith(end, j)) {
      if (end.length === 1 && this.s[j] === "\n") break;
      j += q === '"' && this.s[j] === "\\" ? 2 : 1;
    }
    if (!this.s.startsWith(end, j) || j >= this.s.length) this.fail("a quote is never closed");
    const raw = this.s.slice(this.i + end.length, j);
    this.i = j + end.length;
    if (q === "'") return raw;
    const esc: Record<string, string> = { n: "\n", t: "\t", r: "\r", b: "\b", f: "\f" };
    return raw.replace(/\\(?:u([\da-fA-F]{4})|([\s\S]))/g, (_, u: string | undefined, c: string) => (u ? String.fromCharCode(parseInt(u, 16)) : (esc[c] ?? c)));
  }
  private value(): unknown {
    this.skip(false);
    const c = this.s[this.i];
    if (c === '"' || c === "'") return this.string();
    if (c === "[") {
      const out: unknown[] = [];
      this.i++;
      for (;;) {
        this.skip(true);
        if (this.s[this.i] === "]") return this.i++, out;
        out.push(this.value());
        this.skip(true);
        if (this.s[this.i] === ",") this.i++;
        else if (this.s[this.i] !== "]") this.fail('expected "," or "]"');
      }
    }
    if (c === "{") {
      const out: Dict = {};
      this.i++;
      for (;;) {
        this.skip(true);
        if (this.s[this.i] === "}") return this.i++, out;
        const path = this.key("=");
        const last = path.pop()!;
        this.table(out, path)[last] = this.value();
        this.skip(true);
        if (this.s[this.i] === ",") this.i++;
        else if (this.s[this.i] !== "}") this.fail('expected "," or "}"');
      }
    }
    const m = /^[^\s,\]}#]+/.exec(this.s.slice(this.i));
    if (!m) this.fail("expected a value");
    this.i += m[0].length;
    if (m[0] === "true" || m[0] === "false") return m[0] === "true";
    const n = Number(m[0].replace(/_/g, ""));
    if (Number.isNaN(n)) this.fail(`${m[0]} should be in quotes`);
    return n;
  }
}

// --- command lines ------------------------------------------------------------------------

const ADD = /^(?:[\w./-]*\/)?(claude|codex|agy|code|cursor)\s+mcp\s+(add(?:-json)?)\s+/;

function fromCommand(line: string): McpServer | string {
  const m = ADD.exec(line);
  if (!m) return "Not a command Turnout knows.";
  const words = splitCommand(line.slice(m[0].length));
  if (m[2] === "add-json") {
    const pos = words.filter((w, i) => !w.startsWith("-") && !/^(?:-s|--scope)$/.test(words[i - 1] ?? ""));
    try {
      const s = normalizeServer(JSON.parse(pos[1] ?? ""));
      return s ? { name: pos[0], ...s } : `${pos[0]}: no command or URL found.`;
    } catch {
      return `${pos[0] ?? "The server"}: the JSON isn't valid.`;
    }
  }
  const env: Record<string, string> = {};
  const headers: Record<string, string> = {};
  const pos: string[] = [];
  let transport = "";
  let url = "";
  let bearer = "";
  for (let i = 0; i < words.length; i++) {
    const w = words[i];
    if (w === "--") {
      pos.push(...words.slice(i + 1));
      break;
    }
    // Once the command has started, everything belongs to it, apart from the options Claude allows after it.
    const known = /^(?:-t|--transport|-s|--scope|-e|--env|-H|--header|--url|--bearer-token-env-var)(?:=|$)/.test(w);
    if (pos.length >= 2 && !/^https?:/.test(pos[1]) && !known) {
      pos.push(w);
      continue;
    }
    if (!w.startsWith("-")) {
      pos.push(w);
      continue;
    }
    const eq = w.startsWith("--") ? w.indexOf("=") : -1;
    const flag = eq > 0 ? w.slice(0, eq) : w;
    const value = () => (eq > 0 ? w.slice(eq + 1) : (words[++i] ?? ""));
    const pair = (into: Record<string, string>, sep: string, v: string) => {
      const at = v.indexOf(sep);
      if (at > 0) into[v.slice(0, at).trim()] = v.slice(at + 1).trim();
    };
    if (flag === "-t" || flag === "--transport") transport = value();
    else if (flag === "-s" || flag === "--scope") value();
    else if (flag === "-e" || flag === "--env") {
      pair(env, "=", value());
      // `-e A=1 B=2`: Claude takes several after one flag.
      while (/^[A-Za-z_]\w*=/.test(words[i + 1] ?? "")) pair(env, "=", words[++i]);
    } else if (flag === "-H" || flag === "--header") pair(headers, ":", value());
    else if (flag === "--url") url = value();
    else if (flag === "--bearer-token-env-var") bearer = value();
  }
  const [name, target = "", ...args] = pos;
  if (!name) return "The server's name is missing.";
  const address = url || (/^https?:\/\//.test(target) ? target : "");
  const s = normalizeServer(
    address ? { url: address, type: transport, headers, bearer_token_env_var: bearer || undefined } : { command: target, args, env },
  );
  return s ? { name, ...s } : `${name}: the command or URL is missing.`;
}

// --- entry point --------------------------------------------------------------------------

/** Work out what was pasted. An empty paste is no servers and no error. */
export function parseMcp(src: string): ParsedMcp {
  // Out of a Markdown code block or a terminal.
  const s = src.replace(/^\s*```[^\n]*\n|\n?\s*```\s*$/g, "").replace(/\r/g, "").trim();
  if (!s) return { servers: [], error: null };
  const lines = s
    .replace(/\\\n\s*/g, " ")
    .split("\n")
    .map((l) => l.replace(/^\s*(?:[$>]|❯)\s+/, "").trim())
    .filter((l) => l && !l.startsWith("#"));
  if (lines.some((l) => ADD.test(l))) {
    // Multi-line JSON inside quotes stays one command.
    const commands = lines.filter((l) => ADD.test(l)).length === 1 ? [lines.slice(lines.findIndex((l) => ADD.test(l))).join(" ")] : lines.filter((l) => ADD.test(l));
    const servers: McpServer[] = [];
    const errors: string[] = [];
    for (const r of commands.map(fromCommand)) typeof r === "string" ? errors.push(r) : servers.push(r);
    return { servers, error: errors.join(" ") || null };
  }
  if (/^[{"]|^\/[/*]/.test(s)) {
    try {
      return fromObject(relaxedJson(s));
    } catch {
      return { servers: [], error: "This JSON isn't complete or has a mistake in it." };
    }
  }
  if (/^\s*\[|^\s*[\w."-]+\s*=/m.test(s) && !/^\S+\s+-/.test(lines[0] ?? "")) {
    try {
      return fromObject(new Toml(s).parse());
    } catch (e) {
      return { servers: [], error: e instanceof Error ? `${e.message}.` : "This TOML has a mistake in it." };
    }
  }
  if (lines.length === 1 && (/^https?:\/\/\S+$/.test(lines[0]) || /^(?:\S*\/)?(?:npx|bunx|uvx|uv|docker|node|deno|python3?|pnpm)\s/.test(lines[0]))) {
    const config = normalizeServer(/^https?:/.test(lines[0]) ? { url: lines[0] } : { command: lines[0] });
    if (config) return { servers: [{ name: suggestName(config.config), ...config }], error: null };
  }
  return { servers: [], error: "Turnout can't tell what this is. Paste JSON, TOML or a “claude mcp add” command." };
}

/** Every env, header, argument or URL value that still needs a real one. */
export function missingValues(c: McpConfig): { where: "env" | "headers"; key: string }[] {
  const where = "url" in c ? "headers" : "env";
  return Object.entries("url" in c ? c.headers : c.env)
    .filter(([, v]) => !v || isPlaceholder(v))
    .map(([key]) => ({ where, key }));
}

/** Where a server runs, in the words used on screen. */
export const transportLabel = (c: McpConfig) => ("url" in c ? (c.type === "sse" ? "SSE" : "HTTP") : "Local");
export const addressOf = (c: McpConfig) => ("url" in c ? c.url : joinCommand([c.command, ...c.args]));
