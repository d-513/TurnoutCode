// Settings → Hub → Git hosts: one account per host (GitHub, GitLab, Gitea/Forgejo). Tokens go
// to the Hub and never come back; a row only says whether one is set.
import { useEffect, useState } from "react";
import type { ForgeKind, GitHost, GitHostCheck } from "../../bindings";
import { api, errorMessage } from "../../api/client";
import { Button, ErrorLine, Modal, Skeleton } from "../../components/ui";
import { FieldRow, FormActions, SecretInput, Select, TextField } from "../../components/form";
import { FORGE_NAME } from "../../lib/forge";
import { notify } from "../../store/app";

const PUBLIC: Record<ForgeKind, string> = { github: "https://github.com", gitlab: "https://gitlab.com", gitea: "https://codeberg.org" };
const KINDS: ForgeKind[] = ["github", "gitlab", "gitea"];

type Draft = { kind: ForgeKind | null; base_url: string; token: string };
const EMPTY: Draft = { kind: null, base_url: "", token: "" };

export function GitHosts() {
  const [hosts, setHosts] = useState<GitHost[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [draft, setDraft] = useState<Draft>(EMPTY);
  const [saving, setSaving] = useState(false);
  const [checks, setChecks] = useState<Record<string, GitHostCheck | "busy">>({});
  const [removing, setRemoving] = useState<GitHost | null>(null);

  const load = () => api.listGitHosts().then(setHosts, (e) => setError(errorMessage(e)));
  useEffect(() => {
    void load();
  }, []);

  const urlBad = draft.base_url.trim() !== "" && !/^https?:\/\/[^/\s]+/i.test(draft.base_url.trim());
  const replaces = hosts?.find((h) => !h.from_env && sameHost(h.base_url, draft.base_url));
  const ready = !!draft.kind && draft.base_url.trim() !== "" && !urlBad && (draft.token.trim() !== "" || !!replaces);

  const save = async () => {
    if (!draft.kind) return;
    setSaving(true);
    setError(null);
    try {
      const h = await api.upsertGitHost({ kind: draft.kind, base_url: draft.base_url.trim(), token: draft.token.trim() || null });
      setDraft(EMPTY);
      await load();
      notify("info", `${h.host} saved`);
      void check(h);
    } catch (e) {
      setError(errorMessage(e));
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
    <section className="mb-8" aria-label="Git hosts">
      <div className="mb-3">
        <h2 className="text-sm font-semibold text-fg">Git hosts</h2>
        <p className="mt-0.5 text-xs leading-relaxed text-muted">
          Accounts for pull requests, merge requests and CI, and for the Hub's pushes to origin over https. One per host. Agents never get these
          tokens.
        </p>
      </div>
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
                <span className="w-32 shrink-0 text-sm font-medium text-fg">{FORGE_NAME[h.kind]}</span>
                <span className="min-w-0 basis-full truncate font-mono text-xs text-fg sm:flex-1 sm:basis-0" title={h.base_url}>
                  {h.base_url}
                </span>
                <span className="text-xs text-muted">{h.from_env ? "From GITHUB_TOKEN" : h.token_set ? "Token set" : "No token"}</span>
                <span className="flex shrink-0 items-center gap-1">
                  <Button size="sm" busy={c === "busy"} disabled={!h.token_set} onClick={() => void check(h)}>
                    Check
                  </Button>
                  {h.from_env ? null : (
                    <>
                      <Button size="sm" variant="ghost" onClick={() => setDraft({ kind: h.kind, base_url: h.base_url, token: "" })}>
                        Change
                      </Button>
                      <Button size="sm" variant="ghost" onClick={() => setRemoving(h)}>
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

      <form
        noValidate
        aria-label={replaces ? `Change ${replaces.host}` : "Add a Git host"}
        className="mt-4 divide-y divide-line border-y border-line"
        onSubmit={(e) => {
          e.preventDefault();
          if (ready && !saving) void save();
        }}
      >
        <FieldRow label="Kind">
          <Select<ForgeKind>
            label="Kind"
            className="sm:max-w-56"
            value={draft.kind}
            options={KINDS.map((k) => ({ value: k, label: FORGE_NAME[k] }))}
            onChange={(kind) => setDraft((d) => ({ ...d, kind, base_url: d.base_url.trim() ? d.base_url : PUBLIC[kind] }))}
          />
        </FieldRow>
        <FieldRow
          label="Address"
          hint="Where its web pages are, with a port or path if it has one. Origins on this host name use this account."
          error={urlBad ? "An address starting with https:// or http://" : null}
        >
          <TextField mono value={draft.base_url} placeholder={draft.kind ? PUBLIC[draft.kind] : "https://gitlab.example.com"} onValue={(base_url) => setDraft((d) => ({ ...d, base_url }))} />
        </FieldRow>
        <FieldRow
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
          <SecretInput what="token" value={draft.token} onValue={(token) => setDraft((d) => ({ ...d, token }))} />
        </FieldRow>
        <FormActions className="py-3">
          {draft !== EMPTY ? (
            <Button variant="ghost" disabled={saving} onClick={() => setDraft(EMPTY)}>
              Clear
            </Button>
          ) : null}
          <Button type="submit" busy={saving} disabled={!ready}>
            {replaces ? `Save ${replaces.host}` : "Add Git host"}
          </Button>
        </FormActions>
      </form>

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
