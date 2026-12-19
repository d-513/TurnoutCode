// Slash commands in the message bar: the agent's own (`GET /agent-commands`, what it says it can be asked with
// `/name args`) and Turnout's. An agent's command is sent as the text typed, nothing else (the daemon sends nothing
// of Turnout's with it); Turnout's are run here or by the Hub and never reach the agent. Where a name is in both,
// Turnout's wins, except `effort`, which Turnout only offers when the agent has none of its own.
import type { AgentCommand, Effort, HarnessKind } from "../bindings";
import { EFFORTS, HARNESSES } from "./format";
import { STEPS } from "./steps";

export type Command = {
  name: string;
  description: string;
  /** What it takes after the name. */
  hint?: string;
  source: "turnout" | "agent";
};

/** Where the bar is: a chat that exists, or the one that starts a chat. */
export type Where = "chat" | "new";

type Own = Command & { source: "turnout"; where: Where[]; yields?: boolean };

const BOTH: Where[] = ["chat", "new"];

export const TURNOUT_COMMANDS: Own[] = [
  { name: "clear", description: "The agent starts over with your next message. This chat stays as it is", where: ["chat"], source: "turnout" },
  ...STEPS.filter((s) => s.kind !== "fix").map((s): Own => ({ name: s.kind, description: s.hint, where: BOTH, source: "turnout" })),
  { name: "stop", description: "Stop the agent", where: ["chat"], source: "turnout" },
  { name: "agent", description: "Choose the agent for your next message", hint: "<name>", where: BOTH, source: "turnout" },
  { name: "effort", description: "Choose how hard the agent thinks", hint: "<level>", where: BOTH, source: "turnout", yields: true },
];

/** What the picker offers: Turnout's, then the agent's that don't share a name with one of them. */
export function commandList(where: Where, agent: AgentCommand[]): Command[] {
  const theirs = new Set(agent.map((c) => c.name));
  const ours = TURNOUT_COMMANDS.filter((c) => c.where.includes(where) && !(c.yields && theirs.has(c.name))).map(({ name, description, hint, source }) => ({ name, description, hint, source }));
  const taken = new Set(ours.map((c) => c.name));
  const rest = agent.filter((c) => !taken.has(c.name)).map((c): Command => ({ name: c.name, description: c.description, hint: c.hint ?? undefined, source: "agent" }));
  return [...ours, ...rest];
}

/** What follows the slash while the message is no more than a command name so far; `null`: it is a message. */
export function commandQuery(text: string): string | null {
  const m = /^\/(\S*)$/.exec(text);
  return m ? m[1] : null;
}

/** Commands whose name starts with `query`, then those that contain it, then (from three letters on) those whose description does; the list's order otherwise. */
export function filterCommands(list: Command[], query: string): Command[] {
  const q = query.toLowerCase();
  if (!q) return list;
  const rank = (c: Command) => {
    const n = c.name.toLowerCase();
    return n.startsWith(q) ? 0 : n.includes(q) ? 1 : q.length >= 3 && c.description.toLowerCase().includes(q) ? 2 : -1;
  };
  return list
    .map((c, i) => ({ c, i, r: rank(c) }))
    .filter((x) => x.r >= 0)
    .sort((a, b) => a.r - b.r || a.i - b.i)
    .map((x) => x.c);
}

/** The text a chosen command leaves in the bar, for the rest to be typed. */
export const completion = (c: Command) => `/${c.name} `;

/** The command and what follows it, if the message begins with one. */
export function splitCommand(text: string): { name: string; args: string } | null {
  const m = /^\/([^\s/.][^\s/]*)(?:\s+([\s\S]*))?$/.exec(text.trim());
  return m ? { name: m[1], args: (m[2] ?? "").trim() } : null;
}

/** The ones Turnout runs itself; `plan`, `build` and `review` are steps (`lib/steps.ts`), set as the text is typed. */
const RUNS = ["clear", "stop", "agent", "effort"] as const;
export type Runs = (typeof RUNS)[number];

/** The message is one of Turnout's commands that does something (not a step), and is on offer in `list`. */
export function ownCommand(text: string, list: Command[]): { name: Runs; args: string } | null {
  const c = splitCommand(text);
  if (!c || !RUNS.includes(c.name as Runs)) return null;
  const offered = list.some((o) => o.source === "turnout" && o.name === c.name);
  return offered ? { name: c.name as Runs, args: c.args } : null;
}

const plain = (s: string) => s.toLowerCase().replace(/[^a-z0-9]/g, "");

/** An agent by what the user typed: its id or name, or the start of it (`claude`, `Claude Code`, `open`). */
export function pickAgent(word: string): HarnessKind | null {
  const w = plain(word);
  if (!w) return null;
  const exact = HARNESSES.find((h) => plain(h.kind) === w || plain(h.label) === w);
  if (exact) return exact.kind;
  const starts = HARNESSES.filter((h) => plain(h.label).startsWith(w) || plain(h.kind).startsWith(w));
  return starts.length === 1 ? starts[0].kind : null;
}

/** An effort step of `harness` from what the user typed; `null` is the agent's default (`default`, `auto`). `undefined`: none of them. */
export function pickEffort(word: string, harness: HarnessKind): Effort | null | undefined {
  const w = plain(word);
  if (w === "default" || w === "auto") return null;
  return EFFORTS[harness].find((e) => plain(e) === w);
}

/** What running a command needs from the bar. */
export type RunContext = {
  harness: HarnessKind;
  /** Only in a chat. */
  clear?: () => Promise<unknown>;
  stop?: () => Promise<unknown>;
  setAgent: (h: HarnessKind) => Promise<unknown> | void;
  setEffort: (e: Effort | null) => Promise<unknown> | void;
};

/** `rest`: what the user wrote after it, which goes on as the message (`/clear start with the tests`). */
export type Ran = { ok: true; rest: string } | { ok: false; message: string };

export async function runCommand(c: { name: Runs; args: string }, ctx: RunContext): Promise<Ran> {
  switch (c.name) {
    case "clear":
      if (!ctx.clear) return { ok: false, message: "There is no chat to clear yet" };
      await ctx.clear();
      return { ok: true, rest: c.args };
    case "stop":
      if (!ctx.stop) return { ok: false, message: "There is nothing to stop yet" };
      await ctx.stop();
      return { ok: true, rest: "" };
    case "agent": {
      // Two words first: "Claude Code".
      const m = /^(\S+)(\s+(\S+))?/.exec(c.args);
      const tries = m ? [m[3] ? m[0] : null, m[1]].filter((t): t is string => !!t) : [];
      for (const t of tries) {
        const h = pickAgent(t);
        if (h) {
          await ctx.setAgent(h);
          return { ok: true, rest: c.args.slice(t.length).trim() };
        }
      }
      return { ok: false, message: c.args ? `No agent called “${c.args.split(/\s+/)[0]}”` : `Say which agent: ${HARNESSES.map((h) => h.label).join(", ")}` };
    }
    case "effort": {
      const [word = ""] = c.args.split(/\s+/);
      const steps = EFFORTS[ctx.harness];
      if (!steps.length) return { ok: false, message: "This agent has no effort levels" };
      const e = pickEffort(word, ctx.harness);
      if (e === undefined) return { ok: false, message: word ? `No effort level “${word}”. Try ${steps.join(", ")} or default` : `Say how hard: ${steps.join(", ")} or default` };
      await ctx.setEffort(e);
      return { ok: true, rest: c.args.slice(word.length).trim() };
    }
  }
}
