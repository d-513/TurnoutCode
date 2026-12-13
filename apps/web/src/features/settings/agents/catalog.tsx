// What Turnout knows about each agent: how to sign in, how to install it, what its files are.
import type { ReactNode } from "react";
import type { AgentEntryKind, HarnessKind } from "../../../bindings";
import type { CodeLanguage } from "../../../components/form";

export const Cmd = ({ children }: { children: string }) => (
  <code className="rounded-[4px] bg-white/[0.06] px-1 py-px font-mono text-[0.92em] whitespace-nowrap text-fg">{children}</code>
);

export type Login = { env: string; label: string; help: ReactNode };

export const LOGINS: Partial<Record<HarnessKind, Login[]>> = {
  claude_code: [
    {
      env: "CLAUDE_CODE_OAUTH_TOKEN",
      label: "Claude subscription",
      help: (
        <>
          Run <Cmd>claude setup-token</Cmd> in a terminal and paste the token it prints.
        </>
      ),
    },
    { env: "ANTHROPIC_API_KEY", label: "Anthropic API key", help: "Billed per use. Takes precedence over the subscription." },
  ],
  codex: [{ env: "OPENAI_API_KEY", label: "OpenAI API key", help: "Billed per use. For a ChatGPT plan, copy the login from a computer where Codex is signed in." }],
  antigravity: [{ env: "GEMINI_API_KEY", label: "Gemini API key", help: "From Google AI Studio. For a Google account, run agy on a computer and sign in there." }],
  gemini: [{ env: "GEMINI_API_KEY", label: "Gemini API key", help: "From Google AI Studio." }],
};

export const INSTALL: Partial<Record<HarnessKind, string>> = {
  claude_code: "npm install -g @anthropic-ai/claude-code",
  codex: "npm install -g @openai/codex",
  gemini: "npm install -g @google/gemini-cli",
};

export const MAIN_AGENTS: HarnessKind[] = ["claude_code", "codex", "antigravity", "gemini"];
export const LOCAL_AGENTS: HarnessKind[] = ["ollama", "llama_cpp", "lm_studio"];
export const AGENTS: HarnessKind[] = [...MAIN_AGENTS, ...LOCAL_AGENTS];

export const KIND_NAME: Record<AgentEntryKind, string> = {
  login: "Sign-in",
  variable: "Variable",
  file: "File",
  mcp_server: "MCP server",
  instructions: "Instructions",
};

/** Copied login files are shown under Sign-in, not between the settings. */
export const isLoginFile = (path: string) => /(?:^|\/)(?:\.credentials|auth|oauth_creds|[\w-]*oauth-token)(?:\.json)?$/.test(path);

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
  if (kind === "file" || (kind === "login" && name.includes("/"))) return `~/${name}`;
  if (kind === "login") {
    for (const l of Object.values(LOGINS).flat()) if (l?.env === name) return l.label;
  }
  return name;
}
