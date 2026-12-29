// Settings → Hub → Git hosts: one account per host (GitHub, GitLab, Gitea/Forgejo). Tokens go
// to the Hub and never come back; a row only says whether one is set.
import { useCallback, useEffect, useState } from "react";
import type { ForgeKind, GitHost, GitHostCheck } from "../../bindings";
import { api, errorMessage } from "../../api/client";
import { NEEDS_HUB, onHubBack, useHubLink } from "../../api/hub";
import { Button, ErrorLine, Modal, Skeleton } from "../../components/ui";
import { FieldRow, FormActions, SecretInput, Select, TextField } from "../../components/form";
import { FORGE_NAME } from "../../lib/forge";
import { notify } from "../../store/app";
import { SectionHead } from "./parts";

const PUBLIC: Record<ForgeKind, string> = { github: "https://github.com", gitlab: "https://gitlab.com", gitea: "https://codeberg.org" };
const KINDS: ForgeKind[] = ["github", "gitlab", "gitea"];

type Draft = { kind: ForgeKind | null; base_url: string; token: string };
const EMPTY: Draft = { kind: null, base_url: "", token: "" };

export function GitHosts() {
  const offline = useHubLink().state === "offline";
  const [hosts, setHosts] = useState<GitHost[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [draft, setDraft] = useState<Draft | null>(null);
  const [dialogError, setDialogError] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);
  const [checks, setChecks] = useState<Record<string, GitHostCheck | "busy">>({});
  const [removing, setRemoving] = useState<GitHost | null>(null);

  const load = useCallback(
    () =>
      api.listGitHosts().then(
        (h) => {
          setHosts(h);
          setError(null);
        },
        (e) => setError(errorMessage(e)),
      ),
    [],
  );
  useEffect(() => {
    void load();
    return onHubBack(() => void load());
  }, [load]);

  const urlBad = !!draft && draft.base_url.trim() !== "" && !/^https?:\/\/[^/\s]+/i.test(draft.base_url.trim());
  const replaces = draft ? hosts?.find((h) => !h.from_env && sameHost(h.base_url, draft.base_url)) : undefined;
  const ready = !!draft && !!draft.kind && draft.base_url.trim() !== "" && !urlBad && (draft.token.trim() !== "" || !!replaces);

  const openEditor = (d: Draft) => {
    setDialogError(null);
    setDraft(d);
  };

  const save = async () => {
    if (!draft?.kind) return;
    setSaving(true);
    setDialogError(null);
    try {
      const h = await api.upsertGitHost({ kind: draft.kind, base_url: draft.base_url.trim(), token: draft.token.trim() || null });
      setDraft(null);
      await load();
      notify("info", `${h.host} saved`);
      void check(h);
    } catch (e) {
      setDialogError(errorMessage(e));
    } finally {
      setSaving(false);
    }
  };

  const check = async (h: GitHost) => {
    setChecks((c) => ({ ...c, [h.id]: "busy" }));
    try {
      const r = await api.checkGitHost(h.id);
      setChecks((c) => ({ ...c, [h.id]: r }));
    } catch (e) {
      setChecks((c) => ({ ...c, [h.id]: { ok: false, login: null, error: errorMessage(e) } }));
    }
  };

  const remove = async (h: GitHost) => {
    try {
      await api.deleteGitHost(h.id);
      setRemoving(null);
      await load();
    } catch (e) {
      setError(errorMessage(e));
      setRemoving(null);
    }
  };

  return (
    <section className="mb-12" aria-label="Git hosts" data-setting="hub.git_hosts">
      <SectionHead
        title="Git hosts"
        description={
          <>
            Lets the Hub show pull requests and CI, and push to origin. Sandboxes sync through the Hub and never receive these tokens — only add a Git
            credential under{" "}
            <a className="underline" href="#/settings/credentials">
              Credentials
            </a>{" "}
            if you want agents to run <code>gh</code> or push directly.
          </>
        }
        actions={
          <Button size="sm" disabled={offline} title={offline ? NEEDS_HUB : undefined} onClick={() => openEditor(EMPTY)}>
            Add Git host
          </Button>
        }
      />
      <ErrorLine error={error} />
      <ul className="divide-y divide-line border-y border-line">
        {hosts === null ? (
          <li className="py-3">
            <Skeleton className="h-4 w-64 rounded" />
          </li>
        ) : hosts.length === 0 ? (
          <li className="py-3 text-xs text-muted">None yet. Origins on github.com, gitlab.com and codeberg.org are recognised, but need a token here.</li>
        ) : (
          hosts.map((h) => {
            const c = checks[h.id];
            return (
              <li key={h.id} className="flex flex-wrap items-center gap-x-4 gap-y-1 py-2.5">
                <span className="w-40 shrink-0 text-sm font-medium text-fg">{FORGE_NAME[h.kind]}</span>
                <span className="min-w-0 basis-full truncate font-mono text-xs text-fg sm:flex-1 sm:basis-0" title={h.base_url}>
                  {h.base_url}
                </span>
                <span className="text-xs text-muted">{h.from_env ? "From TURNOUT_GITHUB_TOKEN" : h.token_set ? "Token set" : "No token"}</span>
                <span className="flex shrink-0 items-center gap-1">
                  <Button size="sm" busy={c === "busy"} disabled={!h.token_set || offline} title={offline ? NEEDS_HUB : undefined} onClick={() => void check(h)}>
                    Check
                  </Button>
                  {h.from_env ? null : (
                    <>
                      <Button size="sm" variant="ghost" disabled={offline} title={offline ? NEEDS_HUB : undefined} onClick={() => openEditor({ kind: h.kind, base_url: h.base_url, token: "" })}>
                        Change
                      </Button>
                      <Button size="sm" variant="ghost" disabled={offline} title={offline ? NEEDS_HUB : undefined} onClick={() => setRemoving(h)}>
                        Remove
                      </Button>
                    </>
                  )}
                </span>
                {c && c !== "busy" ? (
                  <p role="status" className={c.ok ? "w-full text-xs text-muted" : "w-full text-xs text-err"}>
                    {c.ok ? `Works, signed in as ${c.login}.` : `Doesn't work: ${c.error}`}
                  </p>
                ) : null}
              </li>
            );
          })
        )}
      </ul>

      {draft ? (
        <Modal
          size="lg"
          title={replaces ? `Change ${replaces.host}` : "Add a Git host"}
          onClose={() => setDraft(null)}
          footer={
            <FormActions status={dialogError ? <span role="alert" className="text-err">{dialogError}</span> : null}>
              <Button variant="ghost" disabled={saving} onClick={() => setDraft(null)}>
                Cancel
              </Button>
              <Button variant="primary" type="submit" form="git-host-form" busy={saving} disabled={!ready || offline} title={offline ? NEEDS_HUB : undefined}>
                {replaces ? `Save ${replaces.host}` : "Add Git host"}
              </Button>
            </FormActions>
          }
        >
          <form
            id="git-host-form"
            noValidate
            className="divide-y divide-line"
            onSubmit={(e) => {
              e.preventDefault();
              if (ready && !saving && !offline) void save();
            }}
          >
            <FieldRow label="Kind">
              <Select<ForgeKind>
                label="Kind"
                value={draft.kind}
                options={KINDS.map((k) => ({ value: k, label: FORGE_NAME[k] }))}
                onChange={(kind) => setDraft((d) => d && { ...d, kind, base_url: d.base_url.trim() ? d.base_url : PUBLIC[kind] })}
              />
            </FieldRow>
            <FieldRow
              wide
              label="Address"
              hint="Where its web pages are, with a port or path if it has one. Origins on this host name use this account."
              error={urlBad ? "An address starting with https:// or http://" : null}
            >
              <TextField mono value={draft.base_url} placeholder={draft.kind ? PUBLIC[draft.kind] : "https://gitlab.example.com"} onValue={(base_url) => setDraft((d) => d && { ...d, base_url })} />
            </FieldRow>
            <FieldRow
              wide
              label="Token"
              hint={
                replaces
                  ? "Leave empty to keep the current one."
                  : draft.kind === "gitlab"
                    ? "A personal access token with the api scope."
                    : draft.kind === "gitea"
                      ? "An access token that may read and write repositories and issues, and read your user."
                      : "A token that may read and write the repositories' contents, pull requests and checks."
              }
            >
              <SecretInput what="token" value={draft.token} onValue={(token) => setDraft((d) => d && { ...d, token })} />
            </FieldRow>
          </form>
        </Modal>
      ) : null}

      {removing ? (
        <Modal
          title={`Remove ${removing.host}?`}
          description="Turnout stops syncing its pull requests and CI, and the Hub's pushes there over https no longer log in. Projects keep their origin."
          onClose={() => setRemoving(null)}
          footer={
            <>
              <Button variant="ghost" onClick={() => setRemoving(null)}>
                Keep it
              </Button>
              <Button variant="danger" onClick={() => void remove(removing)}>
                Remove
              </Button>
            </>
          }
        >
          {null}
        </Modal>
      ) : null}
    </section>
  );
}

function hostOf(url: string): string | null {
  const m = /^https?:\/\/(?:[^@/]*@)?([^/:]+)/i.exec(url.trim());
  return m ? m[1].toLowerCase() : null;
}

function sameHost(a: string, b: string): boolean {
  const h = hostOf(b);
  return !!h && hostOf(a) === h;
}
