// What Turnout knows about each agent: how to install it, what its files are. Logins: Settings → Credentials.
import type { AgentEntryKind, HarnessKind } from "../../../bindings";
import type { CodeLanguage } from "../../../components/form";

export const Cmd = ({ children }: { children: string }) => (
  <code className="rounded-[4px] bg-fg/[0.06] px-1 py-px font-mono text-[0.92em] whitespace-nowrap text-fg">{children}</code>
);

export const INSTALL: Partial<Record<HarnessKind, string>> = {
  claude_code: "npm install -g @anthropic-ai/claude-code",
  codex: "npm install -g @openai/codex",
  gemini: "npm install -g @google/gemini-cli",
};

export const MAIN_AGENTS: HarnessKind[] = ["claude_code", "codex", "antigravity", "gemini"];
export const LOCAL_AGENTS: HarnessKind[] = ["ollama", "llama_cpp", "lm_studio"];
export const AGENTS: HarnessKind[] = [...MAIN_AGENTS, ...LOCAL_AGENTS];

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
  if (/^(?:CLAUDE|AGENTS|GEMINI)\.md$/.test(name)) return "Instructions";
  if (/^(?:settings|config|opencode)\.(?:json|jsonc|toml)$/.test(name)) return "Settings";
  return null;
}

export const fileLanguage = (path: string): CodeLanguage => (path.endsWith(".json") ? "json" : path.endsWith(".toml") ? "toml" : "text");

export function entryTitle(kind: AgentEntryKind, name: string): string {
  if (kind === "instructions") return "Instructions";
  if (kind === "file") return `~/${name}`;
  return name;
}
