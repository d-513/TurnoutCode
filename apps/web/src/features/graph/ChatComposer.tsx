// The message bar that starts a chat. One component, two places:
//  * `inline`: opens at a branch's tip on the timeline (`+`), anchored to that branch;
//  * `page`: the New chat page (`NewChatView`).
// Both define the chat right in the bar: mode, branch (existing, or a new one and where it
// starts from), agent, access and node.
import { useEffect, useMemo, useRef, useState, type KeyboardEvent, type ReactNode } from "react";
import type { BranchLane, CreateBlockRequest, Effort, HarnessKind, Node, PermissionMode, Project } from "../../bindings";
import { errorMessage } from "../../api/client";
import { createBlock, useApp } from "../../store/app";
import { effortOptions, EFFORTS, HARNESSES, harnessLabel, relativeTime } from "../../lib/format";
import { useLocalNodeId } from "../../lib/localNode";
import { navigate } from "../../lib/router";
import { AgentLogo } from "../../components/AgentLogo";
import { Button, cx, IconButton } from "../../components/ui";
import { Picker, type PickerOption } from "../../components/Popover";
import { PromptArea } from "../../components/form/prompt";
import { Uncommitted, uncommittedText } from "../../components/status";
import { EffortMark, IconArrowRight, IconBranch, IconCpu, IconLock, IconMonitor, IconServer, IconUncommitted, IconX } from "../../components/icons";
import { groupNodes } from "../nodes/nodeTree";
import { ArtifactPane } from "../artifacts/ArtifactPane";
import { DraftAttachments, DropHint, useAttach } from "../blocks/Attachments";
import { changeDraft, dropDraft, useDraft, type DraftKey } from "../blocks/drafts";
import { fileName } from "../blocks/attach";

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

/** Branches for a `Picker`. Each says when it has uncommitted work, or only exists on origin. */
export function branchOptions(names: string[], lanes: BranchLane[] | undefined): PickerOption<string>[] {
  const byName = new Map(lanes?.map((l) => [l.branch, l]));
  return names.map((b) => {
    const l = byName.get(b);
    const hint = l?.dirty?.files ? uncommittedText(l.dirty) : l?.on_hub === false && l.on_origin ? "Only on origin so far" : undefined;
    return { value: b, label: b, hint, icon: l?.dirty?.files ? <IconUncommitted size={13} className="text-warn" /> : undefined };
  });
}

/** Session modes offered by the composer (subset of `BlockKind`; merges are started elsewhere). */
export type SessionMode = "chat" | "plan" | "task";

const MODES: (PickerOption<SessionMode> & { hint: string })[] = [
  { value: "chat", label: "Chat", hint: "Talk back and forth; the agent edits as you go" },
  { value: "plan", label: "Plan", hint: "The agent researches and proposes a plan before changing anything" },
  { value: "task", label: "Task", hint: "Describe a piece of work and let the agent finish it alone" },
];

const ACCESS: PickerOption<PermissionMode | "">[] = [
  { value: "", label: "Default access", hint: "Full access in sandboxes, auto on your own computers" },
  { value: "ask", label: "Ask first", hint: "Asks before edits and commands" },
  { value: "auto", label: "Auto", hint: "Edits freely, asks before risky commands" },
  { value: "bypass", label: "Full access", hint: "Never asks" },
];

/** Build the create request for a session on `branch` (forking from `forkFrom` when new). */
export function chatRequest(o: {
  prompt: string;
  /** Paths in the project's artifacts that go with the prompt. */
  attachments?: string[];
  branch: string;
  forkFrom?: string | null;
  harness: HarnessKind;
  machine?: string | null;
  /** Session kind; defaults to `"chat"`. */
  kind?: SessionMode;
  permission?: PermissionMode | null;
  effort?: Effort | null;
}): CreateBlockRequest {
  const kind = o.kind ?? "chat";
  return {
    title: chatTitle(o.prompt) || (o.attachments?.length ? fileName(o.attachments[0]) : `${MODES.find((m) => m.value === kind)!.label} on ${o.branch}`),
    kind,
    branch: o.branch,
    parent_branch: o.forkFrom ?? null,
    harness: o.harness,
    permission_mode: o.permission ?? null,
    effort: o.effort && EFFORTS[o.harness].includes(o.effort) ? o.effort : null,
    target_node_id: o.machine || null,
    plan_mode: kind === "plan",
    prompt: o.prompt.trim() || null,
    attachments: o.attachments ?? [],
    depends_on: [],
  };
}

// Agent, access and node stay as last chosen: most people use the same ones all day.
// `node`: an id, `ANY_NODE`, or "" = never chosen, which means this computer.
const ANY_NODE = "any";
type Remembered = { harness: HarnessKind; permission: PermissionMode | ""; effort: Effort | ""; node: string };
const REMEMBER_KEY = "turnout.composer.v1";

function remembered(): Remembered {
  const fallback: Remembered = { harness: "claude_code", permission: "", effort: "", node: "" };
  try {
    const v = { ...fallback, ...(JSON.parse(localStorage.getItem(REMEMBER_KEY) ?? "{}") as Partial<Remembered>) };
    if (!HARNESSES.some((h) => h.kind === v.harness)) v.harness = fallback.harness;
    if (!ACCESS.some((a) => a.value === v.permission)) v.permission = "";
    return v;
  } catch {
    return fallback;
  }
}

/** The agent chosen last time in the message bar. */
export const lastAgent = (): HarnessKind => remembered().harness;

const isUp = (n: Node) => n.status === "online";

/** Where a chat can run: computers themselves first, then sandboxes by provider. */
export function runnerOptions(nodes: Node[]): PickerOption<string>[] {
  const { runners, providers, orphans } = groupNodes(nodes);
  const option = (n: Node, where: string, icon: ReactNode) => ({
    value: n.id,
    label: n.name,
    icon,
    hint: isUp(n) ? where : `${where}, ${n.status}`,
    disabled: !isUp(n),
  });
  const sandbox = (n: Node, where: string) => (n.capabilities.runner ? [option(n, where, <IconCpu size={13} />)] : []);
  return [
    ...runners.map((n) => option(n, `Directly on ${n.name}, no isolation`, <IconMonitor size={13} />)),
    ...providers.flatMap((p) => p.sandboxes.flatMap((n) => sandbox(n, `Sandbox on ${p.node.name}`))),
    ...orphans.flatMap((n) => sandbox(n, "Sandbox")),
  ];
}

export function ChatComposer({
  project,
  branch: initialBranch,
  branches,
  nodes,
  variant,
  color,
  focusKey,
  onForkChange,
  onClose,
  className,
}: {
  project: Project;
  /** Branch selected at first; on the timeline, the one the bar is anchored to. */
  branch: string;
  /** Every existing branch. */
  branches: string[];
  nodes: Node[];
  variant: "inline" | "page";
  /** Colour (CSS) of the anchor rail. */
  color?: string;
  /** Bump to re-focus the prompt. */
  focusKey?: number;
  /** New branch forking off the anchor, so the graph can preview it (null = none). */
  onForkChange?: (name: string | null) => void;
  onClose?: () => void;
  className?: string;
}) {
  // One new chat per project is being written: the same here and on the New chat page.
  const key: DraftKey = `new:${project.id}`;
  const { text: prompt, attachments, uploads } = useDraft(key);
  const setPrompt = (text: string) => changeDraft(key, { text });
  const files = useAttach(project.id, key);
  const [viewing, setViewing] = useState<string | null>(null);
  const uploading = uploads.some((u) => !u.error);
  const ready = !uploading && (!!prompt.trim() || attachments.length > 0);
  const [branch, setBranch] = useState(initialBranch);
  const [base, setBase] = useState(initialBranch);
  const [{ harness, permission, effort, node }, setSettings] = useState(remembered);
  const [mode, setMode] = useState<SessionMode>("chat");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const ref = useRef<HTMLTextAreaElement>(null);
  const page = variant === "page";
  // Most chats only need a branch, an agent and a node. What differs from the default stays in sight.
  const [more, setMore] = useState(false);

  const known = useMemo(() => {
    const rest = branches.filter((b) => b !== project.default_branch).sort((a, b) => a.localeCompare(b));
    return [project.default_branch, ...rest];
  }, [branches, project.default_branch]);
  const isNew = !known.includes(branch);
  const lanes = useApp((s) => s.graphs[project.id]?.lanes);
  const options = useMemo(() => branchOptions(known, lanes), [known, lanes]);
  const lane = lanes?.find((l) => l.branch === (isNew ? base : branch));
  const dirty = isNew ? null : lane?.dirty;

  const runners = nodes.filter((n) => n.capabilities.runner);
  const local = useLocalNodeId(nodes);
  const nodeId = node === ANY_NODE ? "" : runners.some((n) => n.id === node) ? node : (local ?? "");
  const has = (h: HarnessKind) => runners.some((n) => isUp(n) && (!nodeId || n.id === nodeId) && n.capabilities.runner!.harnesses.includes(h));
  const remember = (patch: Partial<Remembered>) =>
    setSettings((s) => {
      const next = { ...s, ...patch };
      try {
        localStorage.setItem(REMEMBER_KEY, JSON.stringify(next));
      } catch {
        /* storage unavailable */
      }
      return next;
    });

  useEffect(() => {
    setBranch(initialBranch);
    setBase(initialBranch);
  }, [initialBranch]);
  useEffect(() => {
    ref.current?.focus();
    ref.current?.closest("[data-composer]")?.scrollIntoView?.({ block: "nearest", behavior: "smooth" });
  }, [initialBranch, focusKey]);

  const forkCb = useRef(onForkChange);
  useEffect(() => {
    forkCb.current = onForkChange;
  });
  const preview = isNew && base === initialBranch ? branch : null;
  useEffect(() => forkCb.current?.(preview), [preview]);
  useEffect(() => () => forkCb.current?.(null), []);

  async function submit() {
    if (!ready || busy) return;
    setBusy(true);
    setError(null);
    try {
      const b = await createBlock(
        project.id,
        chatRequest({ prompt, attachments, branch, forkFrom: isNew ? base : null, harness, machine: nodeId, kind: mode, permission: permission || null, effort: effort || null }),
      );
      dropDraft(key);
      onClose?.();
      navigate({ name: "block", blockId: b.id, tab: "session" });
    } catch (err) {
      setError(errorMessage(err));
      setBusy(false);
    }
  }

  const onKey = (e: KeyboardEvent) => {
    if (e.key !== "Escape" || !onClose) return;
    e.preventDefault();
    e.stopPropagation();
    onClose();
  };

  return (
    <>
      <form
        data-composer
        aria-label={`New chat on ${branch}`}
        onSubmit={(e) => {
          e.preventDefault();
          void submit();
        }}
        {...files.drop}
        className={cx(
          "relative flex flex-col rounded-xl bg-field outline -outline-offset-1 outline-field-line transition-[outline-color] focus-within:outline-faint",
          !page && "h-full",
          className,
        )}
      >
        <PromptArea
          ref={ref}
          value={prompt}
          onValue={setPrompt}
          onSubmit={() => void submit()}
          onKeyDown={onKey}
          onPaste={files.onPaste}
          maxHeight={page ? 360 : 60}
          rows={page ? 3 : 2}
          placeholder={
            mode === "plan" ? "What should the agent plan?" : mode === "task" ? "What should the agent get done?" : "Ask for a change, a fix or an explanation…"
          }
          className={page ? "px-4 pt-3.5 pb-1 text-base" : "min-h-0 flex-1 px-3 pt-2.5 text-sm"}
        />
        <DraftAttachments projectId={project.id} draftKey={key} onOpen={setViewing} className={page ? "px-3 pt-1 pb-1.5" : "px-2 pb-1"} />
        {error ? (
          <p role="alert" className="px-3.5 pb-1 text-xs text-err">
            {error}
          </p>
        ) : null}
        <div className={cx("flex shrink-0 items-end gap-1", page ? "px-2 pb-2" : "px-1.5 pb-1.5")}>
          <div className="flex min-w-0 flex-1 flex-wrap items-center gap-x-0.5 gap-y-1">
            {files.menu}
            <Picker
              label="Branch"
              mono
              icon={<IconBranch size={13} style={color ? { color } : undefined} />}
              value={branch}
              options={isNew ? [{ value: branch, label: branch, hint: "New branch" }, ...options] : options}
              onChange={setBranch}
              placeholder="Find or name a new branch"
              create={{
                normalize: normalizeBranchName,
                label: (name) => (
                  <>
                    New branch <span className="font-mono text-xs">{name}</span>
                  </>
                ),
                onCreate: (name) => {
                  // Branching from what was selected is nearly always what is meant.
                  if (!isNew) setBase(branch);
                  setBranch(name);
                },
              }}
            />
            {isNew ? (
              <span className="inline-flex min-w-0 items-center">
                <IconArrowRight size={11} className="shrink-0 rotate-180 text-ghost" />
                <Picker
                  label="Starts from"
                  mono
                  value={base}
                  display={`from ${base}`}
                  options={options}
                  searchable
                  onChange={setBase}
                />
              </span>
            ) : null}
            <Uncommitted dirty={dirty} projectId={project.id} branch={branch} size="count" className="px-1" />
            <Picker
              label="Agent"
              icon={<AgentLogo agent={harness} size={13} />}
              value={harness}
              options={HARNESSES.map((h) => ({
                value: h.kind,
                label: h.label,
                icon: <AgentLogo agent={h.kind} size={14} />,
                hint: has(h.kind) ? undefined : nodeId ? "Not installed on the chosen node" : "Not installed on any online node",
              }))}
              onChange={(v) => remember({ harness: v })}
            />
            <Picker
              label="Node"
              icon={<IconServer size={13} />}
              value={nodeId}
              options={[
                { value: "", label: "Any node", icon: <IconServer size={13} />, hint: "Stays where the branch already is, otherwise picks a free one" },
                ...runnerOptions(nodes),
              ]}
              onChange={(v) => remember({ node: v || ANY_NODE })}
            />
            {more || mode !== "chat" ? (
            <Picker label="Mode" value={mode} options={MODES} onChange={setMode} />
            ) : null}
            {EFFORTS[harness].length && (more || EFFORTS[harness].includes(effort as Effort)) ? (
              <Picker
                label="Effort"
                icon={<EffortMark effort={EFFORTS[harness].includes(effort as Effort) ? effort : null} />}
                value={EFFORTS[harness].includes(effort as Effort) ? effort : ""}
                options={effortOptions(harness)}
                onChange={(v) => remember({ effort: v })}
              />
            ) : null}
            {more || permission ? (
            <Picker
              label="Access"
              icon={<IconLock size={12} />}
              value={permission}
              options={ACCESS}
              onChange={(v) => remember({ permission: v })}
            />
            ) : null}
            {more ? null : (
              <Button size="sm" variant="ghost" aria-expanded={false} title="Mode, effort and access" onClick={() => setMore(true)}>
                More options
              </Button>
            )}
          </div>
          {!page ? (
            <IconButton label="Close" size="sm" tooltip={false} onClick={onClose}>
              <IconX size={13} />
            </IconButton>
          ) : null}
          <Button
            type="submit"
            size="sm"
            variant={ready ? "primary" : "ghost"}
            shortcut="↵"
            busy={busy}
            disabled={!ready}
            aria-label="Start chat"
            title={has(harness) ? "Start (Enter)" : `Start. ${harnessLabel(harness)} must be installed on a node first`}
          >
            Start
          </Button>
        </div>
        {page && lane?.tip ? (
          <p className="truncate border-t border-line px-4 py-2 text-xs text-faint">
            {isNew ? `Starts from ${base}: ` : "Last commit: "}
            <span className="text-muted">{lane.tip.subject}</span>, {relativeTime(lane.tip.committed_at)}
          </p>
        ) : null}
        {files.over ? <DropHint /> : null}
      </form>
      {files.dialogs}
      {viewing ? (
        <aside className="fixed inset-y-0 right-0 z-40 flex w-full flex-col bg-bg shadow-modal md:w-[min(46rem,60vw)] md:border-l md:border-line">
          <ArtifactPane projectId={project.id} path={viewing} onClose={() => setViewing(null)} />
        </aside>
      ) : null}
    </>
  );
}
