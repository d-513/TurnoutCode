// The message bar that starts a chat. One component, two places:
//  * `inline`: floats next to a branch's "+" on the timeline (`FloatingComposer.tsx`), anchored to that branch;
//  * `page`: the New chat page (`NewChatView`).
// Both define the chat right in the bar: step, branch (existing, or a new one and where it
// starts from), agent, access and node.
import { useHubLink } from "../../api/hub";
import { useEffect, useMemo, useRef, useState, type KeyboardEvent, type ReactNode } from "react";
import { pickable } from "../../lib/graph";
import type { BranchLane, CreateBlockRequest, Effort, HarnessKind, Node, PermissionMode, Project, StepInput, StepKind, TaskSpec } from "../../bindings";
import { api, errorMessage } from "../../api/client";
import { createBlock, useApp } from "../../store/app";
import { EFFORTS, HARNESSES, harnessLabel, relativeTime } from "../../lib/format";
import { useLocalNodeId } from "../../lib/localNode";
import { navigate } from "../../lib/router";
import { handOverTab } from "../../store/tabs";
import { AgentLogo } from "../../components/AgentLogo";
import { Button, cx, IconButton } from "../../components/ui";
import { PageBranch } from "../../components/PageBranch";
import { branchGlyph } from "../../components/BranchName";
import { Picker, type PickerOption } from "../../components/Popover";
import { PromptArea } from "../../components/form/prompt";
import { MicButton } from "../voice/MicButton";
import { commandList, ownCommand, runCommand } from "../../lib/commands";
import { useAgentCommands } from "../commands/useAgentCommands";
import { useCommandMenu } from "../commands/CommandMenu";
import { Uncommitted, uncommittedText } from "../../components/status";
import { IconBranch, IconSandbox, IconMonitor, IconServer, IconX } from "../../components/icons";
import { chatPlaces } from "../nodes/nodeTree";
import { ArtifactPane } from "../artifacts/ArtifactPane";
import { DraftAttachments, DropHint, useAttach } from "../blocks/Attachments";
import { dropDraft, typeDraft, useDraft, type DraftKey } from "../blocks/drafts";
import { StepPicker } from "../blocks/StepPicker";
import { StepLine } from "../blocks/StepLine";
import { ACCESS, RunSettings, type AccessChoice } from "../blocks/RunSettings";
import { newestPlan, STEP_LABEL, stepRequest, stepSends } from "../../lib/steps";
import { fileName } from "../blocks/attach";
import { useKnownArtifacts } from "../artifacts/data";
import { Checkbox } from "../../components/form";
import { checkCommand, DEFAULT_LIMIT, doneWhen, MAX_LIMIT, MAX_TRIES, taskBranch, tryAgents } from "../../lib/tasks";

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

/** Branches for a `Picker`, each with the branch glyph. Each says when it has uncommitted work, or only exists on origin. */
export function branchOptions(names: string[], lanes: BranchLane[] | undefined, keep: readonly (string | null | undefined)[] = []): PickerOption<string>[] {
  const byName = new Map(lanes?.map((l) => [l.branch, l]));
  // Archived branches are put away (`pickable`), except the one the page is on; work there brings them back by itself.
  return pickable(names, lanes, keep).map((b) => {
    const l = byName.get(b);
    const hint = l?.dirty?.files ? uncommittedText(l.dirty) : l?.on_hub === false && l.on_origin ? "Only on origin so far" : undefined;
    return { value: b, label: b, hint, icon: branchGlyph(13) };
  });
}

/** For a new chat, access can also stay with what the Hub decides. */
const NEW_ACCESS: AccessChoice[] = [{ value: "", label: "Default", hint: "Full access in sandboxes, auto on your own computers." }, ...ACCESS];

/** Build the create request for a session on `branch` (forking from `forkFrom` when new). */
export function chatRequest(o: {
  prompt: string;
  /** Paths in the project's artifacts that go with the prompt. */
  attachments?: string[];
  branch: string;
  forkFrom?: string | null;
  harness: HarnessKind;
  machine?: string | null;
  /** The step the first message starts, with what it works from (`lib/steps.ts::stepRequest`). */
  step?: { step: StepKind; step_input: StepInput } | null;
  permission?: PermissionMode | null;
  effort?: Effort | null;
  /** Make it a task. */
  task?: TaskSpec | null;
}): CreateBlockRequest {
  return {
    title: chatTitle(o.prompt) || stepTitle(o.step) || (o.attachments?.length ? fileName(o.attachments[0]) : `Chat on ${o.branch}`),
    branch: o.branch,
    parent_branch: o.forkFrom ?? null,
    harness: o.harness,
    permission_mode: o.permission ?? null,
    effort: o.effort && EFFORTS[o.harness].includes(o.effort) ? o.effort : null,
    target_node_id: o.machine || null,
    prompt: o.prompt.trim() || null,
    attachments: o.attachments ?? [],
    step: o.task ? "build" : (o.step?.step ?? null),
    step_input: o.step?.step_input ?? null,
    task: o.task ?? null,
    depends_on: [],
  };
}

/** A chat started with only a step is named after it: "Build login.md". */
function stepTitle(s: { step: StepKind; step_input: StepInput } | null | undefined): string {
  if (!s) return "";
  const name = s.step === "build" && s.step_input.problems?.length ? STEP_LABEL.fix : STEP_LABEL[s.step];
  return s.step_input.plan ? `${name} ${fileName(s.step_input.plan)}` : name;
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
    if (!NEW_ACCESS.some((a) => a.value === v.permission)) v.permission = "";
    return v;
  } catch {
    return fallback;
  }
}

/** The agent chosen last time in the message bar. */
export const lastAgent = (): HarnessKind => remembered().harness;

const isUp = (n: Node) => n.status === "online";

/** Where a chat can run: computers themselves first, then sandboxes. */
export function runnerOptions(nodes: Node[]): PickerOption<string>[] {
  const { computers: runners, sandboxes } = chatPlaces(nodes);
  const option = (n: Node, where: string, icon: ReactNode) => ({
    value: n.id,
    label: n.name,
    icon,
    hint: isUp(n) ? where : `${where}, ${n.status}`,
    disabled: !isUp(n),
  });
  const sandbox = (n: Node, where: string) => (n.capabilities.runner ? [option(n, where, <IconSandbox size={13} />)] : []);
  return [
    ...runners.map((n) => option(n, `Directly on ${n.name}, no isolation`, <IconMonitor size={13} />)),
    ...sandboxes.flatMap((n) => sandbox(n, "Sandbox, apart from your files")),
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
  const { text: prompt, attachments, uploads, step } = useDraft(key);
  const setPrompt = (text: string) => typeDraft(key, text);
  const files = useAttach(project.id, key);
  const [viewing, setViewing] = useState<string | null>(null);
  const uploading = uploads.some((u) => !u.error);
  // Without the Hub nothing starts; what is typed stays (`drafts`).
  const offline = useHubLink().state === "offline";
  const ready = !offline && !uploading && (!!prompt.trim() || attachments.length > 0 || stepSends(step, false));
  const [branch, setBranch] = useState(initialBranch);
  const [base, setBase] = useState(initialBranch);
  const [{ harness, permission, effort, node }, setSettings] = useState(remembered);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const ref = useRef<HTMLTextAreaElement>(null);
  const page = variant === "page";
  const [task, setTask] = useState<TaskSettings | null>(null);

  const known = useMemo(() => {
    const rest = branches.filter((b) => b !== project.default_branch).sort((a, b) => a.localeCompare(b));
    return [project.default_branch, ...rest];
  }, [branches, project.default_branch]);
  const isNew = !known.includes(branch);
  const lanes = useApp((s) => s.graphs[project.id]?.lanes);
  const options = useMemo(() => branchOptions(known, lanes, [branch, base]), [known, lanes, branch, base]);
  const lane = lanes?.find((l) => l.branch === (isNew ? base : branch));
  const dirty = isNew ? null : lane?.dirty;
  // What Build and Review work from unless another plan is picked: the newest made on that branch.
  const plans = useKnownArtifacts(project.id);
  const plan = newestPlan(plans ?? [], isNew ? base : branch);

  const runners = nodes.filter((n) => n.capabilities.runner);
  const local = useLocalNodeId(nodes);
  const nodeId = node === ANY_NODE ? "" : runners.some((n) => n.id === node) ? node : (local ?? "");
  const has = (h: HarnessKind) => runners.some((n) => isUp(n) && (!nodeId || n.id === nodeId) && n.capabilities.runner!.harnesses.includes(h));
  const installed = HARNESSES.map((h) => h.kind).filter(has);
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
    // On the timeline it floats where it can be seen.
    if (page) ref.current?.closest("[data-composer]")?.scrollIntoView?.({ block: "nearest", behavior: "smooth" });
  }, [initialBranch, focusKey]);

  const forkCb = useRef(onForkChange);
  useEffect(() => {
    forkCb.current = onForkChange;
  });
  const preview = isNew && base === initialBranch ? branch : null;
  useEffect(() => forkCb.current?.(preview), [preview]);
  useEffect(() => () => forkCb.current?.(null), []);

  const offered = useAgentCommands(harness, { nodeId: nodeId || null });
  const commands = useMemo(() => commandList("new", offered), [offered]);
  const menu = useCommandMenu({ text: prompt, onText: setPrompt, field: ref, commands, agent: harness });

  async function submit() {
    if (!ready || busy) return;
    // Turnout's own commands are done here, not sent. What follows one is the message.
    let said = prompt;
    const own = ownCommand(prompt.trim(), commands);
    if (own) {
      const context = {
        harness,
        setAgent: (h: HarnessKind) => remember({ harness: h }),
        setEffort: (e: Effort | null) => remember({ effort: e ?? "" }),
      };
      const ran = await runCommand(own, context);
      if (!ran.ok) {
        setError(ran.message);
        return;
      }
      said = ran.rest;
      setPrompt(said);
      if (!said.trim() && !attachments.length && !step) return;
    }
    const goal = task ? said.trim() : "";
    if (task && !goal) {
      setError("Say what the task is for.");
      return;
    }
    setBusy(true);
    setError(null);
    // A task works on a branch of its own: a new one, named after it, unless one was named.
    const [on, from] = task && !isNew ? [taskBranch(goal), branch] : [branch, isNew ? base : null];
    const spec = task ? { goal, review: task.review, limit: task.limit } : null;
    const req = chatRequest({ prompt: said, attachments, branch: on, forkFrom: from, harness, machine: nodeId, step: step ? stepRequest(step, plan) : null, permission: permission || null, effort: effort || null, task: spec });
    try {
      if (task && task.tries > 1) {
        // The first try is the agent chosen in the bar.
        const agents = [harness, ...task.agents.slice(1, task.tries)];
        const v = await api.createTrial(project.id, { chat: req, agents });
        dropDraft(key);
        onClose?.();
        // The New chat tab becomes the Try's.
        if (page) handOverTab();
        navigate({ name: "trial", projectId: project.id, trialId: v.trial.id });
        return;
      }
      const b = await createBlock(project.id, req);
      dropDraft(key);
      onClose?.();
      // The New chat tab becomes the chat's.
      if (page) handOverTab();
      navigate({ name: "block", blockId: b.id, tab: "session" });
    } catch (err) {
      setError(errorMessage(err));
      setBusy(false);
    }
  }

  const pickBranch = {
    options: isNew ? [{ value: branch, label: branch, hint: "New branch" }, ...options] : options,
    placeholder: "Find or name a new branch",
    create: {
      normalize: normalizeBranchName,
      label: (name: string) => (
        <>
          New branch <span className="font-mono text-xs">{name}</span>
        </>
      ),
      onCreate: (name: string) => {
        // Branching from what was selected is nearly always what is meant.
        if (!isNew) setBase(branch);
        setBranch(name);
      },
    },
  };

  const onKey = (e: KeyboardEvent) => {
    if (menu.onKeyDown(e) || e.key !== "Escape" || !onClose) return;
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
          className,
        )}
      >
        <div className={cx("flex min-w-0 items-center gap-0.5", page ? "px-2 pt-2" : "px-1.5 pt-1.5")}>
          {/* On the page the branch is the page's: in the top bar, like everywhere else. */}
          {page ? (
            <PageBranch branch={branch} options={pickBranch.options} onChange={setBranch} create={pickBranch.create} placeholder={pickBranch.placeholder} />
          ) : (
            <Picker
              label="Branch"
              mono
              icon={<IconBranch size={13} style={color ? { color } : undefined} />}
              value={branch}
              options={pickBranch.options}
              onChange={setBranch}
              placeholder={pickBranch.placeholder}
              create={pickBranch.create}
            />
          )}
          {isNew ? <Picker label="Starts from" mono value={base} display={`from ${base}`} options={options} searchable onChange={setBase} /> : null}
          <Uncommitted dirty={dirty} projectId={project.id} branch={branch} size="count" className="px-1" />
          {page && lane?.tip ? (
            <p className="ml-auto min-w-0 truncate pl-3 text-xs text-faint max-sm:hidden">
              {isNew ? `Starts from ${base}: ` : "Last commit: "}
              <span className="text-muted">{lane.tip.subject}</span>, {relativeTime(lane.tip.committed_at)}
            </p>
          ) : null}
          {!page ? (
            <IconButton label="Close" size="sm" tooltip={false} className="ml-auto" onClick={onClose}>
              <IconX size={13} />
            </IconButton>
          ) : null}
        </div>
        {step && !task ? (
          <StepLine
            projectId={project.id}
            draftKey={key}
            step={step}
            newest={plan}
            from={isNew ? base : (lane?.parent_branch ?? project.default_branch)}
            branches={pickable(known, lanes)}
            className={page ? "px-4 pt-2" : "px-3.5 pt-1.5"}
          />
        ) : null}
        <PromptArea
          ref={ref}
          value={prompt}
          onValue={setPrompt}
          onSubmit={() => void submit()}
          onKeyDown={onKey}
          onFocus={menu.onFocus}
          onBlur={menu.onBlur}
          onPaste={files.onPaste}
          maxHeight={page ? 360 : 200}
          rows={page ? 3 : 2}
          placeholder={
            task ? "What the task is for" : step?.kind === "plan" ? "What the plan is for" : step ? "Anything to add (optional)" : "Ask for a change, a fix or an explanation, or type /plan"
          }
          className={page ? "px-4 pt-2.5 pb-1 text-base" : "px-3.5 pt-1.5 text-sm"}
        />
        <DraftAttachments projectId={project.id} draftKey={key} onOpen={setViewing} className={page ? "px-3 pt-1 pb-1.5" : "px-2 pb-1"} />
        {task ? (
          <TaskOptions
            projectId={project.id}
            from={isNew ? base : branch}
            newBranch={isNew ? null : taskBranch(prompt.trim())}
            task={task}
            onChange={setTask}
            agents={HARNESSES.filter((h) => has(h.kind)).map((h) => h.kind)}
            page={page}
          />
        ) : null}
        {error ? (
          <p role="alert" className="px-3.5 pb-1 text-xs text-err">
            {error}
          </p>
        ) : null}
        <div className={cx("flex shrink-0 items-center gap-1", page ? "px-2 pb-2" : "px-1.5 pb-1.5")}>
          {files.menu}
          <StepPicker
            draftKey={key}
            task={{
              on: !!task,
              set: (on) => setTask(on ? (task ?? { review: false, limit: DEFAULT_LIMIT, tries: 1, agents: tryAgents(harness, installed, MAX_TRIES) }) : null),
            }}
          />
          <RunSettings
            harness={harness}
            onHarness={(v) => remember({ harness: v })}
            agentNote={(h) => (has(h) ? undefined : nodeId ? "Not installed on the chosen node." : "Not installed on any online node.")}
            effort={EFFORTS[harness].includes(effort as Effort) ? (effort as Effort) : null}
            onEffort={(v) => remember({ effort: v ?? "" })}
            access={permission}
            accessOptions={NEW_ACCESS}
            onAccess={(v) => remember({ permission: v as PermissionMode | "" })}
            node={{
              value: nodeId,
              options: [{ value: "", label: "Any node", icon: <IconServer size={13} />, hint: "Stays where the branch already is, otherwise picks a free one" }, ...runnerOptions(nodes)],
              onChange: (v) => remember({ node: v || ANY_NODE }),
              named: nodeId === (local ?? "") ? null : nodeId ? (runners.find((n) => n.id === nodeId)?.name ?? null) : "Any node",
            }}
          />
          <MicButton field={ref} value={prompt} onValue={setPrompt} />
          <Button
            type="submit"
            size="sm"
            variant={ready ? "primary" : "ghost"}
            shortcut="↵"
            busy={busy}
            disabled={!ready}
            aria-label={task ? (task.tries > 1 ? `Start ${task.tries} tries` : "Start task") : "Start chat"}
            title={
              offline
                ? "The Hub can't be reached, so nothing can start. What you write stays here until it is back."
                : has(harness)
                  ? "Start (Enter)"
                  : `Start. ${harnessLabel(harness)} must be installed on a node first`
            }
          >
            Start
          </Button>
        </div>
        {files.over ? <DropHint /> : null}
      </form>
      {menu.menu}
      {files.dialogs}
      {viewing ? (
        <aside className="fixed top-[var(--app-top,0px)] right-0 z-40 flex h-[var(--app-h,100dvh)] w-full flex-col bg-bg shadow-modal max-md:px-safe md:w-[min(46rem,60vw)] md:border-l md:border-line">
          <ArtifactPane projectId={project.id} path={viewing} onClose={() => setViewing(null)} />
        </aside>
      ) : null}
    </>
  );
}

type TaskSettings = { review: boolean; limit: number; tries: number; agents: HarnessKind[] };

const LIMITS: PickerOption<string>[] = Array.from({ length: MAX_LIMIT }, (_, i) => ({
  value: String(i + 1),
  label: i === 0 ? "1 round" : `${i + 1} rounds`,
}));
const TRIES: PickerOption<string>[] = Array.from({ length: MAX_TRIES }, (_, i) => ({
  value: String(i + 1),
  label: i === 0 ? "Once" : `Try ${i + 1}×`,
  hint: i === 0 ? "One branch" : `${i + 1} branches; a reviewer compares them, you keep one`,
}));

/** What makes the new chat a task: what decides it is done, how many rounds, how many tries. */
function TaskOptions({
  projectId,
  from,
  newBranch,
  task,
  onChange,
  agents,
  page,
}: {
  projectId: string;
  /** Where its branch starts: its check is the one that counts. */
  from: string;
  /** The branch it will get, when none was named. */
  newBranch: string | null;
  task: TaskSettings;
  onChange: (t: TaskSettings) => void;
  agents: HarnessKind[];
  page: boolean;
}) {
  const [check, setCheck] = useState<string | null | undefined>(undefined);
  useEffect(() => {
    let live = true;
    setCheck(undefined);
    api
      .codeFile(projectId, { branch: from }, ".turnout.toml")
      .then((f) => live && setCheck(checkCommand(f.text)))
      .catch(() => live && setCheck(null));
    return () => {
      live = false;
    };
  }, [projectId, from]);
  const set = (patch: Partial<TaskSettings>) => onChange({ ...task, ...patch });
  const hasCheck = check === undefined ? null : !!check;
  return (
    <div className={cx("flex flex-col gap-1 border-t border-line text-xs leading-5 text-muted", page ? "px-4 py-2" : "px-3 py-1.5")}>
      <p className="text-pretty">
        Done when {doneWhen(hasCheck, task.review)}
        {check ? (
          <>
            {" "}
            (<span className="font-mono text-2xs">{check}</span>)
          </>
        ) : null}
        .{newBranch ? (
          <>
            {" "}
            Works on a new branch, <span className="font-mono text-2xs">{newBranch}</span>.
          </>
        ) : null}
      </p>
      <div className="flex flex-wrap items-center gap-x-1 gap-y-1">
        <Checkbox label="A reviewer must agree" checked={task.review} onValue={(review) => set({ review })} className="mr-2 text-xs" />
        <Picker label="Limit" value={String(task.limit)} options={LIMITS} onChange={(v) => set({ limit: Number(v) })} />
        <Picker label="Tries" value={String(task.tries)} options={TRIES} onChange={(v) => set({ tries: Number(v) })} />
        {task.tries > 1
          ? task.agents.slice(0, task.tries).map((a, i) =>
              i === 0 ? null : (
              <Picker
                key={i}
                label={`Agent of try ${i + 1}`}
                icon={<AgentLogo agent={a} size={13} />}
                value={a}
                display={`${i + 1}`}
                options={HARNESSES.map((h) => ({
                  value: h.kind,
                  label: h.label,
                  icon: <AgentLogo agent={h.kind} size={14} />,
                  hint: agents.includes(h.kind) ? undefined : "Not installed on the chosen node",
                }))}
                onChange={(v) => set({ agents: task.agents.map((x, j) => (j === i ? v : x)) })}
              />
              ),
            )
          : null}
      </div>
    </div>
  );
}
