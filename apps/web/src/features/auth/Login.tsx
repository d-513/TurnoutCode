// Login: username/password, optional OIDC SSO, or a personal / Hub API token. OWNER: W5.
import { useEffect, useRef, useState, type FormEvent, type KeyboardEvent } from "react";
import type { AuthMethods } from "../../bindings";
import { api, API_PREFIX, errorMessage } from "../../api/client";
import { hubUrl, relocateHub, useHubLink } from "../../api/hub";
import { onThisComputer } from "../../components/Offline";
import { updateLocalSettings } from "../../lib/tauri";
import { login, loginWithToken } from "../../store/app";
import { Button, ErrorLine, Segmented } from "../../components/ui";
import { Field, SecretInput, TextField } from "../../components/form";
import { TurnoutLogo } from "../../components/icons";

type Mode = "password" | "token";

function readAuthError(): string | null {
  try {
    const q = new URLSearchParams(location.search);
    const err = q.get("auth_error");
    if (!err) return null;
    q.delete("auth_error");
    const nextSearch = q.toString();
    const nextUrl = `${location.pathname}${nextSearch ? `?${nextSearch}` : ""}${location.hash}`;
    history.replaceState(null, "", nextUrl);
    return err;
  } catch {
    return null;
  }
}

export function Login() {
  const [methods, setMethods] = useState<AuthMethods | null>(null);
  const [mode, setMode] = useState<Mode>("password");
  const [username, setUsername] = useState("admin");
  const [password, setPassword] = useState("");
  const [token, setTokenValue] = useState("");
  const [capsLock, setCapsLock] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(() => readAuthError());
  const passwordRef = useRef<HTMLInputElement>(null);
  const link = useHubLink();
  const desktop = onThisComputer();
  const [address, setAddress] = useState<string | null>(null);
  const tokenRef = useRef<HTMLInputElement>(null);

  const passwordAllowed = methods ? methods.password : true;

  // Query Hub auth methods (whether password login is enabled and if OIDC SSO is configured).
  useEffect(() => {
    let live = true;
    api.authMethods().then(
      (m) => {
        if (!live) return;
        setMethods(m);
        if (!m.password) setMode("token");
      },
      () => {
        /* Hub may be offline or older; keep default password + token tabs. */
      },
    );
    return () => {
      live = false;
    };
  }, [link.base]);

  // Username is prefilled, so land the cursor where the user needs to type (without scrolling the iOS viewport).
  useEffect(() => {
    (mode === "password" ? passwordRef : tokenRef).current?.focus({ preventScroll: true });
  }, [mode]);

  async function submit(e: FormEvent) {
    e.preventDefault();
    if (!canSubmit || busy) return;
    setBusy(true);
    setError(null);
    try {
      // The desktop app can be pointed at another Hub here (also Settings → This computer).
      if (desktop && address !== null && address.trim() !== link.base) {
        await updateLocalSettings({ hub_url: address.trim() });
        await relocateHub();
        setAddress(null);
      }
      if (mode === "password") await login(username.trim(), password);
      else await loginWithToken(token.trim());
    } catch (err) {
      const msg = errorMessage(err);
      setError(msg !== "unauthorized" ? msg : mode === "password" ? "Wrong username or password" : "The Hub does not accept this token");
    } finally {
      setBusy(false);
    }
  }

  const canSubmit = mode === "password" ? !!username.trim() && !!password : !!token.trim();
  const onKey = (e: KeyboardEvent<HTMLInputElement>) => setCapsLock(e.getModifierState?.("CapsLock") ?? false);

  const oidcHref = (() => {
    const returnTo = `${location.pathname || "/"}${location.hash || ""}`;
    return hubUrl(`${API_PREFIX}/auth/oidc/start?return_to=${encodeURIComponent(returnTo)}`);
  })();

  return (
    <div className="inset-view px-safe pt-safe pb-safe overflow-y-auto overscroll-contain bg-bg">
      <div className="flex min-h-full flex-col justify-center px-6 py-10 sm:pl-[16vw]">
        <main className="w-full max-w-[22rem]">
        <div className="mb-7">
          <TurnoutLogo size={40} />
          <h1 className="mt-6 text-2xl font-semibold tracking-[-0.02em] text-fg">Sign in to Turnout</h1>
          {desktop ? null : (
            <p className="mt-1 text-sm text-muted">
              Your Hub at <span className="font-mono text-xs text-fg">{location.host || "localhost"}</span>
            </p>
          )}
          {link.state === "offline" ? (
            <p role="status" className="mt-1 text-sm text-muted">
              The Hub can&rsquo;t be reached right now. Turnout keeps trying; sign in once it answers.
            </p>
          ) : null}
        </div>

        <ErrorLine error={error} />

        {methods?.oidc ? (
          <div className="mb-5">
            <a
              href={oidcHref}
              className="inline-flex h-10 w-full items-center justify-center gap-2 rounded-lg bg-fg px-4 text-sm font-medium text-bg transition-colors hover:bg-fg/90 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-fg/30"
            >
              Sign in with {methods.oidc.name}
            </a>
            <div className="mt-5 flex items-center gap-3 text-xs text-faint">
              <span className="h-px flex-1 bg-line" />
              <span>or</span>
              <span className="h-px flex-1 bg-line" />
            </div>
          </div>
        ) : null}

        <form onSubmit={submit} noValidate>
          {passwordAllowed ? (
            <Segmented<Mode>
              label="Sign-in method"
              className="mb-5 flex w-full"
              value={mode}
              onChange={(m) => {
                setMode(m);
                setError(null);
              }}
              options={[
                { value: "password", label: "Password" },
                { value: "token", label: "API token" },
              ]}
            />
          ) : null}

          {desktop ? (
            <Field label="Hub address">
              <TextField mono spellCheck={false} autoCapitalize="none" placeholder="http://127.0.0.1:7878" value={address ?? link.base} onValue={setAddress} />
            </Field>
          ) : null}

          {mode === "password" && passwordAllowed ? (
            <>
              <Field label="Username">
                <TextField autoComplete="username" autoCapitalize="none" spellCheck={false} value={username} onValue={setUsername} />
              </Field>
              <Field label="Password" hint={capsLock ? <span className="text-warn">Caps Lock is on</span> : undefined}>
                <SecretInput
                  ref={passwordRef}
                  what="password"
                  autoComplete="current-password"
                  value={password}
                  onKeyUp={onKey}
                  onKeyDown={onKey}
                  onValue={setPassword}
                />
              </Field>
            </>
          ) : (
            <Field
              label="Bearer token"
              hint={
                <>
                  A personal API token from Settings &rarr; Account, or{" "}
                  <code className="font-mono text-fg">TURNOUT_API_TOKEN</code>
                </>
              }
            >
              <SecretInput ref={tokenRef} what="token" placeholder="Paste token" className="font-mono text-xs" value={token} onValue={setTokenValue} />
            </Field>
          )}

          <Button type="submit" variant={methods?.oidc ? "secondary" : "primary"} size="lg" className="mt-2 w-full" busy={busy} disabled={!canSubmit} shortcut="↵">
            Sign in
          </Button>
        </form>
        </main>
      </div>
    </div>
  );
}
