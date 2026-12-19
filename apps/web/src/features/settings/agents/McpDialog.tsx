// Add or change MCP servers. Two ways in: paste whatever the server's docs say, or fill in a form.
// Either way the same server can go to several agents at once.
import { useMemo, useState, type FormEvent } from "react";
import type { AgentAccess, HarnessKind } from "../../../bindings";
import { api, errorMessage } from "../../../api/client";
import { AgentLogo } from "../../../components/AgentLogo";
import { Checkbox, CodeInput, Field, KeyValueList, keyValueErrors, RadioCards, SecretInput, Select, TextField, type KeyValue } from "../../../components/form";
import { Button, cx, ErrorLine, Modal, Segmented } from "../../../components/ui";
import { IconAlert, IconGlobe, IconTerminal } from "../../../components/icons";
import { harnessLabel } from "../../../lib/format";
import { notify } from "../../../store/app";
import { listed, plural } from "./compare";
import { addressOf, isMasked, isPlaceholder, joinCommand, missingValues, parseMcp, splitCommand, transportLabel, type McpConfig, type McpServer } from "./mcp";

export type McpStart = { name: string; config: McpConfig };

type Form = { name: string; kind: "local" | "remote"; command: string; url: string; transport: "http" | "sse"; env: KeyValue[]; headers: KeyValue[]; hidden: string[]; rest: Pick<McpConfig, "cwd" | "disabled"> };

const EMPTY: Form = { name: "", kind: "local", command: "", url: "", transport: "http", env: [], headers: [], hidden: [], rest: {} };
const pairs = (d: Record<string, string>): KeyValue[] => Object.entries(d).map(([key, value]) => ({ key, value: isMasked(value) ? "" : value }));
const masked = (d: Record<string, string>) => Object.keys(d).filter((k) => isMasked(d[k]));

function toForm({ name, config: c }: McpStart): Form {
  const rest = { ...(c.cwd && { cwd: c.cwd }), ...(c.disabled && { disabled: true }) };
  return "url" in c
    ? { ...EMPTY, name, kind: "remote", url: c.url, transport: c.type, headers: pairs(c.headers), hidden: masked(c.headers), rest }
    : { ...EMPTY, name, command: joinCommand([c.command, ...c.args]), env: pairs(c.env), hidden: masked(c.env), rest };
}
function fromForm(f: Form): McpConfig {
  const values = (rows: KeyValue[]) => Object.fromEntries(rows.filter((r) => r.key.trim()).map((r) => [r.key.trim(), r.value]));
  if (f.kind === "remote") return { type: f.transport, url: f.url.trim(), headers: values(f.headers), ...f.rest };
  const [command = "", ...args] = splitCommand(f.command);
  return { command, args, env: values(f.env), ...f.rest };
}

const HEADER = (k: string) => (/^[\w!#$%&'*+.^`|~-]+$/.test(k) ? null : "Not a valid header name");

function formProblem(f: Form): string | null {
  if (!f.name.trim()) return "name";
  if (f.kind === "remote" ? !/^https?:\/\/\S+$/.test(f.url.trim()) || isMasked(f.url) : !f.command.trim() || isMasked(f.command)) return "address";
  const rows = f.kind === "remote" ? f.headers : f.env;
  if (keyValueErrors(rows, f.kind === "remote" ? HEADER : undefined).some(Boolean)) return "values";
  return rows.some((r) => isMasked(r.value) || (f.hidden.includes(r.key.trim()) && !r.value)) ? "hidden" : null;
}

export function McpDialog({
  agents,
  harness,
  start,
  edit,
  preselect,
  onSaved,
  onClose,
}: {
  agents: AgentAccess[];
  harness: HarnessKind;
  /** Fill the form with this server. */
  start?: McpStart;
  /** `start` is stored already: saving replaces it (and renames it if the name changed). */
  edit?: boolean;
  preselect?: HarnessKind[];
  onSaved: (agents: HarnessKind[]) => void;
  onClose: () => void;
}) {
  const [way, setWay] = useState<"paste" | "form">(start ? "form" : "paste");
  const [pasted, setPasted] = useState("");
  const [names, setNames] = useState<Record<number, string>>({});
  const [skip, setSkip] = useState<Set<number>>(new Set());
  const [filled, setFilled] = useState<Record<string, string>>({});
  const [form, setForm] = useState<Form>(start ? toForm(start) : EMPTY);
  const [to, setTo] = useState<Set<HarnessKind>>(new Set(preselect ?? [harness]));
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const set = (p: Partial<Form>) => setForm((f) => ({ ...f, ...p }));

  const parsed = useMemo(() => parseMcp(pasted), [pasted]);
  /** Pasted servers with the names and missing values typed into the preview. */
  const found = parsed.servers.map((s, i): McpServer => {
    const fill = (d: Record<string, string>) => Object.fromEntries(Object.entries(d).map(([k, v]) => [k, filled[`${i}:${k}`] ?? v]));
    const c = s.config;
    return { ...s, name: names[i] ?? s.name, config: "url" in c ? { ...c, headers: fill(c.headers) } : { ...c, env: fill(c.env) } };
  });
  const chosen: McpStart[] = way === "form" ? [{ name: form.name.trim(), config: fromForm(form) }] : found.filter((_, i) => !skip.has(i));
  const targets = agents.filter((a) => to.has(a.harness));
  const unfinished = way === "paste" && chosen.some((s) => missingValues(s.config).length || isMasked(addressOf(s.config)));
  const sameName = chosen.some((s, i) => !s.name.trim() || chosen.findIndex((o) => o.name.trim() === s.name.trim()) !== i);
  const ready = targets.length > 0 && chosen.length > 0 && (way === "form" ? !formProblem(form) : !unfinished && !sameName);

  const submit = async (e: FormEvent) => {
    e.preventDefault();
    if (!ready || busy) return;
    setBusy(true);
    setError(null);
    const done: HarnessKind[] = [];
    try {
      for (const a of targets) {
        // Agents can share one setup; writing it once is enough.
        if (done.some((h) => a.shared_with.includes(h))) continue;
        const servers: Record<string, unknown> = Object.fromEntries(chosen.map((s) => [s.name.trim(), s.config]));
        if (edit && start && !(start.name in servers) && a.mcp_servers.includes(start.name)) servers[start.name] = null;
        await api.updateAgentAccess(a.harness, { mcp_servers: servers });
        done.push(a.harness);
      }
      notify("info", `${edit ? "Saved" : "Added"} ${chosen.length === 1 ? chosen[0].name : plural(chosen.length, "MCP server")} for ${listed(targets.map((a) => harnessLabel(a.harness)))}`);
      onSaved(done);
      onClose();
    } catch (err) {
      setError(`${done.length ? `Done for ${listed(done.map(harnessLabel))}, but then: ` : ""}${errorMessage(err)}`);
      if (done.length) onSaved(done);
      setBusy(false);
    }
  };

  const replaces = edit
    ? []
    : chosen.flatMap((s) => {
        const where = targets.filter((a) => a.mcp_servers.includes(s.name.trim())).map((a) => harnessLabel(a.harness));
        return where.length ? [`${s.name.trim()} in ${listed(where)}`] : [];
      });
  const count = chosen.length > 1 ? plural(chosen.length, "server") : "server";

  return (
    <Modal
      title={edit ? `Edit ${start?.name}` : start ? `Add ${start.name}` : "Add an MCP server"}
      description={edit ? undefined : "Gives an agent extra tools: an issue tracker, a browser, a database."}
      size="lg"
      onClose={onClose}
      footer={
        <>
          <Button variant="ghost" onClick={onClose}>
            Cancel
          </Button>
          <Button variant="primary" type="submit" form="mcp-form" busy={busy} disabled={!ready}>
            {edit ? "Save" : targets.length > 1 ? `Add ${count} to ${targets.length} agents` : `Add ${count}`}
          </Button>
        </>
      }
    >
      <form id="mcp-form" onSubmit={submit} className="pt-1">
        {!start ? (
          <Segmented
            label="How to add it"
            className="mb-4"
            value={way}
            onChange={(w) => {
              // Carry a pasted server over, so the form can finish what the paste started.
              if (w === "form" && found[0] && !form.name && !form.command && !form.url) setForm(toForm(found[0]));
              setWay(w);
            }}
            options={[
              { value: "paste", label: "Paste" },
              { value: "form", label: "Fill in" },
            ]}
          />
        ) : null}
        <ErrorLine error={error} />

        {way === "paste" ? (
          <>
            <Field
              label="From the server's docs"
              hint={pasted ? undefined : "JSON for Claude, Cursor or VS Code, TOML for Codex, or a “claude mcp add” command. A plain URL works too."}
              error={parsed.error}
            >
              <CodeInput
                autoFocus
                value={pasted}
                rows={6}
                maxHeight={240}
                placeholder={'{\n  "mcpServers": {\n    "linear": { "url": "https://mcp.linear.app/mcp" }\n  }\n}'}
                onChange={(v) => {
                  setPasted(v);
                  setNames({});
                  setSkip(new Set());
                  setFilled({});
                }}
              />
            </Field>
            {found.length ? (
              <section aria-label="What will be added" className="mb-4">
                <h3 className="mb-1.5 text-xs font-medium text-muted">What will be added</h3>
                <ul className="divide-y divide-line overflow-hidden rounded-lg bg-raised outline outline-line-strong -outline-offset-1">
                  {found.map((s, i) => (
                    <Preview
                      key={i}
                      server={s}
                      missing={missingValues(parsed.servers[i].config).map((m) => m.key)}
                      off={skip.has(i)}
                      onToggle={
                        found.length > 1
                          ? () =>
                              setSkip((old) => {
                                const n = new Set(old);
                                if (!n.delete(i)) n.add(i);
                                return n;
                              })
                          : undefined
                      }
                      onName={(name) => setNames((n) => ({ ...n, [i]: name }))}
                      value={(k) => filled[`${i}:${k}`] ?? ""}
                      onValue={(k, v) => setFilled((f) => ({ ...f, [`${i}:${k}`]: v }))}
                    />
                  ))}
                </ul>
              </section>
            ) : null}
          </>
        ) : (
          <ServerForm form={form} set={set} />
        )}

        <AgentChooser agents={agents} to={to} onChange={setTo} />
        {replaces.length ? (
          <p className="mt-3 flex items-start gap-2 text-xs text-warn">
            <IconAlert size={14} className="mt-px shrink-0" />
            Replaces {replaces.join("; ")}.
          </p>
        ) : null}
      </form>
    </Modal>
  );
}

function Preview({
  server: s,
  missing,
  off,
  onToggle,
  onName,
  value,
  onValue,
}: {
  server: McpServer;
  missing: string[];
  off: boolean;
  onToggle?: () => void;
  onName: (v: string) => void;
  value: (key: string) => string;
  onValue: (key: string, v: string) => void;
}) {
  const given = Object.keys("url" in s.config ? s.config.headers : s.config.env).filter((k) => !missing.includes(k));
  const address = addressOf(s.config);
  return (
    <li className={cx("px-3 py-3", off && "opacity-50")}>
      <div className="flex items-center gap-2.5">
        {onToggle ? <Checkbox aria-label={`Add ${s.name}`} checked={!off} onValue={onToggle} /> : null}
        <TextField mono aria-label="Name" value={s.name} onValue={onName} invalid={!s.name.trim()} className="max-w-52" />
        <Transport config={s.config} />
      </div>
      <p className="mt-2 font-mono text-xs leading-relaxed break-all text-muted">{address}</p>
      {given.length ? (
        <p className="mt-1 text-xs text-faint">
          {"url" in s.config ? "With header" : "Sets"} <span className="font-mono text-muted">{given.join(", ")}</span>
        </p>
      ) : null}
      {s.ignored.length ? <p className="mt-1 text-xs text-faint">Turnout doesn't use: {s.ignored.join(", ")}</p> : null}
      {isPlaceholder(address) || /\/path\/to\//.test(address) ? (
        <p className="mt-1 text-xs text-warn">Part of this looks like an example. Switch to Fill in to change it.</p>
      ) : null}
      {missing.length && !off ? (
        <div className="mt-3 grid gap-3 sm:grid-cols-2">
          {missing.map((k) => (
            <Field key={k} label={<span className="font-mono">{k}</span>} className="mb-0" hint={k === "Authorization" ? "Usually “Bearer ” and the token" : undefined}>
              <SecretInput mono what={k} placeholder="Not in the text you pasted" value={value(k)} onValue={(v) => onValue(k, v)} />
            </Field>
          ))}
        </div>
      ) : null}
    </li>
  );
}

export function Transport({ config }: { config: McpConfig }) {
  const remote = "url" in config;
  return (
    <span
      title={remote ? "Runs somewhere else and is reached over the network" : "A program started next to the agent"}
      className="inline-flex shrink-0 items-center rounded-[4px] bg-fg/[0.05] px-1.5 py-0.5 text-2xs text-muted"
    >
      {transportLabel(config)}
    </span>
  );
}

function ServerForm({ form: f, set }: { form: Form; set: (p: Partial<Form>) => void }) {
  const remote = f.kind === "remote";
  const rows = remote ? f.headers : f.env;
  const retype = f.hidden.filter((k) => rows.some((r) => r.key.trim() === k && !r.value));
  const hidden = "Part of this is hidden. Replace ••• with the real value.";
  return (
    <>
      <Field label="Name">
        <TextField mono autoFocus placeholder="linear" value={f.name} onValue={(name) => set({ name })} />
      </Field>
      <Field label="Where it runs" group>
        <RadioCards
          label="Where it runs"
          columns={2}
          value={f.kind}
          onChange={(kind) => set({ kind })}
          options={[
            { value: "local", title: "Next to the agent", description: "A command, like npx or uvx", icon: <IconTerminal size={14} /> },
            { value: "remote", title: "Somewhere else", description: "A URL", icon: <IconGlobe size={14} /> },
          ]}
        />
      </Field>
      {remote ? (
        <div className="grid gap-x-3 sm:grid-cols-[minmax(0,1fr)_9rem]">
          <Field label="URL" error={isMasked(f.url) ? hidden : f.url && !/^https?:\/\//.test(f.url.trim()) ? "Starts with https:// or http://" : undefined}>
            <TextField mono type="url" inputMode="url" placeholder="https://mcp.linear.app/mcp" value={f.url} onValue={(url) => set({ url })} />
          </Field>
          <Field label="Protocol">
            <Select
              label="Protocol"
              value={f.transport}
              onChange={(transport) => set({ transport })}
              options={[
                { value: "http", label: "HTTP" },
                { value: "sse", label: "SSE (older)" },
              ]}
            />
          </Field>
        </div>
      ) : (
        <Field label="Command" error={isMasked(f.command) ? hidden : undefined}>
          <TextField mono placeholder="npx -y @modelcontextprotocol/server-github" value={f.command} onValue={(command) => set({ command })} />
        </Field>
      )}
      <Field
        group
        label={remote ? "Headers" : "Variables"}
        optional={!rows.length}
        error={
          retype.length
            ? `${listed(retype)} ${retype.length === 1 ? "is" : "are"} stored but never shown. Type ${retype.length === 1 ? "it" : "them"} again to save, or remove ${retype.length === 1 ? "it" : "them"}.`
            : undefined
        }
      >
        {remote ? (
          <KeyValueList secret rows={f.headers} onChange={(headers) => set({ headers })} keyPlaceholder="Authorization" valuePlaceholder="Bearer …" addLabel="Add header" validateKey={HEADER} />
        ) : (
          <KeyValueList secret rows={f.env} onChange={(env) => set({ env })} />
        )}
      </Field>
    </>
  );
}

function AgentChooser({ agents, to, onChange }: { agents: AgentAccess[]; to: Set<HarnessKind>; onChange: (s: Set<HarnessKind>) => void }) {
  const all = agents.every((a) => to.has(a.harness));
  return (
    <Field
      group
      label="For these agents"
      className="mb-0"
      action={
        <button type="button" className="text-2xs font-medium text-muted hover:text-fg" onClick={() => onChange(new Set(all ? [] : agents.map((a) => a.harness)))}>
          {all ? "Clear" : "All agents"}
        </button>
      }
    >
      <div className="grid grid-cols-2 gap-1.5 sm:grid-cols-4">
        {agents.map((a) => (
          <label
            key={a.harness}
            className="flex min-h-9 cursor-pointer items-center gap-2 rounded-md px-2.5 outline outline-line-strong transition-colors -outline-offset-1 hover:bg-fg/[0.03] has-checked:bg-fg/[0.05] pointer-coarse:min-h-11"
          >
            <Checkbox
              aria-label={harnessLabel(a.harness)}
              checked={to.has(a.harness)}
              onValue={(on) => {
                const n = new Set(to);
                if (on) n.add(a.harness);
                else n.delete(a.harness);
                onChange(n);
              }}
            />
            <AgentLogo agent={a.harness} size={14} />
            <span className="min-w-0 truncate text-xs text-fg">{harnessLabel(a.harness)}</span>
          </label>
        ))}
      </div>
    </Field>
  );
}
