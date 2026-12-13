// Branch-anchored chat creation. OWNER: W5 (Team A).
//
// `BranchComposer` is the inline prompt bar that opens right inside a branch on the graph:
// type, hit Enter, and a chat starts on that branch (or on a new branch forked from it) and
// opens. A compact `Chat · Plan · Task` mode pill picks the session kind (Chat is the
// frictionless default); agent and node are quiet optional pills. `NewChatModal` wraps the same composer for places without a graph.
import { useEffect, useId, useRef, useState, type ComponentProps, type KeyboardEvent } from "react";
import type { BranchGraph, CreateBlockRequest, HarnessKind, Node, Project } from "../../bindings";
import { errorMessage } from "../../api/client";
import { createBlock } from "../../store/app";
import { HARNESSES } from "../../lib/format";
import { navigate } from "../../lib/router";
import { Button, cx, IconButton, Kbd, Modal } from "../../components/ui";
import { IconArrowRight, IconBranch, IconPlus, IconSend, IconX } from "../../components/icons";

/** Chat title = first non-empty prompt line, trimmed to 80 chars. */
export function chatTitle(prompt: string): string {
  const line = prompt.split("\n").map((l) => l.trim()).find(Boolean) ?? "";
  return line.length > 80 ? `${line.slice(0, 79)}…` : line;
}

/** Loose git-ref cleanup for a typed branch name: spaces → `-`, no leading/trailing junk. */
export function normalizeBranchName(raw: string): string {
  return raw
    .trim()
    .replace(/\s+/g, "-")
    .replace(/[~^:?*[\]\\]+/g, "")
    .replace(/\.{2,}/g, ".")
    .replace(/^[-/.]+|[/.]+$/g, "")
    .replace(/\.lock$/, "");
}

/** Session modes offered by the composer (subset of `BlockKind`; merges are started elsewhere). */
export type SessionMode = "chat" | "plan" | "task";

const MODES: { value: SessionMode; label: string; hint?: string }[] = [
  { value: "chat", label: "Chat" },
  { value: "plan", label: "Plan", hint: "Researches first and pauses for approval — split into steps or run directly" },
  { value: "task", label: "Task", hint: "Autonomous scoped run on this branch" },
];

const MODE_FALLBACK_TITLE: Record<SessionMode, string> = { chat: "Chat", plan: "Plan", task: "Task" };

/** Build the create request for a session on `branch` (forking from `forkFrom` when new). */
export function chatRequest(o: {
  prompt: string;
  branch: string;
  forkFrom?: string | null;
  harness: HarnessKind;
  machine?: string | null;
  /** Session kind; defaults to `"chat"`. */
  kind?: SessionMode;
}): CreateBlockRequest {
  const kind = o.kind ?? "chat";
  return {
    title: chatTitle(o.prompt) || `${MODE_FALLBACK_TITLE[kind]} on ${o.branch}`,
    kind,
    branch: o.branch,
    parent_branch: o.forkFrom ?? null,
    harness: o.harness,
    permission_mode: null,
    target_node_id: o.machine || null,
    plan_mode: kind === "plan",
    prompt: o.prompt.trim() || null,
    depends_on: [],
  };
}

const CHEVRON =
  "url(\"data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='12' height='12' viewBox='0 0 24 24' fill='none' stroke='%2371717a' stroke-width='2.25' stroke-linecap='round' stroke-linejoin='round'%3E%3Cpath d='m8 10 4 4 4-4'/%3E%3C/svg%3E\")";

/** Quiet optional-setting pill (agent / node) — a compact native select. */
function PillSelect({ className, style, ...props }: ComponentProps<"select">) {
  return (
    <select
      {...props}
      style={{ backgroundImage: CHEVRON, backgroundRepeat: "no-repeat", backgroundPosition: "right 5px center", ...style }}
      className={cx(
        "h-6 max-w-40 shrink-0 cursor-pointer appearance-none truncate rounded-md bg-white/[0.035] pr-5 pl-2 text-2xs font-medium text-muted ring-1 ring-line ring-inset transition-colors hover:bg-white/[0.06] hover:text-fg focus:text-fg focus:ring-accent/60 focus:outline-none",
        className,
      )}
    />
  );
}

export function BranchComposer({
  project,
  branch,
  branches,
  nodes,
  color,
  focusKey,
  onForkChange,
  onClose,
  className,
}: {
  project: Project;
  /** Anchor branch the chat starts on (or forks from). */
  branch: string;
  /** Existing branch names (so typing an existing one doesn't "fork"). */
  branches: string[];
  nodes: Node[];
  /** Accent colour (CSS) of the anchor rail. */
  color?: string;
  /** Bump to re-focus the prompt (e.g. header "New chat" pressed again). */
  focusKey?: number;
  /** Live new-branch name so the graph can preview the fork (null = none). */
  onForkChange?: (name: string | null) => void;
  onClose: () => void;
  className?: string;
}) {
  const [prompt, setPrompt] = useState("");
  const [forking, setForking] = useState(false);
  const [fork, setFork] = useState("");
  const [harness, setHarness] = useState<HarnessKind>("claude_code");
  const [machine, setMachine] = useState("");
  const [mode, setMode] = useState<SessionMode>("chat");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const ref = useRef<HTMLTextAreaElement>(null);
  const forkRef = useRef<HTMLInputElement>(null);
  const hintId = useId();

  const runners = nodes.filter((n) => n.capabilities.runner);
  const forkName = forking ? normalizeBranchName(fork) : "";
  const target = forkName || branch;
  const isNew = target !== branch && !branches.includes(target);
  const modeHint = MODES.find((m) => m.value === mode)?.hint;

  useEffect(() => {
    ref.current?.focus();
    ref.current?.closest("[data-composer]")?.scrollIntoView?.({ block: "nearest", behavior: "smooth" });
  }, [branch, focusKey]);

  const forkCb = useRef(onForkChange);
  useEffect(() => {
    forkCb.current = onForkChange;
  });
  useEffect(() => {
    forkCb.current?.(isNew ? target : null);
  }, [isNew, target]);
  useEffect(() => () => forkCb.current?.(null), []);

  async function submit() {
    if (!prompt.trim() || busy) return;
    setBusy(true);
    setError(null);
    try {
      const b = await createBlock(project.id, chatRequest({ prompt, branch: target, forkFrom: isNew ? branch : null, harness, machine, kind: mode }));
      onClose();
      navigate({ name: "block", blockId: b.id, tab: "session" });
    } catch (err) {
      setError(errorMessage(err));
      setBusy(false);
    }
  }

  const onKey = (e: KeyboardEvent) => {
    if (e.key === "Escape") {
      e.preventDefault();
      e.stopPropagation();
      onClose();
    } else if (e.key === "Enter" && !e.shiftKey && !e.nativeEvent.isComposing) {
      e.preventDefault();
      void submit();
    }
  };

  return (
    <form
      data-composer
      aria-label={`New ${MODE_FALLBACK_TITLE[mode].toLowerCase()} on ${target}`}
      onSubmit={(e) => {
        e.preventDefault();
        void submit();
      }}
      onKeyDown={onKey}
      className={cx(
        "flex h-full animate-pop-in flex-col rounded-xl bg-raised shadow-card ring-1 ring-inset ring-line-strong transition-shadow focus-within:ring-white/20",
        className,
      )}
      style={color ? { boxShadow: `inset 2px 0 0 0 ${color}, var(--shadow-card)` } : undefined}
    >
      <textarea
        ref={ref}
        value={prompt}
        onChange={(e) => setPrompt(e.target.value)}
        aria-label="Prompt"
        aria-describedby={hintId}
        placeholder={
          mode === "plan"
            ? `What should the agent plan on ${target}?`
            : mode === "task"
              ? `Describe the task to run on ${target}…`
              : isNew
                ? `What should the agent do on ${target}?`
                : `Ask the agent anything on ${target}…`
        }
        className="min-h-0 w-full flex-1 resize-none bg-transparent px-3 pt-2.5 text-sm leading-relaxed text-fg placeholder:text-ghost focus:outline-none"
      />
      {modeHint ? (
        <p data-testid="mode-hint" className="shrink-0 truncate px-3 pb-1 text-2xs text-faint" title={modeHint}>
          {modeHint}
        </p>
      ) : null}
      <div className="scrollbar-none flex shrink-0 items-center gap-1.5 overflow-x-auto px-2 pb-2">
        <div role="radiogroup" aria-label="Session mode" className="inline-flex h-6 shrink-0 items-center gap-px rounded-md bg-white/[0.035] p-px ring-1 ring-line ring-inset">
          {MODES.map((m) => {
            const on = m.value === mode;
            return (
              <button
                key={m.value}
                type="button"
                role="radio"
                aria-checked={on}
                title={m.hint ?? "Interactive session"}
                onClick={() => {
                  setMode(m.value);
                  ref.current?.focus();
                }}
                className={cx(
                  "h-[22px] rounded-[5px] px-2 text-2xs font-medium transition-colors",
                  on ? "bg-active text-fg shadow-[0_1px_2px_rgb(0_0_0/0.4)]" : "text-muted hover:text-fg",
                )}
              >
                {m.label}
              </button>
            );
          })}
        </div>
        <span aria-hidden className="mx-0.5 h-4 w-px shrink-0 bg-line" />
        <span className="inline-flex h-6 shrink-0 items-center gap-1 rounded-md px-1.5 font-mono text-2xs text-muted" title={`Starts on ${branch}`}>
          <IconBranch size={12} style={color ? { color } : undefined} />
          {branch}
        </span>
        {forking ? (
          <span className="inline-flex shrink-0 items-center gap-1">
            <IconArrowRight size={12} className="text-faint" />
            <input
              ref={forkRef}
              value={fork}
              onChange={(e) => setFork(e.target.value)}
              aria-label="New branch name"
              placeholder="feat/…"
              spellCheck={false}
              autoCapitalize="off"
              autoCorrect="off"
              className="h-6 w-36 rounded-md bg-black/25 px-2 font-mono text-2xs text-fg ring-1 ring-inset ring-line-strong placeholder:text-ghost focus:ring-accent/70 focus:outline-none sm:w-44"
            />
            <IconButton
              label="Stay on this branch"
              size="xs"
              tooltip={false}
              onClick={() => {
                setForking(false);
                setFork("");
                ref.current?.focus();
              }}
            >
              <IconX size={12} />
            </IconButton>
          </span>
        ) : (
          <Button
            size="xs"
            variant="ghost"
            icon={<IconPlus size={12} />}
            onClick={() => {
              setForking(true);
              requestAnimationFrame(() => forkRef.current?.focus());
            }}
          >
            New branch
          </Button>
        )}
        <span aria-hidden className="mx-0.5 h-4 w-px shrink-0 bg-line" />
        <PillSelect aria-label="Agent" value={harness} onChange={(e) => setHarness(e.target.value as HarnessKind)}>
          {HARNESSES.map((h) => (
            <option key={h.kind} value={h.kind}>
              {h.label}
              {h.local ? " (local)" : ""}
            </option>
          ))}
        </PillSelect>
        <PillSelect aria-label="Node" value={machine} onChange={(e) => setMachine(e.target.value)}>
          <option value="">Any node</option>
          {runners.map((n) => (
            <option key={n.id} value={n.id} disabled={n.status !== "online"}>
              {n.name}
              {n.status !== "online" ? ` (${n.status})` : ""}
            </option>
          ))}
        </PillSelect>
        <span className="min-w-2 flex-1" />
        {error ? (
          <span role="alert" className="max-w-56 shrink truncate text-2xs text-err" title={error}>
            {error}
          </span>
        ) : (
          <span id={hintId} className="hidden shrink-0 items-center gap-1 text-2xs text-faint md:inline-flex">
            <Kbd>↵</Kbd> start <Kbd>⇧↵</Kbd> newline <Kbd>esc</Kbd>
          </span>
        )}
        <IconButton label="Close" size="xs" tooltip={false} onClick={onClose} className="shrink-0">
          <IconX size={13} />
        </IconButton>
        <Button type="submit" size="xs" variant="accent" busy={busy} disabled={!prompt.trim()} icon={<IconSend size={12} />} className="shrink-0">
          Start
        </Button>
      </div>
    </form>
  );
}

/** Quick "new chat" dialog around the same composer, for entry points without a graph. */
export function NewChatModal({
  project,
  graph,
  nodes,
  branch,
  onClose,
}: {
  project: Project;
  graph: BranchGraph | undefined;
  nodes: Node[];
  branch?: string;
  onClose: () => void;
}) {
  return (
    <Modal title="New chat" size="lg" onClose={onClose}>
      <div className="h-36">
        <BranchComposer
          project={project}
          branch={branch ?? project.default_branch}
          branches={graph?.lanes.map((l) => l.branch) ?? []}
          nodes={nodes}
          onClose={onClose}
        />
      </div>
    </Modal>
  );
}
