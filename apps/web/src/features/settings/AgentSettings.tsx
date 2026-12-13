// Settings → Agents: what each coding agent brings along into every chat: its login, config
// files (dotfiles), MCP servers and instructions. Stored encrypted on the Hub; the API only
// ever returns names, so this screen can add, replace and remove but never reveal.
import { useCallback, useEffect, useMemo, useState, type FormEvent, type ReactNode } from "react";
import type { AgentAccess, AgentConfigItem, HarnessKind, HarnessProfileMeta, UpdateAgentAccessRequest } from "../../bindings";
import { api, errorMessage } from "../../api/client";
import { Button, cx, ErrorLine, Field, IconButton, Input, Modal, Skeleton, Spinner, Textarea } from "../../components/ui";
import { Picker } from "../../components/Popover";
import { IconAlert, IconCheck, IconChevron, IconFile, IconFolder, IconKey, IconPlus, IconTrash } from "../../components/icons";
import { harnessLabel } from "../../lib/format";
import { loadNodes, notify, useApp } from "../../store/app";

type Login = { env: string; label: string; help: ReactNode };

const Cmd = ({ children }: { children: string }) => <code className="rounded-[4px] bg-white/[0.06] px-1 font-mono text-[0.92em] text-fg">{children}</code>;

const LOGINS: Partial<Record<HarnessKind, Login[]>> = {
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
  codex: [{ env: "OPENAI_API_KEY", label: "OpenAI API key", help: "To use a ChatGPT plan instead, copy the Login file from a computer where Codex is signed in." }],
  gemini: [{ env: "GEMINI_API_KEY", label: "Gemini API key", help: "From Google AI Studio." }],
};

const AGENTS: HarnessKind[] = ["claude_code", "codex", "antigravity", "gemini", "ollama", "llama_cpp", "lm_studio"];
const plural = (n: number, one: string, many = `${one}s`) => `${n} ${n === 1 ? one : many}`;

export function AgentSettings() {
  const [access, setAccess] = useState<AgentAccess[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [open, setOpen] = useState<HarnessKind | null>("claude_code");

  const load = useCallback(() => {
    api.listAgentAccess().then(
      (a) => {
        setAccess(a);
        setError(null);
      },
      (e) => setError(errorMessage(e)),
    );
  }, []);
  useEffect(load, [load]);

  if (error) return <BrokenStore error={error} onFixed={load} />;
  if (!access) return <Skeleton className="h-64 rounded-xl" />;

  return (
    <>
      <div className="mb-5 max-w-xl text-sm leading-relaxed text-pretty text-muted">
        <p>
          Set an agent up once and every new chat starts with it. <span className="text-fg">Logins and variables</span> go to all nodes.{" "}
          <span className="text-fg">Files</span> only go into sandboxes; on your own computers agents keep using the files already there.
        </p>
      </div>
      <ul className="divide-y divide-line overflow-hidden rounded-xl border border-line bg-surface" aria-label="Agents">
        {AGENTS.map((h) => {
          const a = access.find((x) => x.harness === h);
          return a ? (
            <AgentRow
              key={h}
              access={a}
              open={open === h}
              onToggle={() => setOpen((o) => (o === h ? null : h))}
              // A profile can be shared by several agents, so reload all of them.
              onChanged={load}
            />
          ) : null;
        })}
      </ul>
      <p className="mt-3 text-xs leading-relaxed text-faint">
        Stored encrypted on the Hub and never shown again. Changes apply to chats started from now on.
      </p>
    </>
  );
}

function summary(a: AgentAccess): string {
  const logins = LOGINS[a.harness] ?? [];
  const parts: string[] = [];
  const login = logins.find((l) => a.env.includes(l.env));
  if (login) parts.push(login.label);
  const vars = a.env.filter((e) => !logins.some((l) => l.env === e)).length;
  if (vars) parts.push(plural(vars, "variable"));
  if (a.files.length) parts.push(plural(a.files.length, "file"));
  if (a.mcp_servers.length) parts.push(plural(a.mcp_servers.length, "MCP server"));
  if (a.instructions) parts.push("instructions");
  return parts.join(", ");
}

type Dialog = { kind: "login"; login: Login } | { kind: "var" } | { kind: "import" } | { kind: "file" } | { kind: "mcp" };

function AgentRow({ access: a, open, onToggle, onChanged }: { access: AgentAccess; open: boolean; onToggle: () => void; onChanged: () => void }) {
  const [dialog, setDialog] = useState<Dialog | null>(null);
  const [busy, setBusy] = useState<string | null>(null);
  const logins = LOGINS[a.harness] ?? [];
  const name = harnessLabel(a.harness);
  const set = summary(a);
  const vars = a.env.filter((e) => !logins.some((l) => l.env === e));
  const id = `agent-${a.harness}`;

  const save = async (patch: UpdateAgentAccessRequest) => {
    await api.updateAgentAccess(a.harness, patch);
    onChanged();
  };
  const remove = async (key: string, patch: UpdateAgentAccessRequest) => {
    setBusy(key);
    try {
      await save(patch);
    } catch (e) {
      notify("error", errorMessage(e));
    } finally {
      setBusy(null);
    }
  };
  const closeDialog = () => setDialog(null);

  return (
    <li>
      <button
        type="button"
        aria-expanded={open}
        aria-controls={id}
        onClick={onToggle}
        className="flex w-full items-center gap-3 px-4 py-3 text-left transition-colors hover:bg-white/[0.02] focus-visible:bg-white/[0.04] focus-visible:shadow-none"
      >
        <IconChevron size={14} className={cx("shrink-0 text-faint transition-transform duration-150", open && "rotate-90")} />
        <span className="text-sm font-medium text-fg">{name}</span>
        <span className={cx("ml-auto min-w-0 truncate text-xs", set ? "text-muted" : "text-faint")}>{set || "Nothing set"}</span>
      </button>
      {open ? (
        <div id={id} className="px-4 pt-1 pb-5 pl-[42px]">
          {a.shared_with.length ? (
            <p className="mb-4 text-xs text-muted">Shared with {a.shared_with.map(harnessLabel).join(", ")}: changes here apply there too.</p>
          ) : null}

          {logins.length ? (
            <Part title="Login">
              {logins.map((l) => {
                const on = a.env.includes(l.env);
                return (
                  <Line
                    key={l.env}
                    icon={<IconKey size={14} />}
                    title={l.label}
                    note={on ? "Set" : undefined}
                    onRemove={on ? () => void remove(l.env, { env: { [l.env]: null } }) : undefined}
                    busy={busy === l.env}
                    action={
                      <Button size="xs" variant={on ? "ghost" : "secondary"} aria-label={`${on ? "Replace" : "Add"} ${l.label}`} onClick={() => setDialog({ kind: "login", login: l })}>
                        {on ? "Replace" : "Add"}
                      </Button>
                    }
                  />
                );
              })}
            </Part>
          ) : null}

          <Part
            title="Config files"
            empty={a.files.length ? undefined : "Settings, instructions, subagents and commands from your home directory."}
            actions={
              <>
                <Button size="xs" icon={<IconFolder size={12} />} onClick={() => setDialog({ kind: "import" })}>
                  Copy from a computer
                </Button>
                <Button size="xs" variant="ghost" icon={<IconPlus size={12} />} onClick={() => setDialog({ kind: "file" })}>
                  Write one
                </Button>
              </>
            }
          >
            {a.files.map((f) => (
              <Line key={f} icon={<IconFile size={14} />} title={`~/${f}`} mono busy={busy === f} onRemove={() => void remove(f, { files: { [f]: null } })} />
            ))}
          </Part>

          <Part
            title="MCP servers"
            empty={a.mcp_servers.length ? undefined : "Extra tools, available in every chat with this agent."}
            actions={
              <Button size="xs" variant="ghost" icon={<IconPlus size={12} />} onClick={() => setDialog({ kind: "mcp" })}>
                Add server
              </Button>
            }
          >
            {a.mcp_servers.map((m) => (
              <Line key={m} title={m} mono busy={busy === `mcp:${m}`} onRemove={() => void remove(`mcp:${m}`, { mcp_servers: { [m]: null } })} />
            ))}
          </Part>

          <Part
            title="Other variables"
            empty={vars.length ? undefined : "Environment variables for the agent and the commands it runs."}
            actions={
              <Button size="xs" variant="ghost" icon={<IconPlus size={12} />} onClick={() => setDialog({ kind: "var" })}>
                Add variable
              </Button>
            }
          >
            {vars.map((v) => (
              <Line key={v} title={v} mono busy={busy === v} onRemove={() => void remove(v, { env: { [v]: null } })} />
            ))}
          </Part>

          <Instructions key={a.updated_at ?? 0} value={a.instructions ?? ""} onSave={(instructions) => save({ instructions })} />
        </div>
      ) : null}

      {dialog?.kind === "login" ? (
        <EntryDialog
          title={dialog.login.label}
          description={dialog.login.help}
          valueLabel="Token or key"
          secret
          onSave={(_, v) => save({ env: { [dialog.login.env]: v.trim() } })}
          onClose={closeDialog}
        />
      ) : dialog?.kind === "var" ? (
        <EntryDialog title="Add variable" nameLabel="Name" namePlaceholder="MY_TOKEN" valueLabel="Value" secret onSave={(k, v) => save({ env: { [k]: v } })} onClose={closeDialog} />
      ) : dialog?.kind === "file" ? (
        <EntryDialog
          title="Write a config file"
          description="The path is relative to the home directory."
          nameLabel="Path"
          namePlaceholder=".claude/settings.json"
          valueLabel="Contents"
          multiline
          onSave={(k, v) => save({ files: { [k.replace(/^~?\//, "")]: v } })}
          onClose={closeDialog}
        />
      ) : dialog?.kind === "mcp" ? (
        <EntryDialog
          title="Add MCP server"
          nameLabel="Name"
          namePlaceholder="linear"
          valueLabel="Configuration (JSON)"
          valuePlaceholder={'{ "command": "npx", "args": ["-y", "some-mcp-server"] }'}
          multiline
          check={(v) => {
            try {
              const j: unknown = JSON.parse(v);
              return j && typeof j === "object" && !Array.isArray(j) ? null : "Must be a JSON object";
            } catch {
              return "Not valid JSON";
            }
          }}
          onSave={(k, v) => save({ mcp_servers: { [k]: JSON.parse(v) as unknown } })}
          onClose={closeDialog}
        />
      ) : dialog?.kind === "import" ? (
        <ImportDialog access={a} onDone={onChanged} onClose={closeDialog} />
      ) : null}
    </li>
  );
}

function Part({ title, empty, actions, children }: { title: string; empty?: string; actions?: ReactNode; children?: ReactNode }) {
  return (
    <section aria-label={title} className="mb-5">
      <div className="mb-1 flex min-h-6 flex-wrap items-center justify-between gap-2">
        <h3 className="text-xs font-medium text-muted">{title}</h3>
        {actions ? <div className="flex items-center gap-1">{actions}</div> : null}
      </div>
      {empty ? <p className="text-xs text-faint">{empty}</p> : <ul>{children}</ul>}
    </section>
  );
}

function Line({
  icon,
  title,
  note,
  mono,
  action,
  busy,
  onRemove,
}: {
  icon?: ReactNode;
  title: string;
  note?: string;
  mono?: boolean;
  action?: ReactNode;
  busy?: boolean;
  onRemove?: () => void;
}) {
  return (
    <li className="flex min-h-9 items-center gap-2.5 border-b border-line-soft last:border-b-0">
      {icon ? <span className="shrink-0 text-faint">{icon}</span> : null}
      <span className={cx("min-w-0 truncate text-fg", mono ? "font-mono text-xs" : "text-sm")}>{title}</span>
      {note ? (
        <span className="inline-flex items-center gap-1 text-xs text-ok">
          <IconCheck size={12} />
          {note}
        </span>
      ) : null}
      <span className="ml-auto flex shrink-0 items-center gap-1">
        {action}
        {onRemove ? (
          <IconButton label={`Remove ${title}`} tooltip={false} size="xs" disabled={busy} onClick={onRemove}>
            {busy ? <Spinner size={11} /> : <IconTrash size={13} />}
          </IconButton>
        ) : null}
      </span>
    </li>
  );
}

function Instructions({ value, onSave }: { value: string; onSave: (v: string) => Promise<void> }) {
  const [text, setText] = useState(value);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  return (
    <section aria-label="Instructions">
      <h3 className="mb-1.5 text-xs font-medium text-muted">Instructions</h3>
      <Textarea aria-label="Instructions" placeholder="Told to the agent in every chat, on every project." value={text} onChange={(e) => setText(e.target.value)} />
      <ErrorLine error={error} />
      {text !== value ? (
        <div className="mt-2 flex justify-end gap-1.5">
          <Button size="sm" variant="ghost" onClick={() => setText(value)}>
            Discard
          </Button>
          <Button
            size="sm"
            variant="primary"
            busy={busy}
            onClick={async () => {
              setBusy(true);
              setError(null);
              try {
                await onSave(text);
              } catch (e) {
                setError(errorMessage(e));
              } finally {
                setBusy(false);
              }
            }}
          >
            Save instructions
          </Button>
        </div>
      ) : null}
    </section>
  );
}

/** Add or replace one named value. */
function EntryDialog({
  title,
  description,
  nameLabel,
  namePlaceholder,
  valueLabel,
  valuePlaceholder,
  secret,
  multiline,
  check,
  onSave,
  onClose,
}: {
  title: string;
  description?: ReactNode;
  nameLabel?: string;
  namePlaceholder?: string;
  valueLabel: string;
  valuePlaceholder?: string;
  secret?: boolean;
  multiline?: boolean;
  check?: (value: string) => string | null;
  onSave: (name: string, value: string) => Promise<void>;
  onClose: () => void;
}) {
  const [name, setName] = useState("");
  const [value, setValue] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const invalid = value.trim() && check ? check(value) : null;
  const ready = !!value.trim() && (!nameLabel || !!name.trim()) && !invalid;

  const submit = async (e: FormEvent) => {
    e.preventDefault();
    if (!ready || busy) return;
    setBusy(true);
    setError(null);
    try {
      await onSave(name.trim(), value);
      onClose();
    } catch (err) {
      setError(errorMessage(err));
      setBusy(false);
    }
  };
  return (
    <Modal
      title={title}
      description={description}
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
        {nameLabel ? (
          <Field label={nameLabel}>
            {(id) => (
              <Input id={id} autoFocus className="font-mono text-xs" placeholder={namePlaceholder} value={name} onChange={(e) => setName(e.target.value)} spellCheck={false} autoComplete="off" />
            )}
          </Field>
        ) : null}
        <Field label={valueLabel} error={invalid} className="mb-0">
          {(id) =>
            multiline ? (
              <Textarea id={id} className="min-h-40 font-mono text-xs" placeholder={valuePlaceholder} value={value} onChange={(e) => setValue(e.target.value)} spellCheck={false} />
            ) : (
              <Input
                id={id}
                autoFocus={!nameLabel}
                type={secret ? "password" : "text"}
                autoComplete="off"
                className="font-mono text-xs"
                placeholder={valuePlaceholder}
                value={value}
                onChange={(e) => setValue(e.target.value)}
                spellCheck={false}
              />
            )
          }
        </Field>
      </form>
    </Modal>
  );
}

/** Copy the agent's dotfiles from one of the user's computers to the Hub. */
function ImportDialog({ access: a, onDone, onClose }: { access: AgentAccess; onDone: () => void; onClose: () => void }) {
  const nodes = useApp((s) => s.nodes);
  const [picked, setPicked] = useState<string | null>(null);
  const [items, setItems] = useState<AgentConfigItem[] | null>(null);
  const [paths, setPaths] = useState<Set<string>>(new Set());
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    loadNodes().catch((e) => setError(errorMessage(e)));
  }, []);
  const hosts = useMemo(() => (nodes ?? []).filter((n) => n.isolation_tier === "host" && n.capabilities.runner && n.status === "online"), [nodes]);
  const node = hosts.find((n) => n.id === picked) ?? hosts[0];

  useEffect(() => {
    if (!node) return;
    let stale = false;
    setItems(null);
    setError(null);
    api.nodeAgentConfig(node.id).then(
      (all) => {
        if (stale) return;
        const mine = all.filter((i) => i.harness === a.harness);
        setItems(mine);
        // Logins are a deliberate choice: copying one can sign the original computer out.
        setPaths(new Set(mine.filter((i) => !i.secret).map((i) => i.path)));
      },
      (e) => !stale && setError(errorMessage(e)),
    );
    return () => {
      stale = true;
    };
  }, [node?.id, a.harness]);

  const toggle = (p: string) =>
    setPaths((s) => {
      const n = new Set(s);
      if (!n.delete(p)) n.add(p);
      return n;
    });
  const submit = async () => {
    if (!node) return;
    setBusy(true);
    setError(null);
    try {
      await api.importAgentConfig(node.id, { harness: a.harness, paths: [...paths] });
      notify("info", `Copied ${plural(paths.size, "file")} for ${harnessLabel(a.harness)}`);
      onDone();
      onClose();
    } catch (e) {
      setError(errorMessage(e));
      setBusy(false);
    }
  };
  const loginPicked = items?.some((i) => i.secret && paths.has(i.path));

  return (
    <Modal
      title={`Copy ${harnessLabel(a.harness)} files`}
      description="Copies them once, encrypted, to the Hub. Sandboxes get them in their home directory."
      onClose={onClose}
      footer={
        <>
          <Button variant="ghost" onClick={onClose}>
            Cancel
          </Button>
          <Button variant="primary" busy={busy} disabled={!paths.size} onClick={() => void submit()}>
            Copy {paths.size ? plural(paths.size, "file") : "files"}
          </Button>
        </>
      }
    >
      <ErrorLine error={error} />
      {nodes && !hosts.length ? (
        <p className="text-sm text-muted">None of your computers is online.</p>
      ) : (
        <>
          {hosts.length > 1 && node ? (
            <Picker label="Computer" variant="field" className="mb-3 w-full" value={node.id} options={hosts.map((n) => ({ value: n.id as string, label: n.name }))} onChange={setPicked} />
          ) : node ? (
            <p className="mb-2 text-xs text-muted">
              Found on <span className="text-fg">{node.name}</span>
            </p>
          ) : null}
          {!items ? (
            error ? null : <Skeleton className="h-24 rounded-lg" />
          ) : !items.length ? (
            <p className="text-sm text-muted">No {harnessLabel(a.harness)} files there.</p>
          ) : (
            <ul className="divide-y divide-line-soft rounded-lg bg-black/20 ring-1 ring-inset ring-line">
              {items.map((i) => (
                <li key={i.path}>
                  <label className="flex min-h-9 cursor-pointer items-center gap-2.5 px-3 py-1.5 hover:bg-white/[0.02]">
                    <input type="checkbox" checked={paths.has(i.path)} onChange={() => toggle(i.path)} className="size-3.5 accent-[var(--color-accent)]" />
                    <span className="min-w-0 flex-1 truncate font-mono text-xs text-fg">~/{i.path}</span>
                    <span className={cx("shrink-0 text-xs", i.secret ? "text-warn" : "text-faint")}>
                      {i.label}
                      {a.files.includes(i.path) ? ", replaces" : ""}
                    </span>
                  </label>
                </li>
              ))}
            </ul>
          )}
          {loginPicked ? (
            <p className="mt-3 flex items-start gap-2 text-xs leading-relaxed text-warn">
              <IconAlert size={14} className="mt-0.5 shrink-0" />
              <span>
                A copied login is refreshed separately on each machine, which can sign this computer out.
                {a.harness === "claude_code" ? " A subscription token (under Login) doesn't have that problem." : ""}
              </span>
            </p>
          ) : null}
        </>
      )}
    </Modal>
  );
}

/** The stored setup can't be read (typically the Hub's secret key changed): offer a way out. */
function BrokenStore({ error, onFixed }: { error: string; onFixed: () => void }) {
  const [profiles, setProfiles] = useState<HarnessProfileMeta[]>([]);
  useEffect(() => {
    api.listHarnessProfiles().then(setProfiles, () => {});
  }, []);
  return (
    <>
      <ErrorLine error={error} />
      {profiles.length ? (
        <ul className="divide-y divide-line rounded-xl border border-line bg-surface px-4" aria-label="Stored setups">
          {profiles.map((p) => (
            <Line
              key={p.id}
              icon={<IconKey size={14} />}
              title={p.name}
              onRemove={() =>
                void api.deleteHarnessProfile(p.id).then(
                  () => {
                    setProfiles((l) => l.filter((x) => x.id !== p.id));
                    onFixed();
                  },
                  (e) => notify("error", errorMessage(e)),
                )
              }
            />
          ))}
        </ul>
      ) : (
        <Button onClick={onFixed}>Try again</Button>
      )}
    </>
  );
}
