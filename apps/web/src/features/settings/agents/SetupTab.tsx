// What one agent brings into every chat: sign-in, MCP servers, instructions, files, variables.
import { useState, type FormEvent, type ReactNode } from "react";
import type { AgentAccess, AgentSyncReport, HarnessKind, UpdateAgentAccessRequest } from "../../../bindings";
import { api, errorMessage } from "../../../api/client";
import { AgentLogo } from "../../../components/AgentLogo";
import { CodeInput, Field, parseProblem, SecretInput, TextArea, TextField } from "../../../components/form";
import { Button, cx, Dot, ErrorLine, Menu, Modal, Skeleton } from "../../../components/ui";
import { IconCheck, IconChevron, IconFile, IconFolder, IconKey, IconGlobe, IconPlus, IconTerminal } from "../../../components/icons";
import { harnessLabel } from "../../../lib/format";
import { notify } from "../../../store/app";
import { useLoad } from "../../code/parts";
import { Cmd, fileLabel, fileLanguage, isLoginFile, LOGINS, type Login } from "./catalog";
import { isLocalAgent, listed } from "./compare";
import { ImportDialog } from "./ImportDialog";
import { addressOf, isMasked, MASK, parseMcp, type McpConfig } from "./mcp";
import { McpDialog, Transport, type McpStart } from "./McpDialog";
import { CodeText, RemoveButton, Section } from "./parts";

type Dialog =
  | { kind: "login"; login: Login }
  | { kind: "variable"; name?: string }
  | { kind: "import"; loginOnly?: boolean }
  | { kind: "file" }
  | { kind: "mcp"; start?: McpStart; edit?: boolean; to?: HarnessKind[] };

export function SetupTab({
  access: a,
  agents,
  report,
  onChanged,
}: {
  access: AgentAccess;
  agents: AgentAccess[];
  report: AgentSyncReport | null | undefined;
  onChanged: (agents: HarnessKind[]) => void;
}) {
  const [dialog, setDialog] = useState<Dialog | null>(null);
  const [busy, setBusy] = useState<string | null>(null);
  const logins = LOGINS[a.harness] ?? [];
  const vars = a.env.filter((e) => !logins.some((l) => l.env === e));
  // Local models have no sign-in part to show a login file in.
  const files = a.files.filter((f) => isLocalAgent(a.harness) || !isLoginFile(f));
  const name = harnessLabel(a.harness);

  const save = async (patch: UpdateAgentAccessRequest) => {
    await api.updateAgentAccess(a.harness, patch);
    onChanged([a.harness]);
  };
  const remove = (key: string, patch: UpdateAgentAccessRequest) => {
    setBusy(key);
    void save(patch)
      .catch((e) => notify("error", errorMessage(e)))
      .finally(() => setBusy(null));
  };
  const close = () => setDialog(null);

  return (
    <>
      <SignIn access={a} report={report} busy={busy} onAdd={(login) => setDialog({ kind: "login", login })} onCopy={() => setDialog({ kind: "import", loginOnly: true })} onRemove={remove} />

      <Section
        title="MCP servers"
        actions={
          <Button size="sm" icon={<IconPlus size={13} />} onClick={() => setDialog({ kind: "mcp" })}>
            Add server
          </Button>
        }
        empty={a.mcp_servers.length ? undefined : `Extra tools for ${name}: an issue tracker, a browser, a database. Paste the snippet from the server's docs and add it to several agents at once.`}
      >
        {a.mcp_servers.map((m) => (
          <McpRow
            key={m}
            name={m}
            access={a}
            others={agents.filter((x) => x.harness !== a.harness && x.mcp_servers.includes(m)).map((x) => x.harness)}
            busy={busy === `mcp:${m}`}
            onEdit={(config) => setDialog({ kind: "mcp", edit: true, start: { name: m, config } })}
            onShare={(config) =>
              setDialog({
                kind: "mcp",
                start: { name: m, config },
                to: agents.filter((x) => x.harness !== a.harness && !a.shared_with.includes(x.harness) && !x.mcp_servers.includes(m)).map((x) => x.harness),
              })
            }
            onRemove={() => remove(`mcp:${m}`, { mcp_servers: { [m]: null } })}
          />
        ))}
      </Section>

      <Instructions key={`${a.harness}:${a.updated_at ?? 0}`} value={a.instructions ?? ""} name={name} onSave={(instructions) => save({ instructions })} />

      <Section
        title="Files"
        hint="Go into sandboxes. On your own computers, agents use the files already there."
        actions={
          <>
            <Button size="sm" icon={<IconFolder size={13} />} onClick={() => setDialog({ kind: "import" })}>
              Copy from a computer
            </Button>
            <Button size="sm" variant="ghost" icon={<IconPlus size={13} />} onClick={() => setDialog({ kind: "file" })}>
              Write one
            </Button>
          </>
        }
        empty={files.length ? undefined : "Settings, subagents and commands from your home directory. Copy them once from a computer where everything is set up the way you like it."}
      >
        {files.map((f) => (
          <FileRow key={f} path={f} access={a} busy={busy === f} onSave={(text) => save({ files: { [f]: text } })} onRemove={() => remove(f, { files: { [f]: null } })} />
        ))}
      </Section>

      <Section
        title="Variables"
        actions={
          <Button size="sm" variant="ghost" icon={<IconPlus size={13} />} onClick={() => setDialog({ kind: "variable" })}>
            Add variable
          </Button>
        }
        empty={vars.length ? undefined : "Environment variables for the agent and the commands it runs, on every node."}
      >
        {vars.map((v) => (
          <li key={v} className="flex min-h-11 items-center gap-3 py-1 pr-2 pl-4">
            <span className="min-w-0 truncate font-mono text-xs text-fg">{v}</span>
            <span className="font-mono text-xs text-faint" title="Stored encrypted and never shown">
              {MASK}
            </span>
            <span className="ml-auto flex items-center gap-1">
              <Button size="sm" variant="ghost" aria-label={`Replace ${v}`} onClick={() => setDialog({ kind: "variable", name: v })}>
                Replace
              </Button>
              <RemoveButton what={v} busy={busy === v} onClick={() => remove(v, { env: { [v]: null } })} />
            </span>
          </li>
        ))}
      </Section>

      <p className="text-xs leading-relaxed text-faint">Stored encrypted on the Hub. Secret values are never shown again. Changes apply to chats started from now on.</p>

      {dialog?.kind === "login" ? (
        <ValueDialog title={dialog.login.label} description={dialog.login.help} label="Token or key" onSave={(_, v) => save({ env: { [dialog.login.env]: v.trim() } })} onClose={close} />
      ) : dialog?.kind === "variable" ? (
        <ValueDialog title={dialog.name ? `Replace ${dialog.name}` : "Add variable"} askName={!dialog.name} label="Value" onSave={(k, v) => save({ env: { [dialog.name ?? k]: v } })} onClose={close} />
      ) : dialog?.kind === "file" ? (
        <NewFileDialog taken={a.files} onSave={(path, text) => save({ files: { [path]: text } })} onClose={close} />
      ) : dialog?.kind === "mcp" ? (
        <McpDialog agents={agents} harness={a.harness} start={dialog.start} edit={dialog.edit} preselect={dialog.to} onSaved={onChanged} onClose={close} />
      ) : dialog?.kind === "import" ? (
        <ImportDialog access={a} loginOnly={dialog.loginOnly} onDone={() => onChanged([a.harness])} onClose={close} />
      ) : null}
    </>
  );
}

// --- sign-in --------------------------------------------------------------------------------

function SignIn({
  access: a,
  report,
  busy,
  onAdd,
  onCopy,
  onRemove,
}: {
  access: AgentAccess;
  report: AgentSyncReport | null | undefined;
  busy: string | null;
  onAdd: (l: Login) => void;
  onCopy: () => void;
  onRemove: (key: string, patch: UpdateAgentAccessRequest) => void;
}) {
  const logins = LOGINS[a.harness] ?? [];
  const copied = a.files.filter(isLoginFile);
  const name = harnessLabel(a.harness);
  if (isLocalAgent(a.harness))
    return (
      <Section
        title="Sign-in"
        empty={
          <>
            Nothing to sign in to. {name} runs models on your own hardware, and chats reach it through <Cmd>opencode</Cmd>.
          </>
        }
      />
    );
  const nodes = (report?.nodes ?? []).filter((n) => n.reachable && n.installed);
  return (
    <Section
      title="Sign-in"
      hint="One sign-in here covers every node. A computer can also use its own."
      actions={
        <Button size="sm" variant="ghost" icon={<IconFolder size={13} />} onClick={onCopy}>
          Copy a login
        </Button>
      }
      empty={logins.length + copied.length + nodes.length ? undefined : `Sign in to ${name} on one of your computers, then copy its login here for the sandboxes.`}
    >
      {logins.map((l) => {
        const on = a.env.includes(l.env);
        return (
          <li key={l.env} className="flex items-center gap-3 py-2.5 pr-2 pl-4">
            <span className={cx("grid size-5 shrink-0 place-items-center", on ? "text-ok" : "text-ghost")}>{on ? <IconCheck size={15} /> : <IconKey size={15} />}</span>
            <span className="min-w-0 flex-1">
              <span className="block text-sm text-fg">{l.label}</span>
              <span className="mt-0.5 block text-xs leading-relaxed text-pretty text-faint">{on ? "Stored. Used in every chat." : l.help}</span>
            </span>
            <span className="flex shrink-0 items-center gap-1">
              <Button size="sm" variant={on ? "ghost" : "secondary"} aria-label={`${on ? "Replace" : "Add"} ${l.label}`} onClick={() => onAdd(l)}>
                {on ? "Replace" : "Add"}
              </Button>
              {on ? <RemoveButton what={l.label} busy={busy === l.env} onClick={() => onRemove(l.env, { env: { [l.env]: null } })} /> : null}
            </span>
          </li>
        );
      })}
      {copied.map((f) => (
        <li key={f} className="flex items-center gap-3 py-2.5 pr-2 pl-4">
          <span className="grid size-5 shrink-0 place-items-center text-ok">
            <IconCheck size={15} />
          </span>
          <span className="min-w-0 flex-1">
            <span className="block text-sm text-fg">Copied login</span>
            <span className="mt-0.5 block text-xs text-faint">
              <span className="font-mono">~/{f}</span>, for sandboxes
            </span>
          </span>
          <RemoveButton what={`~/${f}`} busy={busy === f} onClick={() => onRemove(f, { files: { [f]: null } })} />
        </li>
      ))}
      {nodes.length ? (
        <li className="space-y-1 px-4 py-2.5 text-xs text-faint">
          {[
            { on: true, names: nodes.filter((n) => n.signed_in).map((n) => n.node_name) },
            { on: false, names: nodes.filter((n) => !n.signed_in).map((n) => n.node_name) },
          ]
            .filter((g) => g.names.length)
            .map((g) => (
              <p key={String(g.on)} className="flex items-baseline gap-3.5">
                <Dot tone={g.on ? "ok" : "warn"} className="mx-1.5 size-1.5 -translate-y-px" />
                <span>
                  {g.on ? "Signed in on " : "Not signed in on "}
                  <span className="text-muted">{listed(g.names)}</span>
                </span>
              </p>
            ))}
        </li>
      ) : null}
    </Section>
  );
}

// --- MCP servers ------------------------------------------------------------------------------

/** The definition out of an entry's text, whichever way the agent writes it. */
function readServer(content: string | null | undefined): McpConfig | null {
  return content ? (parseMcp(content).servers[0]?.config ?? null) : null;
}

function McpRow({
  name,
  access: a,
  others,
  busy,
  onEdit,
  onShare,
  onRemove,
}: {
  name: string;
  access: AgentAccess;
  others: HarnessKind[];
  busy: boolean;
  onEdit: (c: McpConfig) => void;
  onShare: (c: McpConfig) => void;
  onRemove: () => void;
}) {
  const { data, error } = useLoad(`${a.harness}:mcp:${name}:${a.updated_at ?? 0}`, 0, () => api.agentEntry(a.harness, "mcp_server", name));
  const config = readServer(data?.content);
  const values = config ? Object.keys("url" in config ? config.headers : config.env) : [];
  return (
    <li className="flex items-start gap-3 py-2.5 pr-2 pl-4">
      <span className="mx-0.5 mt-1 shrink-0 text-faint">{config && "url" in config ? <IconGlobe size={15} /> : <IconTerminal size={15} />}</span>
      <div className="min-w-0 flex-1">
        <p className="flex min-w-0 flex-wrap items-center gap-x-2 gap-y-1">
          <span className="min-w-0 truncate text-sm font-medium text-fg">{name}</span>
          {config ? <Transport config={config} /> : null}
          {config?.disabled ? <span className="text-2xs text-warn">Turned off</span> : null}
          {others.length ? (
            <span role="img" className="inline-flex items-center gap-1.5 pl-1" aria-label={`Also in ${listed(others.map(harnessLabel))}`} title={`Also in ${listed(others.map(harnessLabel))}`}>
              <span className="text-2xs text-faint">also in</span>
              {others.map((h) => (
                <AgentLogo key={h} agent={h} size={13} />
              ))}
            </span>
          ) : null}
        </p>
        {config ? (
          <>
            <p className="mt-1 truncate font-mono text-xs text-muted" title={addressOf(config)}>
              {addressOf(config)}
            </p>
            {values.length ? (
              <p className="mt-0.5 truncate text-xs text-faint">
                {"url" in config ? "With header" : "Sets"} <span className="font-mono">{values.join(", ")}</span>
              </p>
            ) : null}
          </>
        ) : error || data ? (
          <p className="mt-1 text-xs text-faint">{error ?? "Its definition has no command or URL."}</p>
        ) : (
          <Skeleton className="mt-2 h-3 w-56 max-w-full" />
        )}
      </div>
      <span className="flex shrink-0 items-center gap-1">
        <Button size="sm" variant="ghost" disabled={!config} aria-label={`Edit ${name}`} onClick={() => config && onEdit(config)}>
          Edit
        </Button>
        <Menu
          label={`More for ${name}`}
          items={[
            { label: "Add to other agents", disabled: !config, icon: <IconPlus size={13} />, onSelect: () => config && onShare(config) },
            "separator",
            { label: "Remove", danger: true, disabled: busy, onSelect: onRemove },
          ]}
        />
      </span>
    </li>
  );
}

// --- instructions -----------------------------------------------------------------------------

function Instructions({ value, name, onSave }: { value: string; name: string; onSave: (v: string) => Promise<void> }) {
  const [text, setText] = useState(value);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const save = async () => {
    setBusy(true);
    setError(null);
    try {
      await onSave(text);
    } catch (e) {
      setError(errorMessage(e));
    } finally {
      setBusy(false);
    }
  };
  return (
    <section aria-label="Instructions" className="mb-8">
      <h3 className="text-sm font-medium text-fg">Instructions</h3>
      <p className="mt-0.5 mb-2.5 text-xs text-faint">Told to {name} in every chat, on every project.</p>
      <ErrorLine error={error} />
      <TextArea aria-label="Instructions" autoGrow maxHeight={420} rows={4} placeholder="Use pnpm, never npm. Ask before adding a dependency." value={text} onValue={setText} />
      {text !== value ? (
        <div className="mt-2 flex items-center justify-end gap-1.5">
          <span className="mr-auto text-xs text-faint">Not saved yet</span>
          <Button size="sm" variant="ghost" onClick={() => setText(value)}>
            Discard
          </Button>
          <Button size="sm" variant="primary" busy={busy} onClick={() => void save()}>
            Save instructions
          </Button>
        </div>
      ) : null}
    </section>
  );
}

// --- files ------------------------------------------------------------------------------------

function FileRow({ path, access: a, busy, onSave, onRemove }: { path: string; access: AgentAccess; busy: boolean; onSave: (text: string) => Promise<void>; onRemove: () => void }) {
  const [open, setOpen] = useState(false);
  const [draft, setDraft] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);
  const [failed, setFailed] = useState<string | null>(null);
  const { data, error } = useLoad(open ? `${a.harness}:file:${path}:${a.updated_at ?? 0}` : null, 0, () => api.agentEntry(a.harness, "file", path));
  const left = draft && data?.masked ? draft.split(MASK).length - 1 : 0;
  const broken = draft !== null && !!parseProblem(draft, fileLanguage(path));
  const label = fileLabel(path);

  const save = async () => {
    if (draft === null || left || broken) return;
    setSaving(true);
    setFailed(null);
    try {
      await onSave(draft);
      setDraft(null);
    } catch (e) {
      setFailed(errorMessage(e));
    } finally {
      setSaving(false);
    }
  };

  return (
    <li>
      <div className="flex items-center gap-1 pr-2">
        <button
          type="button"
          aria-expanded={open}
          aria-label={`${open ? "Close" : "Open"} ~/${path}`}
          onClick={() => setOpen((o) => !o)}
          className="flex min-h-11 min-w-0 flex-1 items-center gap-3 pl-4 text-left transition-colors hover:bg-white/[0.02]"
        >
          <IconFile size={15} className="mx-0.5 shrink-0 text-ghost" />
          <span className="min-w-0 truncate font-mono text-xs text-fg">~/{path}</span>
          {label ? <span className="shrink-0 text-xs text-faint max-sm:hidden">{label}</span> : null}
          <IconChevron size={13} className={cx("ml-auto shrink-0 text-faint transition-transform duration-150", open && "rotate-90")} />
        </button>
        <RemoveButton what={`~/${path}`} busy={busy} onClick={onRemove} />
      </div>
      {open ? (
        <div className="border-t border-line">
          {error ? (
            <p className="px-4 py-3 text-xs text-err">{error}</p>
          ) : !data ? (
            <Skeleton className="m-4 h-24" />
          ) : draft === null ? (
            <>
              <CodeText path={path} text={data.content ?? ""} />
              <div className="flex items-center gap-3 border-t border-line px-4 py-2">
                <p className="min-w-0 flex-1 text-xs text-faint">{data.masked ? "Secret values are shown as •••." : ""}</p>
                <Button size="sm" variant="ghost" onClick={() => setDraft(data.content ?? "")}>
                  Edit
                </Button>
              </div>
            </>
          ) : (
            <div className="p-4">
              <ErrorLine error={failed} />
              <CodeInput autoFocus aria-label={`~/${path}`} language={fileLanguage(path)} value={draft} onChange={setDraft} invalid={left > 0} />
              <div className="mt-3 flex flex-wrap items-center justify-end gap-1.5">
                {left ? (
                  <p className="mr-auto min-w-0 text-xs text-pretty text-warn">
                    {left === 1 ? "One secret is" : `${left} secrets are`} hidden. Replace {left === 1 ? "the" : "every"} {MASK} with the real value to save.
                  </p>
                ) : null}
                <Button size="sm" variant="ghost" onClick={() => setDraft(null)}>
                  Discard
                </Button>
                <Button size="sm" variant="primary" busy={saving} disabled={!!left || broken || !draft.trim() || draft === data.content} onClick={() => void save()}>
                  Save file
                </Button>
              </div>
            </div>
          )}
        </div>
      ) : null}
    </li>
  );
}

// --- dialogs ----------------------------------------------------------------------------------

function useSave(save: () => Promise<void>, onClose: () => void) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const submit = async (e: FormEvent) => {
    e.preventDefault();
    if (busy) return;
    setBusy(true);
    setError(null);
    try {
      await save();
      onClose();
    } catch (err) {
      setError(errorMessage(err));
      setBusy(false);
    }
  };
  return { busy, error, submit };
}

function EntryModal({
  title,
  description,
  ready,
  size,
  save,
  onClose,
  children,
}: {
  title: string;
  description?: ReactNode;
  ready: boolean;
  size?: "md" | "lg";
  save: () => Promise<void>;
  onClose: () => void;
  children: ReactNode;
}) {
  const { busy, error, submit } = useSave(save, onClose);
  return (
    <Modal
      title={title}
      description={description}
      size={size}
      onClose={onClose}
      footer={
        <>
          <Button variant="ghost" onClick={onClose}>
            Cancel
          </Button>
          <Button variant="primary" type="submit" form="agent-entry" busy={busy} disabled={!ready}>
            Save
          </Button>
        </>
      }
    >
      <form id="agent-entry" onSubmit={submit} className="pt-1">
        <ErrorLine error={error} />
        {children}
      </form>
    </Modal>
  );
}

function ValueDialog({
  title,
  description,
  askName,
  label,
  onSave,
  onClose,
}: {
  title: string;
  description?: ReactNode;
  askName?: boolean;
  label: string;
  onSave: (name: string, value: string) => Promise<void>;
  onClose: () => void;
}) {
  const [name, setName] = useState("");
  const [value, setValue] = useState("");
  const bad = askName && name && !/^[A-Za-z_]\w*$/.test(name.trim()) ? "Letters, digits and _ only, not starting with a digit" : null;
  return (
    <EntryModal title={title} description={description} ready={!!value.trim() && !isMasked(value) && !bad && (!askName || !!name.trim())} save={() => onSave(name.trim(), value)} onClose={onClose}>
      {askName ? (
        <Field label="Name" error={bad}>
          <TextField mono autoFocus placeholder="MY_TOKEN" value={name} onValue={setName} />
        </Field>
      ) : null}
      <Field label={label}>
        <SecretInput mono autoFocus={!askName} value={value} onValue={setValue} />
      </Field>
    </EntryModal>
  );
}

function NewFileDialog({ taken, onSave, onClose }: { taken: string[]; onSave: (path: string, text: string) => Promise<void>; onClose: () => void }) {
  const [raw, setRaw] = useState("");
  const [text, setText] = useState("");
  const path = raw.trim().replace(/^~?\/+/, "");
  const outside = path.split("/").includes("..");
  return (
    <EntryModal
      title="Write a file"
      size="lg"
      ready={!!path && !outside && !!text.trim() && !parseProblem(text, fileLanguage(path))}
      save={() => onSave(path, text)}
      onClose={onClose}
    >
      <Field label="Path" hint={taken.includes(path) ? "Replaces the one that is there now." : "Inside the home directory"} error={outside ? "Must stay inside the home directory" : null}>
        <TextField mono autoFocus prefix="~/" placeholder=".claude/settings.json" value={raw} onValue={setRaw} />
      </Field>
      <Field label="Contents">
        <CodeInput language={fileLanguage(path)} value={text} onChange={setText} />
      </Field>
    </EntryModal>
  );
}
