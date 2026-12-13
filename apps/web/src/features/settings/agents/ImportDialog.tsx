// Copy an agent's files from one of the user's computers into Turnout (contents go node → Hub).
import { useEffect, useMemo, useState } from "react";
import type { AgentAccess, AgentConfigItem } from "../../../bindings";
import { api, errorMessage } from "../../../api/client";
import { Checkbox, Field, Select } from "../../../components/form";
import { Button, cx, ErrorLine, Modal, Skeleton } from "../../../components/ui";
import { IconAlert } from "../../../components/icons";
import { harnessLabel } from "../../../lib/format";
import { loadNodes, notify, useApp } from "../../../store/app";
import { plural } from "./compare";
import { MCP_PREFIX } from "./mcp";

const isServer = (i: AgentConfigItem) => i.path.startsWith(MCP_PREFIX);
/** MCP servers can carry secrets too, but copying those does no harm. */
const isLogin = (i: AgentConfigItem) => i.secret && !isServer(i);
const title = (i: AgentConfigItem) => (isServer(i) ? i.path.slice(MCP_PREFIX.length) : `~/${i.path}`);

export function ImportDialog({ access: a, loginOnly, onDone, onClose }: { access: AgentAccess; loginOnly?: boolean; onDone: () => void; onClose: () => void }) {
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
        const mine = all.filter((i) => i.harness === a.harness && (!loginOnly || isLogin(i)));
        setItems(mine);
        // Logins are a deliberate choice: copying one can sign the original computer out.
        setPaths(new Set(mine.filter((i) => !isLogin(i)).map((i) => i.path)));
      },
      (e) => !stale && setError(errorMessage(e)),
    );
    return () => {
      stale = true;
    };
  }, [node?.id, a.harness, loginOnly]);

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
      notify("info", `Copied ${plural(paths.size, "thing")} for ${harnessLabel(a.harness)}`);
      onDone();
      onClose();
    } catch (e) {
      setError(errorMessage(e));
      setBusy(false);
    }
  };
  const loginPicked = items?.some((i) => isLogin(i) && paths.has(i.path));
  const what = loginOnly ? "login" : "setup";

  return (
    <Modal
      title={`Copy ${harnessLabel(a.harness)} ${what} from a computer`}
      description="Copied once and stored encrypted. Sandboxes get it in their home directory."
      onClose={onClose}
      footer={
        <>
          <Button variant="ghost" onClick={onClose}>
            Cancel
          </Button>
          <Button variant="primary" busy={busy} disabled={!paths.size} onClick={() => void submit()}>
            {paths.size > 1 ? `Copy ${paths.size}` : "Copy"}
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
            <Field label="Computer">
              <Select label="Computer" value={node.id as string} options={hosts.map((n) => ({ value: n.id as string, label: n.name }))} onChange={setPicked} />
            </Field>
          ) : node ? (
            <p className="mb-2 text-xs text-muted">
              Found on <span className="text-fg">{node.name}</span>
            </p>
          ) : null}
          {!items ? (
            error ? null : <Skeleton className="h-24 rounded-lg" />
          ) : !items.length ? (
            <p className="text-sm text-muted">
              No {harnessLabel(a.harness)} {what} there.
            </p>
          ) : (
            <ul className="divide-y divide-line-soft overflow-hidden rounded-lg bg-raised ring-1 ring-line-strong ring-inset">
              {items.map((i) => (
                <li key={i.path}>
                  <label className="flex min-h-10 cursor-pointer items-center gap-2.5 px-3 py-1.5 hover:bg-white/[0.02]">
                    <Checkbox aria-label={title(i)} checked={paths.has(i.path)} onValue={() => toggle(i.path)} />
                    <span className="min-w-0 flex-1 truncate font-mono text-xs text-fg">{title(i)}</span>
                    <span className={cx("shrink-0 text-xs", isLogin(i) ? "text-warn" : "text-faint")}>
                      {i.label}
                      {(isServer(i) ? a.mcp_servers.includes(title(i)) : a.files.includes(i.path)) ? ", replaces" : ""}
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
                A copied login is renewed separately everywhere it is used, which can sign this computer out.
                {a.harness === "claude_code" ? " A subscription token doesn't have that problem." : ""}
              </span>
            </p>
          ) : null}
        </>
      )}
    </Modal>
  );
}
