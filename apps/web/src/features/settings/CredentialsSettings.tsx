// Settings → Credentials (`#/settings/credentials`): logins the user keeps for agents and their
// tools (gh, wrangler, gcloud, npm, ..., and the agents' own logins). Values go to the Hub and
// never come back; a row lists the names of its variables and files, where it may go, and which
// chats have it. "Use my login" copies it from a computer after showing it masked.
import { useCallback, useEffect, useMemo, useState } from "react";
import type { Credential, CredentialCheck, CredentialPolicy, CredentialPreset, LoginPreview, Node, SaveCredentialRequest } from "../../bindings";
import { api, errorMessage } from "../../api/client";
import { NEEDS_HUB, onHubBack, useHubLink } from "../../api/hub";
import { Button, ErrorLine, Menu, Modal, Skeleton } from "../../components/ui";
import { Checkbox, FieldRow, FormActions, KeyValueList, RadioCards, Select, SwitchRow, TextArea, TextField, type KeyValue } from "../../components/form";
import { loadNodes, loadProjects, notify, useApp } from "../../store/app";
import { relativeTime } from "../../lib/format";
import { SectionHead } from "./parts";

type Source = "mine" | "typed";
type FileRow = { path: string; text: string };
type Draft = {
  id: string | null;
  tool: string | null;
  name: string;
  policy: CredentialPolicy;
  computers: boolean;
  sandboxes: boolean;
  allProjects: boolean;
  projects: string[];
  check: string;
  source: Source;
  node: string | null;
  path: string;
  env: KeyValue[];
  files: FileRow[];
  /** Names stored before: kept unless removed. */
  keptEnv: string[];
  keptFiles: string[];
};

const POLICY: { value: CredentialPolicy; title: string; description: string }[] = [
  { value: "ask", title: "Ask me", description: "The chat shows a request; nothing is handed out until you allow it." },
  { value: "auto", title: "Give it", description: "Chats that may have it get it from the start, without asking." },
];

function fresh(p: CredentialPreset | null, nodes: Node[]): Draft {
  const isAgent = (p?.agents.length ?? 0) > 0;
  return {
    id: null,
    tool: p?.id ?? null,
    name: p?.name ?? "",
    policy: isAgent ? "auto" : "ask",
    computers: !isAgent,
    sandboxes: isAgent,
    allProjects: true,
    projects: [],
    check: p?.check ?? "",
    source: p?.reads ? "mine" : "typed",
    node: nodes[0]?.id ?? null,
    path: "",
    env: (p?.vars ?? []).map((key) => ({ key, value: "" })),
    files: [],
    keptEnv: [],
    keptFiles: [],
  };
}

function editing(c: Credential): Draft {
  return {
    id: c.id,
    tool: c.tool,
    name: c.name,
    policy: c.policy,
    computers: c.computers,
    sandboxes: c.sandboxes,
    allProjects: c.projects == null,
    projects: c.projects ?? [],
    check: c.check ?? "",
    source: "typed",
    node: null,
    path: "",
    env: [],
    files: [],
    keptEnv: c.env,
    keptFiles: c.files,
  };
}

/** Body for create/update. Stored values not named again stay; removed names become `null`. */
export function saveRequest(d: Draft, before: Credential | null): SaveCredentialRequest {
  const env: Record<string, string | null> = {};
  const files: Record<string, string | null> = {};
  if (d.source === "typed") {
    for (const k of before?.env ?? []) if (!d.keptEnv.includes(k)) env[k] = null;
    for (const f of before?.files ?? []) if (!d.keptFiles.includes(f)) files[f] = null;
    for (const r of d.env) if (r.key.trim() && r.value !== "") env[r.key.trim()] = r.value;
    for (const r of d.files) if (r.path.trim() && r.text !== "") files[r.path.trim().replace(/^~\//, "")] = r.text;
  }
  return {
    name: d.name.trim(),
    tool: d.tool ?? "custom",
    policy: d.policy,
    computers: d.computers,
    sandboxes: d.sandboxes,
    projects: d.allProjects ? null : d.projects,
    check: d.check.trim() || null,
    env,
    files,
    from_node: d.source === "mine" ? d.node : null,
    path: d.source === "mine" && d.path.trim() ? d.path.trim() : null,
  };
}

export function CredentialsSettings() {
  const offline = useHubLink().state === "offline";
  const projects = useApp((s) => s.projects);
  const allNodes = useApp((s) => s.nodes);
  const [list, setList] = useState<Credential[] | null>(null);
  const [presets, setPresets] = useState<CredentialPreset[]>([]);
  const [error, setError] = useState<string | null>(null);
  const [draft, setDraft] = useState<Draft | null>(null);
  const [checks, setChecks] = useState<Record<string, CredentialCheck | "busy">>({});
  const [open, setOpen] = useState<string | null>(null);
  const [removing, setRemoving] = useState<{ c: Credential; all: boolean } | null>(null);

  // "Use my login" reads from a computer that runs chats.
  const computers = useMemo(
    () => (allNodes ?? []).filter((n) => n.isolation_tier === "host" && n.status === "online" && n.capabilities.runner),
    [allNodes],
  );

  const load = useCallback(
    () =>
      api.listCredentials().then(
        (c) => {
          setList(c);
          setError(null);
        },
        (e) => setError(errorMessage(e)),
      ),
    [],
  );
  const loadAll = useCallback(() => {
    void load();
    api.credentialPresets().then(setPresets, (e) => setError(errorMessage(e)));
    void loadProjects().catch(() => {});
    void loadNodes().catch(() => {});
  }, [load]);
  useEffect(() => {
    loadAll();
    return onHubBack(loadAll);
  }, [loadAll]);

  const presetOf = (tool: string | null) => presets.find((p) => p.id === tool) ?? null;

  const check = async (c: Credential) => {
    setChecks((x) => ({ ...x, [c.id]: "busy" }));
    try {
      const r = await api.checkCredential(c.id, null);
      setChecks((x) => ({ ...x, [c.id]: r }));
    } catch (e) {
      setChecks((x) => ({ ...x, [c.id]: { node_name: "", ok: false, output: errorMessage(e) } }));
    }
  };

  const remove = async () => {
    if (!removing) return;
    try {
      if (removing.all) {
        await api.removeCredentialEverywhere(removing.c.id);
        notify("info", `${removing.c.name} taken back from every chat`);
      } else {
        await api.deleteCredential(removing.c.id);
      }
      await load();
    } catch (e) {
      setError(errorMessage(e));
    } finally {
      setRemoving(null);
    }
  };

  const agents = presets.filter((p) => p.agents.length > 0);
  const tools = presets.filter((p) => p.agents.length === 0);

  return (
    <section aria-label="Credentials" data-setting="credentials.list">
      <SectionHead
        title="Credentials"
        description={
          <>
            Encrypted logins delivered into RAM-backed chat folders (never written to your computer's <code>$HOME</code>). Agent logins start
            automatically in sandboxes; tool tokens (<code>gh</code>, <code>wrangler</code>, <code>npm</code>, deploy keys) ask by default. For PRs and
            CI on the Hub, use{" "}
            <a className="underline" href="#/settings/hub?at=hub.git_hosts">
              Git hosts under Hub
            </a>
            .
          </>
        }
        actions={
          <Button variant="primary" disabled={offline} title={offline ? NEEDS_HUB : undefined} onClick={() => setDraft(fresh(null, computers))}>
            Add credential
          </Button>
        }
      />
      <ErrorLine error={error} />
      {list === null ? (
        <ul className="divide-y divide-line border-y border-line">
          <li className="py-3">
            <Skeleton className="h-4 w-64 rounded" />
          </li>
        </ul>
      ) : list.length === 0 ? (
        <ul className="divide-y divide-line border-y border-line">
          <li className="py-3 text-xs text-muted">None yet. Add an agent login for sandboxes, or a tool token (`gh`, `wrangler`, `npm`, deploy key).</li>
        </ul>
      ) : (
        <div className="space-y-8">
          {[
            {
              key: "agents",
              title: "Agent logins",
              hint: "Required to run agents inside sandboxes. Delivered automatically at chat start; computers keep using their own local logins unless enabled here.",
              items: list.filter((c) => (presetOf(c.tool)?.agents.length ?? 0) > 0),
            },
            {
              key: "tools",
              title: "Tool & service credentials",
              hint: "Tokens and keys for tools agents run (gh, wrangler, npm, gcloud, deploy keys). Ask by default via request_credential.",
              items: list.filter((c) => (presetOf(c.tool)?.agents.length ?? 0) === 0),
            },
          ]
            .filter((g) => g.items.length > 0)
            .map((group) => (
              <div key={group.key}>
                <div className="mb-2">
                  <h3 className="text-xs font-medium text-fg">{group.title}</h3>
                  <p className="text-xs text-muted">{group.hint}</p>
                </div>
                <ul className="divide-y divide-line border-y border-line">
                  {group.items.map((c) => {
                    const p = presetOf(c.tool);
                    const r = checks[c.id];
                    const given = c.uses.filter((u) => u.state === "given");
                    const what = [...c.env, ...c.files.map((f) => `~/${f}`)];
                    const policy = p?.agents.length ? "Always" : c.policy === "ask" ? "Asks you" : "Given";
                    const scope = c.computers && c.sandboxes ? "everywhere" : c.computers ? "computers" : "sandboxes";
                    return (
                      <li key={c.id} className="py-3">
                        <div className="flex items-start gap-3">
                          <div className="min-w-0 flex-1">
                            <div className="flex flex-wrap items-baseline gap-x-2.5 gap-y-0.5">
                              <span className="min-w-0 truncate text-sm font-medium text-fg">{c.name}</span>
                              <span className="text-xs text-muted">{p?.label ?? c.tool}</span>
                            </div>
                            <div className="mt-1 flex flex-wrap items-baseline gap-x-3 gap-y-0.5 text-xs">
                              <span className="min-w-0 truncate font-mono text-fg" title={what.join(", ")}>
                                {what.join(", ") || "Nothing stored"}
                              </span>
                              <span className="shrink-0 text-muted">
                                {policy}, {scope}
                              </span>
                            </div>
                          </div>
                          <span className="flex shrink-0 items-center gap-1">
                            <Button
                              size="sm"
                              busy={r === "busy"}
                              disabled={!c.check || offline}
                              title={offline ? NEEDS_HUB : c.check ? c.check : "No check command"}
                              onClick={() => void check(c)}
                            >
                              Check
                            </Button>
                            <Button size="sm" variant="ghost" aria-expanded={open === c.id} onClick={() => setOpen(open === c.id ? null : c.id)}>
                              {given.length ? `In ${given.length} chat${given.length === 1 ? "" : "s"}` : "Where"}
                            </Button>
                            <Menu
                              label={`More for ${c.name}`}
                              items={[
                                { label: "Change", disabled: offline, onSelect: () => setDraft(editing(c)) },
                                "separator",
                                { label: "Delete", danger: true, disabled: offline, onSelect: () => setRemoving({ c, all: false }) },
                              ]}
                            />
                          </span>
                        </div>
                        {c.read_from ? (
                          <p className="mt-0.5 text-2xs text-faint">
                            Copied from {c.read_from}
                            {c.read_at ? ` ${relativeTime(c.read_at)}` : ""}
                          </p>
                        ) : null}
                        {r && r !== "busy" ? (
                          <pre role="status" className={r.ok ? "mt-1 font-mono text-2xs whitespace-pre-wrap text-muted" : "mt-1 font-mono text-2xs whitespace-pre-wrap text-err"}>
                            {r.ok ? "Works" : "Doesn't work"}
                            {r.node_name ? ` on ${r.node_name}` : ""}
                            {r.output ? `\n${r.output}` : ""}
                          </pre>
                        ) : null}
                        {open === c.id ? <Uses c={c} offline={offline} onRemoveAll={() => setRemoving({ c, all: true })} /> : null}
                      </li>
                    );
                  })}
                </ul>
              </div>
            ))}
        </div>
      )}

      {draft ? (
        <Editor
          draft={draft}
          setDraft={setDraft}
          before={list?.find((c) => c.id === draft.id) ?? null}
          agents={agents}
          tools={tools}
          preset={presetOf(draft.tool)}
          computers={computers}
          projects={projects ?? []}
          onSaved={async (c) => {
            setDraft(null);
            await load();
            notify("info", `${c.name} saved`);
          }}
        />
      ) : null}

      {removing ? (
        <Modal
          title={removing.all ? `Take ${removing.c.name} back from every chat?` : `Delete ${removing.c.name}?`}
          description={
            removing.all
              ? "Its files and variables are removed from every chat that has it, now on nodes that are online, otherwise when the chat ends there. An agent may have copied it: if that matters, revoke it where it was made."
              : "It is taken back from every chat first, then deleted from the Hub."
          }
          onClose={() => setRemoving(null)}
          footer={
            <>
              <Button onClick={() => setRemoving(null)}>Cancel</Button>
              <Button variant="danger" onClick={() => void remove()}>
                {removing.all ? "Remove everywhere" : "Delete"}
              </Button>
            </>
          }
        >
          {presetOf(removing.c.tool)?.revoke_url ? (
            <p className="text-xs text-muted">
              Revoke it at{" "}
              <a className="underline" href={presetOf(removing.c.tool)!.revoke_url!} target="_blank" rel="noreferrer">
                {presetOf(removing.c.tool)!.revoke_url}
              </a>
            </p>
          ) : null}
        </Modal>
      ) : null}
    </section>
  );
}

function Uses({ c, offline, onRemoveAll }: { c: Credential; offline: boolean; onRemoveAll: () => void }) {
  const STATE: Record<string, string> = { asked: "Asked, not answered", given: "Has it", denied: "Denied", removed: "Taken back" };
  return (
    <div className="mt-2 border-l border-line pl-3" aria-label={`Where ${c.name} is`}>
      {c.uses.length === 0 ? (
        <p className="text-xs text-muted">No chat has asked for it yet.</p>
      ) : (
        <ul className="space-y-1">
          {c.uses.map((u) => (
            <li key={u.request_id} className="flex flex-wrap gap-x-3 text-xs">
              <a className="min-w-0 truncate text-fg underline-offset-2 hover:underline" href={`#/blocks/${u.block_id}`}>
                {u.chat}
              </a>
              <span className="text-muted">{u.node ?? "no node"}</span>
              <span className={u.state === "given" ? "text-fg" : "text-muted"}>{STATE[u.state] ?? u.state}</span>
              <span className="text-faint">{relativeTime(u.at)}</span>
              {u.reason ? <span className="basis-full text-faint">“{u.reason}”</span> : null}
            </li>
          ))}
        </ul>
      )}
      <Button
        size="sm"
        variant="danger"
        className="mt-2"
        disabled={offline || !c.uses.some((u) => u.state === "given" || u.state === "asked")}
        title={offline ? NEEDS_HUB : undefined}
        onClick={onRemoveAll}
      >
        Remove everywhere
      </Button>
    </div>
  );
}

function Editor({
  draft: d,
  setDraft,
  before,
  agents,
  tools,
  preset,
  computers,
  projects,
  onSaved,
}: {
  draft: Draft;
  setDraft: (f: (d: Draft | null) => Draft | null) => void;
  before: Credential | null;
  agents: CredentialPreset[];
  tools: CredentialPreset[];
  preset: CredentialPreset | null;
  computers: Node[];
  projects: { id: string; name: string }[];
  onSaved: (c: Credential) => Promise<void>;
}) {
  const [error, setError] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);
  const [preview, setPreview] = useState<LoginPreview | "busy" | null>(null);
  const set = (patch: Partial<Draft>) => setDraft((x) => (x ? { ...x, ...patch } : x));
  const isAgent = !!preset?.agents.length;
  const canRead = !!preset?.reads;

  const look = async () => {
    if (!d.tool || !d.node) return;
    setPreview("busy");
    setError(null);
    try {
      setPreview(await api.previewLogin(d.tool, d.node, d.path.trim() || undefined));
    } catch (e) {
      setPreview(null);
      setError(errorMessage(e));
    }
  };

  const typedSomething = d.env.some((r) => r.key.trim() && r.value) || d.files.some((r) => r.path.trim() && r.text) || d.keptEnv.length + d.keptFiles.length > 0;
  const previewHasValues = preview && preview !== "busy" && (Object.keys(preview.env).length > 0 || Object.keys(preview.files).length > 0);
  const ready =
    !!d.tool &&
    d.name.trim() !== "" &&
    (d.computers || d.sandboxes) &&
    (d.allProjects || d.projects.length > 0) &&
    (d.source === "mine" ? !!d.node && !!previewHasValues : typedSomething);

  const save = async () => {
    setSaving(true);
    setError(null);
    try {
      const req = saveRequest(d, before);
      const c = d.id ? await api.updateCredential(d.id, req) : await api.createCredential(req);
      await onSaved(c);
    } catch (e) {
      setError(errorMessage(e));
    } finally {
      setSaving(false);
    }
  };

  return (
    <Modal
      size="lg"
      title={d.id ? `Change ${before?.name ?? d.name}` : "Add a credential"}
      onClose={() => setDraft(() => null)}
      footer={
        <FormActions status={error ? <span className="text-err">{error}</span> : null}>
          <Button onClick={() => setDraft(() => null)}>Cancel</Button>
          <Button variant="primary" busy={saving} disabled={!ready} onClick={() => void save()}>
            Save
          </Button>
        </FormActions>
      }
    >
      <div className="divide-y divide-line">
        <FieldRow label="Tool" hint={preset?.careful ?? (isAgent ? "The agent's own login. Its chats always get it, where it is allowed." : undefined)}>
          <Select<string>
            label="Tool"
            searchable
            value={d.tool}
            disabled={!!d.id}
            options={[...tools, ...agents].map((p) => ({ value: p.id, label: p.label }))}
            onChange={(tool) => {
              const p = [...tools, ...agents].find((x) => x.id === tool) ?? null;
              setPreview(null);
              setDraft((x) => (x ? { ...fresh(p, computers), name: x.name && x.tool ? x.name : (p?.name ?? "") } : x));
            }}
          />
        </FieldRow>
        <FieldRow label="Name" hint="What agents ask for.">
          <TextField value={d.name} placeholder="GitHub" onValue={(name) => set({ name })} />
        </FieldRow>
        {d.tool ? (
          <FieldRow group label="Values" hint={d.id ? "Stored values are kept; type only what changes." : undefined}>
            <RadioCards<Source>
              label="Where the values come from"
              columns={2}
              value={d.source}
              onChange={(source) => set({ source })}
              options={[
                { value: "mine", title: "Use my login", description: preset?.reads ? `Copies ${preset.reads} from a computer.` : "Nothing to read for this tool.", disabled: !canRead },
                { value: "typed", title: "Type them", description: "Paste a token or a file." },
              ]}
            />
          </FieldRow>
        ) : null}
        {d.tool && d.source === "mine" ? (
          <>
            <FieldRow label="From" hint="A computer of yours that is online. You see it masked before anything is saved.">
              <Select<string>
                label="Computer"
                value={d.node}
                placeholder={computers.length ? "Pick a computer" : "No computer online"}
                options={computers.map((n) => ({ value: n.id, label: n.name }))}
                onChange={(node) => {
                  setPreview(null);
                  set({ node });
                }}
              />
            </FieldRow>
            {preset?.named_file ? (
              <FieldRow label="File" hint={d.tool === "ssh" ? "A private key in ~/.ssh, e.g. deploy_key." : "A file in your home directory, e.g. ~/.config/tool/token."}>
                <TextField mono value={d.path} onValue={(path) => set({ path })} />
              </FieldRow>
            ) : null}
            <FieldRow group label="Preview">
              <div>
                <Button size="sm" busy={preview === "busy"} disabled={!d.node || (preset?.named_file && !d.path.trim())} onClick={() => void look()}>
                  Show what would be copied
                </Button>
                {preview && preview !== "busy" ? <PreviewView p={preview} /> : null}
              </div>
            </FieldRow>
          </>
        ) : null}
        {d.tool && d.source === "typed" ? (
          <>
            {d.keptEnv.length + d.keptFiles.length > 0 ? (
              <FieldRow group label="Stored">
                <ul className="space-y-1">
                  {[...d.keptEnv.map((k) => ({ k, file: false })), ...d.keptFiles.map((k) => ({ k: `~/${k}`, file: true, raw: k }))].map((x) => (
                    <li key={x.k} className="flex items-center gap-2 text-xs">
                      <span className="font-mono text-fg">{x.k}</span>
                      <span className="text-faint">set</span>
                      <Button
                        size="sm"
                        variant="ghost"
                        onClick={() =>
                          x.file
                            ? set({ keptFiles: d.keptFiles.filter((f) => `~/${f}` !== x.k) })
                            : set({ keptEnv: d.keptEnv.filter((k) => k !== x.k) })
                        }
                      >
                        Remove
                      </Button>
                    </li>
                  ))}
                </ul>
              </FieldRow>
            ) : null}
            <FieldRow group label="Variables">
              <KeyValueList secret rows={d.env} onChange={(env) => set({ env })} keyPlaceholder="GH_TOKEN" addLabel="Add variable" />
            </FieldRow>
            <FieldRow group label="Files" hint="Path in a home directory and its content, e.g. ~/.config/gh/hosts.yml. Tools are pointed at it.">
              <div className="space-y-2">
                {d.files.map((f, i) => (
                  <div key={i} className="space-y-1">
                    <TextField
                      mono
                      aria-label="File path"
                      value={f.path}
                      placeholder="~/.config/gh/hosts.yml"
                      onValue={(path) => set({ files: d.files.map((x, j) => (j === i ? { ...x, path } : x)) })}
                    />
                    <TextArea mono aria-label="File content" rows={4} value={f.text} onValue={(text) => set({ files: d.files.map((x, j) => (j === i ? { ...x, text } : x)) })} />
                  </div>
                ))}
                <Button size="sm" onClick={() => set({ files: [...d.files, { path: "", text: "" }] })}>
                  Add file
                </Button>
              </div>
            </FieldRow>
          </>
        ) : null}
        {!isAgent ? (
          <FieldRow group label="When an agent asks">
            <RadioCards<CredentialPolicy> label="When an agent asks" columns={2} value={d.policy} onChange={(policy) => set({ policy })} options={POLICY} />
          </FieldRow>
        ) : null}
        <SwitchRow title="On computers" description="Chats on your own computers." checked={d.computers} onChange={(computers) => set({ computers })} />
        <SwitchRow
          title="In sandboxes"
          description="Agents there have full access, so they can copy it. Only for what may leave your computer."
          checked={d.sandboxes}
          onChange={(sandboxes) => set({ sandboxes })}
        />
        <FieldRow group label="Projects">
          <div className="space-y-1.5">
            <Checkbox label="Every project" checked={d.allProjects} onValue={(allProjects) => set({ allProjects })} />
            {!d.allProjects
              ? projects.map((p) => (
                  <Checkbox
                    key={p.id}
                    label={p.name}
                    checked={d.projects.includes(p.id)}
                    onValue={(on) => set({ projects: on ? [...d.projects, p.id] : d.projects.filter((x) => x !== p.id) })}
                  />
                ))
              : null}
          </div>
        </FieldRow>
        <FieldRow label="Check" hint="A command that says whether it works, run on a node with the credential.">
          <TextField mono value={d.check} placeholder="gh auth status" onValue={(check) => set({ check })} />
        </FieldRow>
      </div>
      <ErrorLine error={null} />
    </Modal>
  );
}

function PreviewView({ p }: { p: LoginPreview }) {
  const env = Object.entries(p.env);
  const files = Object.entries(p.files);
  return (
    <div className="mt-2 space-y-2 text-xs" aria-label="What would be copied">
      <p className="text-muted">From {p.node_name}, masked:</p>
      {p.note ? <p className="text-muted">{p.note}</p> : null}
      {env.map(([k, v]) => (
        <p key={k} className="font-mono">
          {k}={v}
        </p>
      ))}
      {files.map(([path, text]) => (
        <div key={path}>
          <p className="font-mono text-fg">~/{path}</p>
          <pre className="mt-0.5 max-h-40 overflow-auto font-mono text-2xs whitespace-pre-wrap text-muted">{text}</pre>
        </div>
      ))}
    </div>
  );
}
