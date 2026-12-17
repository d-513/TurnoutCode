// What Turnout knows about each agent: how to install it, what its files are. Logins: Settings → Credentials.
import type { AgentEntryKind, HarnessKind } from "../../../bindings";
import type { CodeLanguage } from "../../../components/form";

export const Cmd = ({ children }: { children: string }) => (
  <code className="rounded-[4px] bg-fg/[0.06] px-1 py-px font-mono text-[0.92em] whitespace-nowrap text-fg">{children}</code>
);

export const INSTALL: Partial<Record<HarnessKind, string>> = {
  claude_code: "npm install -g @anthropic-ai/claude-code",
  codex: "npm install -g @openai/codex",
  opencode: "npm install -g opencode-ai",
  kimi: "npm install -g @moonshot-ai/kimi-code",
  copilot: "npm install -g @github/copilot",
  grok: "npm install -g @xai-official/grok",
  qwen: "npm install -g @qwen-code/qwen-code",
  cursor: "curl https://cursor.com/install -fsS | bash",
};

export const AGENTS: HarnessKind[] = ["claude_code", "codex", "antigravity", "opencode", "kimi", "copilot", "grok", "qwen", "cursor"];

export const KIND_NAME: Record<AgentEntryKind, string> = {
  variable: "Variable",
  file: "File",
  mcp_server: "MCP server",
  instructions: "Instructions",
};

export function fileLabel(path: string): string | null {
  const name = path.slice(path.lastIndexOf("/") + 1);
  if (/\/agents\/.*\.md$/.test(path)) return "Subagent";
  if (/\/(?:commands|prompts)\/.*\.md$/.test(path)) return "Command";
  if (/^(?:CLAUDE|AGENTS|GEMINI|QWEN)\.md$|^copilot-instructions\.md$/.test(name)) return "Instructions";
  if (/^(?:settings|config|opencode|cli-config)\.(?:json|jsonc|toml)$/.test(name)) return "Settings";
  return null;
}

export const fileLanguage = (path: string): CodeLanguage => (path.endsWith(".json") ? "json" : path.endsWith(".toml") ? "toml" : "text");

export function entryTitle(kind: AgentEntryKind, name: string): string {
  if (kind === "instructions") return "Instructions";
  if (kind === "file") return `~/${name}`;
  return name;
}
