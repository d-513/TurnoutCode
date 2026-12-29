// What the search over all of Settings knows about: one entry per setting, with the words a person might use for it.
// The text is written by hand, so `SettingsView.test.tsx` checks that every entry's anchor (`data-setting`) exists on
// the page it points to.
import type { HarnessKind } from "../../bindings";
import { harnessLabel } from "../../lib/format";
import type { SettingsTab } from "../../lib/router";
import { AGENTS } from "./agents/catalog";

export type SettingEntry = {
  id: string;
  tab: SettingsTab;
  /** Section it belongs to, shown next to the result. */
  section: string;
  label: string;
  /** What it does, and other words for it. */
  text: string;
  /** The `data-setting` to jump to; default `id`. */
  at?: string;
  /** An agent's own page (`#/settings/agents/<agent>`). */
  agent?: HarnessKind;
  /** Only the desktop app shows it. */
  desktop?: boolean;
  /** Only administrators see it. */
  admin?: boolean;
};

export const TAB_LABEL: Record<SettingsTab, string> = {
  agents: "Agents",
  credentials: "Credentials",
  voice: "Voice",
  local: "This computer",
  hub: "Hub",
  account: "Account",
  users: "Users",
};
export const TABS: SettingsTab[] = ["agents", "credentials", "voice", "local", "hub", "account", "users"];

const agentEntries: SettingEntry[] = AGENTS.map((h) => ({
  id: `agents.${h}`,
  tab: "agents",
  section: "Agents",
  label: harnessLabel(h),
  text: "agent setup sign in login files mcp variables instructions",
  agent: h,
}));

export const SETTINGS: SettingEntry[] = [
  { id: "agents.shared", tab: "agents", section: "Agents", label: "All agents (Shared)", text: "shared instructions mcp servers files skills variables applied to every agent" },
  ...agentEntries,
  { id: "agents.instructions", tab: "agents", section: "Agents", label: "Instructions", text: "rules every chat of an agent starts with CLAUDE.md AGENTS.md global prompt" },
  { id: "agents.mcp", tab: "agents", section: "Agents", label: "MCP servers", text: "tools model context protocol servers an agent can use" },
  { id: "agents.files", tab: "agents", section: "Agents", label: "Agent files", text: "dotfiles config settings.json written into the agent's home folder" },
  { id: "agents.variables", tab: "agents", section: "Agents", label: "Agent variables", text: "environment env API key token an agent gets in every chat" },
  { id: "agents.signin", tab: "agents", section: "Agents", label: "Agent sign-in", text: "login account subscription authenticate an agent" },

  { id: "credentials.list", tab: "credentials", section: "Credentials", label: "Credentials", text: "logins tokens for tools agents run: GitHub gh Cloudflare wrangler Google gcloud npm deploy key ssh use my login" },
  { id: "credentials.policy", tab: "credentials", section: "Credentials", label: "Ask before an agent gets a credential", text: "give it ask me policy allow sandboxes computers projects", at: "credentials.list" },

  { id: "voice.provider", tab: "voice", section: "Cloud transcription", label: "Transcription provider", text: "voice speech to text OpenAI xAI OpenRouter cloud dictation microphone", at: "voice.hub" },
  { id: "voice.key", tab: "voice", section: "Cloud transcription", label: "Transcription API key", text: "voice secret token provider", at: "voice.hub" },
  { id: "voice.model", tab: "voice", section: "Cloud transcription", label: "Transcription model", text: "voice whisper provider model", at: "voice.hub" },
  { id: "voice.language", tab: "voice", section: "Cloud transcription", label: "Dictation language", text: "voice speech recognition en de pt-br", at: "voice.hub" },
  { id: "voice.dictation", tab: "voice", section: "This device", label: "Dictation on this device", text: "microphone voice cloud local model browser speech", at: "voice.device" },
  { id: "voice.live", tab: "voice", section: "This device", label: "Insert while I talk", text: "live dictation pause text goes into the message", at: "voice.device" },
  { id: "voice.local", tab: "voice", section: "This device", label: "Local speech model", text: "whisper download offline transcription nothing leaves this device", at: "voice.device" },

  { id: "local.node", tab: "local", section: "Node on this computer", label: "Node status", text: "turnoutd daemon process socket pid build running connected background service join systemd launchd", desktop: true },
  { id: "local.app", tab: "local", section: "This app", label: "Run the node", text: "which node this app uses turnoutd in app external off viewer background service join", desktop: true },
  { id: "local.tray", tab: "local", section: "This app", label: "Keep running in the tray", text: "close window quit hidden", at: "local.app", desktop: true },
  { id: "local.autostart", tab: "local", section: "This app", label: "Start at login", text: "startup autostart boot open automatically tray hidden", at: "local.app", desktop: true },
  { id: "local.roles", tab: "local", section: "What this computer does", label: "Run chats, run sandboxes", text: "runner built-in sandboxes microVM kvm krun kata podman docker oci containers tart macos role", desktop: true },
  { id: "local.ports", tab: "local", section: "Ports", label: "A network per chat", text: "isolate network namespace bubblewrap pasta port block", desktop: true },
  { id: "local.folders", tab: "local", section: "Folders", label: "Projects folder and worktrees folder", text: "code root checkouts clone branch worktree directory path move change location", desktop: true },
  { id: "local.name", tab: "local", section: "Name and Hub", label: "Node name", text: "this computer's name shown on the Nodes page", at: "local.identity", desktop: true },
  { id: "local.hub_url", tab: "local", section: "Name and Hub", label: "Hub URL", text: "address server discovery enroll join", at: "local.identity", desktop: true },
  { id: "local.sync_delay", tab: "local", section: "Name and Hub", label: "Sync delay", text: "debounce milliseconds uncommitted work copied to the Hub", at: "local.identity", desktop: true },
  { id: "local.browser", tab: "local", section: "Browser for agents", label: "Browser for agents", text: "chrome chromium headless shell path browser tools", desktop: true },
  { id: "local.desktop", tab: "local", section: "Virtual screen for agents", label: "Virtual screen for agents", text: "sway wayvnc tart macos vm virtual screen desktop gui tools", desktop: true },
  { id: "local.toml", tab: "local", section: "Daemon config (node.toml)", label: "Daemon config (node.toml)", text: "node.toml raw config file oci oci_microvm_runtime krun kata tart lsp harness env overrides allow_ui_config_edit", desktop: true },

  { id: "hub.git_hosts", tab: "hub", section: "Git hosts", label: "Git hosts", text: "GitHub GitLab Gitea Forgejo Codeberg token login account pull requests merge requests CI accounts" },
  { id: "hub.ssh_key", tab: "hub", section: "SSH key for Git", label: "SSH key for Git", text: "private key public key deploy key push fetch origin git@" },
  { id: "hub.helper_agent.harness", tab: "hub", section: "Agent for small jobs", label: "Agent for small jobs", text: "commit message chat title name chats rename small jobs helper one-shot which agent writes" },
  { id: "hub.helper_agent.model", tab: "hub", section: "Agent for small jobs", label: "Model for small jobs", text: "commit message chat title quickest model haiku mini flash" },
  { id: "hub.helper_agent.effort", tab: "hub", section: "Agent for small jobs", label: "Effort for small jobs", text: "commit message chat title effort thinking reasoning level low medium high" },
  { id: "hub.limits.max_depth", tab: "hub", section: "Subagent limits", label: "Depth of chats started by chats", text: "subagents levels limit runaway loop stop cost" },
  { id: "hub.limits.max_running_per_chat", tab: "hub", section: "Subagent limits", label: "Subagents running at once per chat", text: "subagents limit parallel runaway loop stop cost" },
  { id: "hub.limits.max_per_family", tab: "hub", section: "Subagent limits", label: "Chats in total", text: "chats per family subagents limit total runaway loop stop cost" },
  { id: "hub.limits.max_agent_turns", tab: "hub", section: "Subagent limits", label: "Turns before it asks you", text: "subagents limit continue pause runaway loop stop cost" },
  { id: "hub.sync", tab: "hub", section: "Sync", label: "Sync", text: "automatic manual when I press sync nodes folders Hub uncommitted" },
  { id: "hub.guest_url", tab: "hub", section: "Sandboxes", label: "Hub URL for sandboxes", text: "sandbox guest url address incus docker podman vm container connect turnoutd" },
  { id: "hub.sandbox_idle_stop", tab: "hub", section: "Sandboxes", label: "Stop idle sandboxes", text: "auto stop idle timeout sleep memory vm container minutes" },
  { id: "hub.sandbox_default_oci_image", tab: "hub", section: "Sandbox defaults", label: "Default OCI image", text: "sandbox default image docker podman container microvm krun kata fedora registry" },
  { id: "hub.sandbox_default_incus_vm_image", tab: "hub", section: "Sandbox defaults", label: "Default Incus VM image", text: "sandbox default image incus virtual machine fedora cloud" },
  { id: "hub.sandbox_default_incus_container_image", tab: "hub", section: "Sandbox defaults", label: "Default Incus container image", text: "sandbox default image incus container fedora cloud oci" },
  { id: "hub.sandbox_default_incus_cloud_init", tab: "hub", section: "Sandbox defaults", label: "Default Incus cloud-init", text: "sandbox default incus cloud-init user-data yaml bootstrap packages" },
  { id: "hub.sandbox_default_tart_image", tab: "hub", section: "Sandbox defaults", label: "Default Tart image", text: "sandbox default image tart macos vm apple silicon sequoia" },
  { id: "hub.preview_domain", tab: "hub", section: "Previews, branches and origin", label: "Preview domain", text: "web preview host name subdomain branch project localhost" },
  { id: "hub.default_branch", tab: "hub", section: "Previews, branches and origin", label: "Default branch", text: "main master new projects" },
  { id: "hub.poll", tab: "hub", section: "Previews, branches and origin", label: "Origin poll interval", text: "polling how often origins pull requests CI are checked seconds fetch" },
  { id: "hub.status", tab: "hub", section: "This Hub", label: "Version, data folder and endpoint ID", text: "about hub build iroh node id copy" },
  { id: "hub.sign_out", tab: "hub", section: "Sign out", label: "Sign out", text: "log out logout token session this device" },

  { id: "account.profile", tab: "account", section: "Account", label: "Profile and sign-in methods", text: "account user username email role oidc sso" },
  { id: "account.git_identity", tab: "account", section: "Sandbox identity & dotfiles", label: "Sandbox Git name and email", text: "git author user.name user.email identity sandbox vm container auto populate" },
  { id: "account.dotfiles_repo", tab: "account", section: "Sandbox identity & dotfiles", label: "Sandbox dotfiles repo", text: "dotfiles repository git url install.sh bootstrap.sh setup.sh sandbox shell config" },
  { id: "account.password", tab: "account", section: "Account", label: "Change password", text: "password update credentials login security" },
  { id: "account.tokens", tab: "account", section: "Account", label: "Personal API tokens", text: "api token bearer cli turnoutd join automation revoke key" },
  { id: "account.mcp", tab: "account", section: "Account", label: "MCP server & connected apps", text: "mcp oauth endpoint url claude cursor codex antigravity external agents connected apps revoke" },
  { id: "account.sign_out", tab: "account", section: "Account", label: "Sign out on this device", text: "log out logout session sign out" },

  { id: "users.list", tab: "users", section: "Users", label: "Manage users", text: "users accounts admin create delete disable reset password roles", admin: true },
];

const words = (s: string) => s.toLowerCase().split(/[^\p{L}\p{N}]+/u).filter(Boolean);

/**
 * The entries every word of `query` is in (as the start of a word, else anywhere in the text), best first: a word in the
 * label beats one in the section, which beats one in the rest; then the shorter label. Desktop-only entries go last in a
 * browser (`desktop: false`). Nothing for an empty query.
 */
export function searchSettings(
  query: string,
  entries: SettingEntry[] = SETTINGS,
  { desktop = true, admin = true }: { desktop?: boolean; admin?: boolean } = {},
): SettingEntry[] {
  const wanted = words(query);
  if (!wanted.length) return [];
  const ranked: { e: SettingEntry; rank: number; at: number }[] = [];
  entries.forEach((e, at) => {
    if (e.admin && !admin) return;
    const label = words(e.label);
    const section = words(e.section);
    const text = e.text.toLowerCase();
    let rank = 0;
    for (const w of wanted) {
      if (label.some((l) => l.startsWith(w))) rank += 0;
      else if (e.label.toLowerCase().includes(w)) rank += 1;
      else if (section.some((s) => s.startsWith(w))) rank += 2;
      else if (words(text).some((t) => t.startsWith(w))) rank += 3;
      else if (text.includes(w)) rank += 4;
      else return;
    }
    ranked.push({ e, rank, at });
  });
  return ranked
    .sort((a, b) => Number(!!a.e.desktop && !desktop) - Number(!!b.e.desktop && !desktop) || a.rank - b.rank || a.e.label.length - b.e.label.length || a.at - b.at)
    .map((r) => r.e);
}
