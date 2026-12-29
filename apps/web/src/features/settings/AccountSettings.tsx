// Settings → Account (`#/settings/account`): profile summary, password change, personal API tokens, and sign out.
import { useCallback, useEffect, useState, type FormEvent } from "react";
import type { AuthMethods, CreateUserTokenResponse, OAuthGrant, User, UserToken } from "../../bindings";
import { api, errorMessage } from "../../api/client";
import { hubUrl, NEEDS_HUB, onHubBack, useHubLink } from "../../api/hub";
import { Button, CopyButton, EmptyState, ErrorLine, Modal } from "../../components/ui";
import { Field, FieldRow, FormActions, NumberInput, SecretInput, TextField } from "../../components/form";
import { relativeTime } from "../../lib/format";
import { appStore, logout, notify, useApp } from "../../store/app";
import { Group, InfoRow, LoadingGroup, Notice } from "./parts";

const MIN_PASSWORD_LEN = 8;

export function AccountSettings() {
  const offline = useHubLink().state === "offline";
  const storeUser = useApp((s) => s.currentUser);
  const [user, setUser] = useState<User | null>(storeUser);
  const [methods, setMethods] = useState<AuthMethods | null>(null);
  const [tokens, setTokens] = useState<UserToken[] | null>(null);
  const [grants, setGrants] = useState<OAuthGrant[] | null>(null);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [confirmSignOut, setConfirmSignOut] = useState(false);

  const load = useCallback(() => {
    setLoadError(null);
    Promise.all([
      api.authMe(),
      api.listAuthTokens(),
      api.authMethods().catch(() => null),
      api.listOAuthGrants().catch(() => [] as OAuthGrant[]),
    ]).then(
      ([me, toks, meth, oauthGrants]) => {
        setUser(me);
        appStore.set((s) => ({ ...s, currentUser: me }));
        setTokens(toks);
        setMethods(meth);
        setGrants(oauthGrants);
      },
      (e) => setLoadError(errorMessage(e)),
    );
  }, []);

  useEffect(() => {
    load();
    return onHubBack(load);
  }, [load]);

  return (
    <>
      {offline ? <Notice tone="muted">{NEEDS_HUB}</Notice> : null}
      {loadError && !user ? (
        <Group id="account.profile" title="Account">
          <div className="py-4">
            <ErrorLine error={`Couldn't load account details: ${loadError}`} className="mb-0" />
          </div>
        </Group>
      ) : !user ? (
        <LoadingGroup />
      ) : (
        <>
          <Group id="account.profile" title="Profile" description="Your identity on this Hub. Projects, chats, nodes, and credentials belong solely to your account.">
            <InfoRow label="Username" value={user.username} />
            {user.display_name ? <InfoRow label="Display name" value={user.display_name} mono={false} /> : null}
            {user.email ? <InfoRow label="Email" value={user.email} /> : null}
            <InfoRow label="Role" value={user.role === "admin" ? "Administrator" : "User"} mono={false} />
            <InfoRow
              label="Sign-in methods"
              mono={false}
              value={
                [
                  user.has_password ? "Password" : null,
                  ...user.oidc_providers.map((p) => `OIDC (${p})`),
                ]
                  .filter(Boolean)
                  .join(", ") || "Token only"
              }
            />
          </Group>

          <SandboxIdentitySection user={user} offline={offline} onChanged={load} />
          <PasswordSection user={user} passwordEnabled={methods ? methods.password : true} offline={offline} onChanged={load} />
          <TokensSection tokens={tokens} offline={offline} onChanged={load} />
          <McpOAuthSection grants={grants} offline={offline} onChanged={load} />
        </>
      )}

      <Group id="account.sign_out" title="Sign out">
        <div className="flex flex-wrap items-center gap-3 py-3.5">
          <p className="min-w-0 flex-1 text-xs text-muted">Sign this device out of the Hub. Your chats and folders stay where they are.</p>
          <Button onClick={() => (offline ? setConfirmSignOut(true) : logout())}>Sign out on this device</Button>
        </div>
      </Group>

      {confirmSignOut ? (
        <Modal
          size="sm"
          title="Sign out while offline?"
          description="The Hub can't be reached right now, so you won't be able to sign back in until it is back."
          onClose={() => setConfirmSignOut(false)}
          footer={
            <>
              <Button variant="ghost" onClick={() => setConfirmSignOut(false)}>
                Stay signed in
              </Button>
              <Button
                variant="danger"
                onClick={() => {
                  setConfirmSignOut(false);
                  logout();
                }}
              >
                Sign out
              </Button>
            </>
          }
        >
          {null}
        </Modal>
      ) : null}
    </>
  );
}

function SandboxIdentitySection({
  user,
  offline,
  onChanged,
}: {
  user: User;
  offline: boolean;
  onChanged: () => void;
}) {
  const [gitName, setGitName] = useState(user.git_name ?? "");
  const [gitEmail, setGitEmail] = useState(user.git_email ?? "");
  const [dotfilesRepo, setDotfilesRepo] = useState(user.dotfiles_repo ?? "");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    setGitName(user.git_name ?? "");
    setGitEmail(user.git_email ?? "");
    setDotfilesRepo(user.dotfiles_repo ?? "");
  }, [user.git_name, user.git_email, user.dotfiles_repo]);

  const dirty =
    gitName.trim() !== (user.git_name ?? "") ||
    gitEmail.trim() !== (user.git_email ?? "") ||
    dotfilesRepo.trim() !== (user.dotfiles_repo ?? "");

  async function submit(e: FormEvent) {
    e.preventDefault();
    if (!dirty || busy || offline) return;
    setBusy(true);
    setError(null);
    try {
      const updated = await api.updateMe({
        git_name: gitName.trim() || null,
        git_email: gitEmail.trim() || null,
        dotfiles_repo: dotfilesRepo.trim() || null,
      });
      appStore.set((s) => ({ ...s, currentUser: updated }));
      notify("info", "Sandbox identity saved");
      onChanged();
    } catch (err) {
      setError(errorMessage(err));
    } finally {
      setBusy(false);
    }
  }

  return (
    <Group
      id="account.sandbox_identity"
      title="Sandbox Git identity & dotfiles"
      description="Applied in sandboxes only — never overrides your normal computers. If Git name or email is blank, Turnout automatically fills it the first time one of your computers connects."
    >
      <form onSubmit={submit} noValidate className="divide-y divide-line">
        {error ? (
          <div className="py-3">
            <ErrorLine error={error} className="mb-0" />
          </div>
        ) : null}
        <div data-setting="account.git_identity">
          <FieldRow
            label="Git name"
            hint="Author name for commits made inside sandboxes."
          >
            <TextField
              disabled={offline}
              placeholder="Auto-filled from your computer"
              maxLength={256}
              value={gitName}
              onValue={setGitName}
            />
          </FieldRow>
          <FieldRow
            label="Git email"
            hint="Author email for commits made inside sandboxes."
          >
            <TextField
              mono
              disabled={offline}
              placeholder="you@example.com"
              maxLength={256}
              value={gitEmail}
              onValue={setGitEmail}
            />
          </FieldRow>
        </div>
        <div data-setting="account.dotfiles_repo">
          <FieldRow
            label="Sandbox dotfiles repo"
            hint="Optional Git URL cloned once into new sandboxes (~/.turnout-dotfiles); runs install.sh, bootstrap.sh, or setup.sh if present. Failures are non-fatal."
          >
            <TextField
              mono
              disabled={offline}
              placeholder="https://github.com/you/dotfiles.git"
              maxLength={512}
              value={dotfilesRepo}
              onValue={setDotfilesRepo}
            />
          </FieldRow>
        </div>
        <FormActions className="py-3">
          <Button type="submit" variant="primary" busy={busy} disabled={!dirty || offline} title={offline ? NEEDS_HUB : undefined}>
            Save
          </Button>
        </FormActions>
      </form>
    </Group>
  );
}

function PasswordSection({
  user,
  passwordEnabled,
  offline,
  onChanged,
}: {
  user: User;
  passwordEnabled: boolean;
  offline: boolean;
  onChanged: () => void;
}) {
  const [currentPassword, setCurrentPassword] = useState("");
  const [newPassword, setNewPassword] = useState("");
  const [confirm, setConfirm] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  if (!passwordEnabled) {
    return (
      <Group id="account.password" title="Password">
        <p className="py-3.5 text-xs text-muted">Password sign-in is disabled on this Hub. Sign in with SSO or personal API tokens.</p>
      </Group>
    );
  }

  const tooShort = newPassword.length > 0 && newPassword.length < MIN_PASSWORD_LEN;
  const mismatch = confirm.length > 0 && confirm !== newPassword;
  const canSubmit =
    !offline &&
    !busy &&
    (!user.has_password || currentPassword.length > 0) &&
    newPassword.length >= MIN_PASSWORD_LEN &&
    confirm === newPassword;

  async function submit(e: FormEvent) {
    e.preventDefault();
    if (!canSubmit) return;
    setBusy(true);
    setError(null);
    try {
      await api.changePassword({
        current_password: user.has_password ? currentPassword : null,
        new_password: newPassword,
      });
      setCurrentPassword("");
      setNewPassword("");
      setConfirm("");
      notify("info", user.has_password ? "Password updated" : "Password set");
      onChanged();
    } catch (err) {
      setError(errorMessage(err));
    } finally {
      setBusy(false);
    }
  }

  return (
    <Group
      id="account.password"
      title={user.has_password ? "Change password" : "Set password"}
      description={`At least ${MIN_PASSWORD_LEN} characters.`}
    >
      <form onSubmit={submit} noValidate className="divide-y divide-line">
        {error ? (
          <div className="py-3">
            <ErrorLine error={error} className="mb-0" />
          </div>
        ) : null}
        {user.has_password ? (
          <FieldRow label="Current password">
            <SecretInput
              what="current password"
              autoComplete="current-password"
              disabled={offline}
              value={currentPassword}
              onValue={setCurrentPassword}
            />
          </FieldRow>
        ) : null}
        <FieldRow label="New password" error={tooShort ? `At least ${MIN_PASSWORD_LEN} characters` : null}>
          <SecretInput
            what="new password"
            autoComplete="new-password"
            disabled={offline}
            value={newPassword}
            onValue={setNewPassword}
          />
        </FieldRow>
        <FieldRow label="Confirm new password" error={mismatch ? "Passwords do not match" : null}>
          <SecretInput
            what="confirm new password"
            autoComplete="new-password"
            disabled={offline}
            value={confirm}
            onValue={setConfirm}
          />
        </FieldRow>
        <FormActions className="py-3">
          <Button type="submit" variant="primary" busy={busy} disabled={!canSubmit} title={offline ? NEEDS_HUB : undefined}>
            {user.has_password ? "Update password" : "Set password"}
          </Button>
        </FormActions>
      </form>
    </Group>
  );
}

function TokensSection({
  tokens,
  offline,
  onChanged,
}: {
  tokens: UserToken[] | null;
  offline: boolean;
  onChanged: () => void;
}) {
  const [creating, setCreating] = useState(false);
  const [label, setLabel] = useState("");
  const [expiryDays, setExpiryDays] = useState<number | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [minted, setMinted] = useState<CreateUserTokenResponse | null>(null);
  const [revoking, setRevoking] = useState<string | null>(null);

  async function create(e: FormEvent) {
    e.preventDefault();
    if (!label.trim() || busy || offline) return;
    setBusy(true);
    setError(null);
    try {
      const created = await api.createAuthToken({
        label: label.trim(),
        expires_in_days: expiryDays && expiryDays > 0 ? expiryDays : null,
      });
      setMinted(created);
      setCreating(false);
      setLabel("");
      setExpiryDays(null);
      notify("info", "Personal API token created");
      onChanged();
    } catch (err) {
      setError(errorMessage(err));
    } finally {
      setBusy(false);
    }
  }

  async function revoke(t: UserToken) {
    setRevoking(t.id);
    try {
      await api.deleteAuthToken(t.id);
      notify("info", `Revoked token “${t.label}”`);
      onChanged();
    } catch (err) {
      notify("error", `Couldn't revoke token: ${errorMessage(err)}`);
    } finally {
      setRevoking(null);
    }
  }

  return (
    <Group
      id="account.tokens"
      title="Personal API tokens"
      description="Use these with the turnout CLI, turnoutd join --api-token, or automation. Each token acts as your account and can be revoked individually."
      actions={
        <Button
          size="sm"
          variant="primary"
          disabled={offline}
          title={offline ? NEEDS_HUB : undefined}
          onClick={() => {
            setError(null);
            setCreating(true);
          }}
        >
          New token
        </Button>
      }
    >
      {minted ? (
        <div className="py-3.5">
          <div className="rounded-lg border border-line bg-surface p-3.5">
            <div className="flex items-start justify-between gap-2">
              <div>
                <p className="text-sm font-medium text-fg">Copy your new token “{minted.info.label}”</p>
                <p className="mt-0.5 text-xs text-muted">This token is shown once and cannot be retrieved again.</p>
              </div>
              <Button size="sm" variant="ghost" onClick={() => setMinted(null)}>
                Dismiss
              </Button>
            </div>
            <div className="mt-3 flex items-center gap-2 rounded-md border border-line bg-bg px-3 py-2">
              <code data-testid="minted-token" className="min-w-0 flex-1 break-all font-mono text-xs text-fg">
                {minted.token}
              </code>
              <CopyButton text={minted.token} />
            </div>
          </div>
        </div>
      ) : null}

      {tokens === null ? (
        <p className="py-4 text-xs text-muted">Loading tokens…</p>
      ) : tokens.length === 0 ? (
        <div className="py-6">
          <EmptyState title="No personal API tokens" description="Create a token to authenticate the CLI or enroll a computer without sharing your password." />
        </div>
      ) : (
        tokens.map((t) => (
          <div key={t.id} className="flex flex-wrap items-center gap-3 py-3">
            <div className="min-w-0 flex-1">
              <div className="text-sm font-medium text-fg">{t.label}</div>
              <div className="mt-0.5 text-xs text-muted">
                Created {relativeTime(t.created_at)}
                {t.last_used_at ? ` · Last used ${relativeTime(t.last_used_at)}` : " · Never used"}
                {t.expires_at ? ` · Expires ${new Date(t.expires_at).toLocaleDateString()}` : ""}
              </div>
            </div>
            <Button
              size="sm"
              variant="ghost"
              disabled={offline || revoking === t.id}
              busy={revoking === t.id}
              title={offline ? NEEDS_HUB : undefined}
              onClick={() => void revoke(t)}
            >
              Revoke
            </Button>
          </div>
        ))
      )}

      {creating ? (
        <Modal
          size="sm"
          title="Create personal API token"
          description="Give this token a label so you remember where it is used."
          onClose={() => !busy && setCreating(false)}
          footer={
            <>
              <Button variant="ghost" disabled={busy} onClick={() => setCreating(false)}>
                Cancel
              </Button>
              <Button variant="primary" type="submit" form="create-token-form" busy={busy} disabled={!label.trim() || offline}>
                Create token
              </Button>
            </>
          }
        >
          <form id="create-token-form" onSubmit={create} noValidate>
            <ErrorLine error={error} />
            <Field label="Label">
              <TextField
                placeholder="e.g. MacBook CLI"
                maxLength={100}
                value={label}
                onValue={setLabel}
              />
            </Field>
            <Field label="Expires in (optional)" hint="Leave blank for a token that does not expire.">
              <NumberInput
                label="expiry days"
                unit="days"
                min={1}
                max={3650}
                placeholder="Never"
                value={expiryDays}
                onValue={setExpiryDays}
              />
            </Field>
          </form>
        </Modal>
      ) : null}
    </Group>
  );
}

function McpOAuthSection({
  grants,
  offline,
  onChanged,
}: {
  grants: OAuthGrant[] | null;
  offline: boolean;
  onChanged: () => void;
}) {
  const [revoking, setRevoking] = useState<string | null>(null);
  const mcpUrl = (() => {
    const raw = hubUrl("/mcp");
    if (raw.startsWith("http://") || raw.startsWith("https://")) return raw;
    try {
      return new URL(raw, window.location.origin).toString();
    } catch {
      return raw;
    }
  })();

  async function revoke(g: OAuthGrant) {
    setRevoking(g.id);
    try {
      await api.revokeOAuthGrant(g.id);
      notify("info", `Revoked MCP access for “${g.client_name}”`);
      onChanged();
    } catch (err) {
      notify("error", `Couldn't revoke client: ${errorMessage(err)}`);
    } finally {
      setRevoking(null);
    }
  }

  return (
    <Group
      id="account.mcp"
      title="MCP server & connected apps"
      description="Connect external agents (Claude Desktop, Claude Code, Cursor, Antigravity, Codex) to this Hub over Streamable HTTP MCP with OAuth 2.1."
    >
      <div className="py-3.5">
        <div className="text-xs font-medium text-muted">MCP endpoint URL</div>
        <div className="mt-1.5 flex items-center gap-2 rounded-md border border-line bg-bg px-3 py-2">
          <code data-testid="mcp-endpoint-url" className="min-w-0 flex-1 break-all font-mono text-xs text-fg">
            {mcpUrl}
          </code>
          <CopyButton text={mcpUrl} />
        </div>
      </div>

      {grants === null ? (
        <p className="py-4 text-xs text-muted">Loading connected MCP apps…</p>
      ) : grants.length === 0 ? (
        <div className="py-5">
          <EmptyState
            title="No connected MCP apps"
            description="Point an external MCP client at the endpoint URL above to authorize it via OAuth."
          />
        </div>
      ) : (
        grants.map((g) => (
          <div key={g.id} className="flex flex-wrap items-center gap-3 py-3">
            <div className="min-w-0 flex-1">
              <div className="flex flex-wrap items-center gap-2">
                <span className="text-sm font-medium text-fg">{g.client_name}</span>
                <span className="rounded bg-surface px-1.5 py-0.5 font-mono text-[11px] text-muted">{g.scope}</span>
              </div>
              <div className="mt-0.5 text-xs text-muted">
                Authorized {relativeTime(g.created_at)}
                {g.last_used_at ? ` · Last used ${relativeTime(g.last_used_at)}` : " · Never used"}
              </div>
            </div>
            <Button
              size="sm"
              variant="ghost"
              disabled={offline || revoking === g.id}
              busy={revoking === g.id}
              title={offline ? NEEDS_HUB : undefined}
              onClick={() => void revoke(g)}
            >
              Revoke
            </Button>
          </div>
        ))
      )}
    </Group>
  );
}
