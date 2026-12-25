// Settings → Users (`#/settings/users`): admin-only user management.
import { useCallback, useEffect, useState, type FormEvent } from "react";
import type { User, UserRole } from "../../bindings";
import { api, errorMessage } from "../../api/client";
import { NEEDS_HUB, onHubBack, useHubLink } from "../../api/hub";
import { Button, EmptyState, ErrorLine, Modal, cx } from "../../components/ui";
import { Field, SecretInput, Select, TextField } from "../../components/form";
import { notify, useApp } from "../../store/app";
import { Group, LoadingGroup, Notice } from "./parts";

const MIN_PASSWORD_LEN = 8;

const ROLE_OPTIONS: { value: UserRole; label: string }[] = [
  { value: "user", label: "User" },
  { value: "admin", label: "Administrator" },
];

export function UsersSettings() {
  const offline = useHubLink().state === "offline";
  const me = useApp((s) => s.currentUser);
  const [users, setUsers] = useState<User[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [showCreate, setShowCreate] = useState(false);
  const [resetTarget, setResetTarget] = useState<User | null>(null);
  const [deleteTarget, setDeleteTarget] = useState<User | null>(null);
  const [busyId, setBusyId] = useState<string | null>(null);

  const load = useCallback(() => {
    setError(null);
    api.listUsers().then(setUsers, (e) => setError(errorMessage(e)));
  }, []);

  useEffect(() => {
    if (me && me.role !== "admin") return;
    load();
    return onHubBack(load);
  }, [load, me]);

  if (me && me.role !== "admin") {
    return (
      <Group id="users.list" title="Users">
        <div className="py-4">
          <Notice tone="muted">Administrator privileges are required to manage users.</Notice>
        </div>
      </Group>
    );
  }

  const activeAdmins = (users ?? []).filter((u) => u.role === "admin" && !u.disabled).length;

  async function toggleRole(u: User) {
    setBusyId(u.id);
    try {
      const next: UserRole = u.role === "admin" ? "user" : "admin";
      await api.updateUser(u.id, { role: next });
      notify("info", `${u.username} is now ${next === "admin" ? "an administrator" : "a regular user"}`);
      load();
    } catch (e) {
      notify("error", errorMessage(e));
    } finally {
      setBusyId(null);
    }
  }

  async function toggleDisabled(u: User) {
    setBusyId(u.id);
    try {
      await api.updateUser(u.id, { disabled: !u.disabled });
      notify("info", u.disabled ? `Re-enabled ${u.username}` : `Disabled ${u.username}`);
      load();
    } catch (e) {
      notify("error", errorMessage(e));
    } finally {
      setBusyId(null);
    }
  }

  async function confirmDelete(u: User) {
    setBusyId(u.id);
    try {
      await api.deleteUser(u.id);
      notify("info", `Deleted user ${u.username}`);
      setDeleteTarget(null);
      load();
    } catch (e) {
      notify("error", errorMessage(e));
    } finally {
      setBusyId(null);
    }
  }

  return (
    <>
      {offline ? <Notice tone="muted">{NEEDS_HUB}</Notice> : null}
      <Group
        id="users.list"
        title="Users"
        description="Each user has their own isolated projects, chats, nodes, credentials, and Git keys."
        actions={
          <Button
            size="sm"
            variant="primary"
            disabled={offline}
            title={offline ? NEEDS_HUB : undefined}
            onClick={() => setShowCreate(true)}
          >
            Add user
          </Button>
        }
      >
        {error ? (
          <div className="py-4">
            <ErrorLine error={`Couldn't load users: ${error}`} className="mb-0" />
          </div>
        ) : users === null ? (
          <div className="py-4">
            <LoadingGroup />
          </div>
        ) : users.length === 0 ? (
          <div className="py-6">
            <EmptyState title="No users" description="Create a user account to get started." />
          </div>
        ) : (
          users.map((u) => {
            const isSelf = me?.id === u.id;
            const isLastAdmin = u.role === "admin" && !u.disabled && activeAdmins <= 1;
            const protectedAdmin = isSelf || isLastAdmin;
            const sources = [
              u.has_password ? "Password" : null,
              ...u.oidc_providers.map(() => "OIDC"),
            ].filter(Boolean);
            const busy = busyId === u.id;
            return (
              <div key={u.id} className="flex flex-wrap items-center gap-3 py-3.5">
                <div className="min-w-0 flex-1">
                  <div className="flex flex-wrap items-center gap-2">
                    <span className={cx("text-sm font-medium", u.disabled ? "text-muted line-through" : "text-fg")}>
                      {u.display_name || u.username}
                    </span>
                    <span className="font-mono text-xs text-muted">@{u.username}</span>
                    {u.role === "admin" ? (
                      <span className="rounded border border-line px-1.5 py-0.5 text-xs font-medium text-fg">admin</span>
                    ) : null}
                    {isSelf ? <span className="text-xs text-faint">you</span> : null}
                    {u.disabled ? <span className="text-xs font-medium text-warn">disabled</span> : null}
                  </div>
                  <div className="mt-0.5 text-xs text-muted">
                    {[u.email, sources.length ? sources.join(" + ") : "No login method"].filter(Boolean).join(" · ")}
                  </div>
                </div>
                <div className="flex shrink-0 flex-wrap items-center gap-1.5">
                  <Button
                    size="sm"
                    variant="ghost"
                    disabled={offline || busy}
                    title={offline ? NEEDS_HUB : undefined}
                    onClick={() => setResetTarget(u)}
                  >
                    Reset password
                  </Button>
                  <Button
                    size="sm"
                    variant="ghost"
                    disabled={offline || busy || (u.role === "admin" && protectedAdmin)}
                    title={
                      offline
                        ? NEEDS_HUB
                        : isSelf
                          ? "You cannot change your own role"
                          : isLastAdmin
                            ? "Cannot demote the last active administrator"
                            : undefined
                    }
                    onClick={() => void toggleRole(u)}
                  >
                    {u.role === "admin" ? "Remove admin" : "Make admin"}
                  </Button>
                  <Button
                    size="sm"
                    variant="ghost"
                    disabled={offline || busy || (!u.disabled && protectedAdmin)}
                    title={
                      offline
                        ? NEEDS_HUB
                        : isSelf
                          ? "You cannot disable your own account"
                          : isLastAdmin
                            ? "Cannot disable the last active administrator"
                            : undefined
                    }
                    onClick={() => void toggleDisabled(u)}
                  >
                    {u.disabled ? "Enable" : "Disable"}
                  </Button>
                  <Button
                    size="sm"
                    variant="ghost"
                    disabled={offline || busy || protectedAdmin}
                    title={
                      offline
                        ? NEEDS_HUB
                        : isSelf
                          ? "You cannot delete your own account"
                          : isLastAdmin
                            ? "Cannot delete the last active administrator"
                            : undefined
                    }
                    onClick={() => setDeleteTarget(u)}
                  >
                    Delete
                  </Button>
                </div>
              </div>
            );
          })
        )}
      </Group>

      {showCreate ? (
        <CreateUserModal
          offline={offline}
          onClose={() => setShowCreate(false)}
          onCreated={() => {
            setShowCreate(false);
            load();
          }}
        />
      ) : null}

      {resetTarget ? (
        <ResetPasswordModal
          user={resetTarget}
          offline={offline}
          onClose={() => setResetTarget(null)}
          onDone={() => {
            setResetTarget(null);
            load();
          }}
        />
      ) : null}

      {deleteTarget ? (
        <Modal
          size="sm"
          title={`Delete user ${deleteTarget.username}?`}
          description="This permanently deletes their projects, chats, bare repositories, credentials, and personal tokens. Any running chats must be stopped first."
          onClose={() => busyId !== deleteTarget.id && setDeleteTarget(null)}
          footer={
            <>
              <Button variant="ghost" disabled={busyId === deleteTarget.id} onClick={() => setDeleteTarget(null)}>
                Cancel
              </Button>
              <Button
                variant="danger"
                busy={busyId === deleteTarget.id}
                disabled={offline}
                onClick={() => void confirmDelete(deleteTarget)}
              >
                Delete user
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

function CreateUserModal({
  offline,
  onClose,
  onCreated,
}: {
  offline: boolean;
  onClose: () => void;
  onCreated: () => void;
}) {
  const [username, setUsername] = useState("");
  const [displayName, setDisplayName] = useState("");
  const [email, setEmail] = useState("");
  const [password, setPassword] = useState("");
  const [role, setRole] = useState<UserRole>("user");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const pwTooShort = password.length > 0 && password.length < MIN_PASSWORD_LEN;
  const canSubmit = !offline && !busy && username.trim().length > 0 && !pwTooShort;

  async function submit(e: FormEvent) {
    e.preventDefault();
    if (!canSubmit) return;
    setBusy(true);
    setError(null);
    try {
      await api.createUser({
        username: username.trim(),
        display_name: displayName.trim() || null,
        email: email.trim() || null,
        password: password || null,
        role,
      });
      notify("info", `Created user ${username.trim()}`);
      onCreated();
    } catch (err) {
      setError(errorMessage(err));
    } finally {
      setBusy(false);
    }
  }

  return (
    <Modal
      size="sm"
      title="Add user"
      description="Create an account on this Hub. Leave password blank for an OIDC-only user."
      onClose={() => !busy && onClose()}
      footer={
        <>
          <Button variant="ghost" disabled={busy} onClick={onClose}>
            Cancel
          </Button>
          <Button variant="primary" type="submit" form="create-user-form" busy={busy} disabled={!canSubmit}>
            Create user
          </Button>
        </>
      }
    >
      <form id="create-user-form" onSubmit={submit} noValidate>
        <ErrorLine error={error} />
        <Field label="Username">
          <TextField autoCapitalize="none" spellCheck={false} placeholder="alice" value={username} onValue={setUsername} />
        </Field>
        <Field label="Display name (optional)">
          <TextField placeholder="Alice Smith" value={displayName} onValue={setDisplayName} />
        </Field>
        <Field label="Email (optional)">
          <TextField mono autoCapitalize="none" spellCheck={false} placeholder="alice@example.com" value={email} onValue={setEmail} />
        </Field>
        <Field
          label="Initial password (optional)"
          hint={`At least ${MIN_PASSWORD_LEN} characters if set.`}
          error={pwTooShort ? `At least ${MIN_PASSWORD_LEN} characters` : null}
        >
          <SecretInput what="initial password" autoComplete="new-password" value={password} onValue={setPassword} />
        </Field>
        <Field label="Role">
          <Select<UserRole> label="Role" value={role} onChange={setRole} options={ROLE_OPTIONS} />
        </Field>
      </form>
    </Modal>
  );
}

function ResetPasswordModal({
  user,
  offline,
  onClose,
  onDone,
}: {
  user: User;
  offline: boolean;
  onClose: () => void;
  onDone: () => void;
}) {
  const [password, setPassword] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const tooShort = password.length > 0 && password.length < MIN_PASSWORD_LEN;
  const canSubmit = !offline && !busy && password.length >= MIN_PASSWORD_LEN;

  async function submit(e: FormEvent) {
    e.preventDefault();
    if (!canSubmit) return;
    setBusy(true);
    setError(null);
    try {
      await api.updateUser(user.id, { password });
      notify("info", `Updated password for ${user.username}`);
      onDone();
    } catch (err) {
      setError(errorMessage(err));
    } finally {
      setBusy(false);
    }
  }

  return (
    <Modal
      size="sm"
      title={`Reset password for ${user.username}`}
      description={`Set a new password (at least ${MIN_PASSWORD_LEN} characters).`}
      onClose={() => !busy && onClose()}
      footer={
        <>
          <Button variant="ghost" disabled={busy} onClick={onClose}>
            Cancel
          </Button>
          <Button variant="primary" type="submit" form="reset-pw-form" busy={busy} disabled={!canSubmit}>
            Save password
          </Button>
        </>
      }
    >
      <form id="reset-pw-form" onSubmit={submit} noValidate>
        <ErrorLine error={error} />
        <Field label="New password" error={tooShort ? `At least ${MIN_PASSWORD_LEN} characters` : null}>
          <SecretInput what="new password" autoComplete="new-password" value={password} onValue={setPassword} />
        </Field>
      </form>
    </Modal>
  );
}
