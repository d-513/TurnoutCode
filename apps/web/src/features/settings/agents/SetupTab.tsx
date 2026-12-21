// What one agent brings into every chat: sign-in, MCP servers, instructions, files, variables.
import { useEffect, useRef, useState, type FormEvent, type ReactNode } from "react";
import type { AgentAccess, AgentSyncReport, HarnessKind, UpdateAgentAccessRequest } from "../../../bindings";
import { api, errorMessage } from "../../../api/client";
import { NEEDS_HUB, useHubLink } from "../../../api/hub";
import { AgentLogo } from "../../../components/AgentLogo";
import { CodeInput, Field, parseProblem, SecretInput, TextArea, TextField } from "../../../components/form";
import { Button, ButtonLink, cx, ErrorLine, Menu, Modal, Skeleton } from "../../../components/ui";
import { IconChevron, IconFile, IconPlus } from "../../../components/icons";
import { harnessLabel } from "../../../lib/format";
import { notify } from "../../../store/app";
import { useLoad } from "../../code/parts";
import { fileLabel, fileLanguage } from "./catalog";
import { listed } from "./compare";
import { ImportDialog } from "./ImportDialog";
import { addressOf, isMasked, MASK, parseMcp, type McpConfig } from "./mcp";
import { McpDialog, Transport, type McpStart } from "./McpDialog";
import { SectionHead } from "../parts";
import { CodeText, RemoveButton, Section } from "./parts";

type Dialog =
  | { kind: "variable"; name?: string }
  | { kind: "import" }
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
  const offline = useHubLink().state === "offline";
  const [dialog, setDialog] = useState<Dialog | null>(null);
  const [busy, setBusy] = useState<string | null>(null);
  const vars = a.env;
  const files = a.files;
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
      <SignIn access={a} report={report} />

      <Section
        id="agents.mcp"
        title="MCP servers"
        actions={
          <Button size="sm" disabled={offline} title={offline ? NEEDS_HUB : undefined} onClick={() => setDialog({ kind: "mcp" })}>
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
            offline={offline}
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

      <Instructions key={a.harness} value={a.instructions ?? ""} name={name} offline={offline} onSave={(instructions) => save({ instructions })} />

      <Section
        id="agents.files"
        title="Files"
        hint="Go into sandboxes. On your own computers, agents use the files already there."
        actions={
          <>
            <Button size="sm" disabled={offline} title={offline ? NEEDS_HUB : undefined} onClick={() => setDialog({ kind: "import" })}>
              Copy from a computer
            </Button>
            <Button size="sm" variant="ghost" disabled={offline} title={offline ? NEEDS_HUB : undefined} onClick={() => setDialog({ kind: "file" })}>
              Write one
            </Button>
          </>
        }
        empty={files.length ? undefined : "Settings, subagents and commands from your home directory. Copy them once from a computer where everything is set up the way you like it."}
      >
        {files.map((f) => (
          <FileRow key={f} path={f} access={a} busy={busy === f} offline={offline} onSave={(text) => save({ files: { [f]: text } })} onRemove={() => remove(f, { files: { [f]: null } })} />
        ))}
      </Section>

      <Section
        id="agents.variables"
        title="Variables"
        actions={
          <Button size="sm" variant="ghost" disabled={offline} title={offline ? NEEDS_HUB : undefined} onClick={() => setDialog({ kind: "variable" })}>
            Add variable
          </Button>
        }
        empty={vars.length ? undefined : "Environment variables for the agent and the commands it runs, on every node."}
      >
        {vars.map((v) => (
          <li key={v} className="flex min-h-11 items-center gap-3 py-1 pr-2 ">
            <span className="min-w-0 truncate font-mono text-xs text-fg">{v}</span>
            <span className="font-mono text-xs text-faint" title="Stored encrypted and never shown">
              {MASK}
            </span>
            <span className="ml-auto flex items-center gap-1">
              <Button size="sm" variant="ghost" disabled={offline} title={offline ? NEEDS_HUB : undefined} aria-label={`Replace ${v}`} onClick={() => setDialog({ kind: "variable", name: v })}>
                Replace
              </Button>
              <RemoveButton what={v} busy={busy === v} disabled={offline} title={offline ? NEEDS_HUB : undefined} onClick={() => remove(v, { env: { [v]: null } })} />
            </span>
          </li>
        ))}
      </Section>

      <p className="max-w-prose text-sm text-pretty text-muted">Stored encrypted on the Hub. Secret values are never shown again. Changes apply to chats started from now on.</p>

      {dialog?.kind === "variable" ? (
        <ValueDialog title={dialog.name ? `Replace ${dialog.name}` : "Add variable"} askName={!dialog.name} label="Value" onSave={(k, v) => save({ env: { [dialog.name ?? k]: v } })} onClose={close} />
      ) : dialog?.kind === "file" ? (
        <NewFileDialog taken={a.files} onSave={(path, text) => save({ files: { [path]: text } })} onClose={close} />
      ) : dialog?.kind === "mcp" ? (
        <McpDialog agents={agents} harness={a.harness} start={dialog.start} edit={dialog.edit} preselect={dialog.to} onSaved={onChanged} onClose={close} />
      ) : dialog?.kind === "import" ? (
        <ImportDialog access={a} onDone={() => onChanged([a.harness])} onClose={close} />
      ) : null}
    </>
  );
}

// --- sign-in --------------------------------------------------------------------------------

/** The agent's logins are credentials (Settings → Credentials); this says which there are. */
function SignIn({ access: a, report }: { access: AgentAccess; report: AgentSyncReport | null | undefined }) {
  const name = harnessLabel(a.harness);
  const creds = useLoad("credentials", 0, () => api.listCredentials());
  const mine = (creds.data ?? []).filter((c) => c.tool === a.harness);
  const nodes = (report?.nodes ?? []).filter((n) => n.reachable && n.installed);
  return (
    <Section
      id="agents.signin"
      title="Sign-in"
      hint="Logins are credentials: one covers every node it is allowed on. A computer can also use its own."
      actions={
        <ButtonLink size="sm" variant="ghost" href="#/settings/credentials">
          Credentials
        </ButtonLink>
      }
      empty={mine.length + nodes.length ? undefined : `Computers use the login you made for ${name} there. Sandboxes need one from Credentials, with “In sandboxes” turned on.`}
    >
      {mine.map((c) => (
        <li key={c.id} className="flex items-center gap-3 py-2.5 pr-2 ">
          <span className="min-w-0 flex-1">
            <span className="block text-sm text-fg">{c.name}</span>
            <span className="mt-0.5 block truncate font-mono text-xs text-faint">{[...c.env, ...c.files.map((f) => `~/${f}`)].join(", ")}</span>
          </span>
          <span className="shrink-0 text-xs text-muted">{c.computers && c.sandboxes ? "Everywhere" : c.computers ? "Computers" : "Sandboxes"}</span>
        </li>
      ))}
      {nodes.length ? (
        <li className="space-y-1 py-2.5 text-sm text-muted">
          {[
            { on: true, names: nodes.filter((n) => n.signed_in).map((n) => n.node_name) },
            { on: false, names: nodes.filter((n) => !n.signed_in).map((n) => n.node_name) },
          ]
            .filter((g) => g.names.length)
            .map((g) => (
              <p key={String(g.on)} className="">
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
  offline,
  onEdit,
  onShare,
  onRemove,
}: {
  name: string;
  access: AgentAccess;
  others: HarnessKind[];
  busy: boolean;
  offline: boolean;
  onEdit: (c: McpConfig) => void;
  onShare: (c: McpConfig) => void;
  onRemove: () => void;
}) {
  const { data, error } = useLoad(`${a.harness}:mcp:${name}:${a.updated_at ?? 0}`, 0, () => api.agentEntry(a.harness, "mcp_server", name));
  const config = readServer(data?.content);
  const values = config ? Object.keys("url" in config ? config.headers : config.env) : [];
  return (
    <li className="flex items-start gap-3 py-2.5 pr-2 ">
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
        <Button size="sm" variant="ghost" disabled={!config || offline} title={offline ? NEEDS_HUB : undefined} aria-label={`Edit ${name}`} onClick={() => config && onEdit(config)}>
          Edit
        </Button>
        <Menu
          label={`More for ${name}`}
          items={[
            { label: "Add to other agents", disabled: !config || offline, icon: <IconPlus size={13} />, onSelect: () => config && onShare(config) },
            "separator",
            { label: "Remove", danger: true, disabled: busy || offline, onSelect: onRemove },
          ]}
        />
      </span>
    </li>
  );
}

// --- instructions -----------------------------------------------------------------------------

function Instructions({ value, name, offline, onSave }: { value: string; name: string; offline: boolean; onSave: (v: string) => Promise<void> }) {
  const [text, setText] = useState(value);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const prev = useRef(value);
  useEffect(() => {
    if (value !== prev.current) {
      if (text === prev.current) setText(value);
      prev.current = value;
    }
  }, [value, text]);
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
    <section aria-label="Instructions" className="mb-12" data-setting="agents.instructions">
      <SectionHead title="Instructions" description={`Told to ${name} in every chat, on every project.`} />
      <ErrorLine error={error} />
      <TextArea aria-label="Instructions" autoGrow maxHeight={420} rows={4} placeholder="Use pnpm, never npm. Ask before adding a dependency." value={text} onValue={setText} />
      {text !== value ? (
        <div className="mt-2 flex items-center justify-end gap-1.5">
          <span className="mr-auto text-xs text-faint">Not saved yet</span>
          <Button size="sm" variant="ghost" onClick={() => setText(value)}>
            Discard
          </Button>
          <Button size="sm" variant="primary" busy={busy} disabled={offline} title={offline ? NEEDS_HUB : undefined} onClick={() => void save()}>
            Save instructions
          </Button>
        </div>
      ) : null}
    </section>
  );
}

// --- files ------------------------------------------------------------------------------------

function FileRow({ path, access: a, busy, offline, onSave, onRemove }: { path: string; access: AgentAccess; busy: boolean; offline: boolean; onSave: (text: string) => Promise<void>; onRemove: () => void }) {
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
          className="flex min-h-11 min-w-0 flex-1 items-center gap-3 pl-4 text-left hover:bg-fg/[0.02]"
        >
          <IconFile size={15} className="mx-0.5 shrink-0 text-ghost" />
          <span className="min-w-0 truncate font-mono text-xs text-fg">~/{path}</span>
          {label ? <span className="shrink-0 text-xs text-faint max-sm:hidden">{label}</span> : null}
          <IconChevron size={13} className={cx("ml-auto shrink-0 text-faint transition-transform duration-150", open && "rotate-90")} />
        </button>
        <RemoveButton what={`~/${path}`} busy={busy} disabled={offline} title={offline ? NEEDS_HUB : undefined} onClick={onRemove} />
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
                <Button size="sm" variant="ghost" disabled={offline} title={offline ? NEEDS_HUB : undefined} onClick={() => setDraft(data.content ?? "")}>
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
