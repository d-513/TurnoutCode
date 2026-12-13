// Login: Hub admin credentials or a dev bearer token (TURNOUT_API_TOKEN). OWNER: W5.
import { useEffect, useRef, useState, type FormEvent, type KeyboardEvent } from "react";
import { errorMessage } from "../../api/client";
import { login, loginWithToken } from "../../store/app";
import { Button, ErrorLine, Field, Input, Segmented } from "../../components/ui";
import { IconEye, IconEyeOff, IconKey, IconLock, TurnoutLogo } from "../../components/icons";

type Mode = "password" | "token";

export function Login() {
  const [mode, setMode] = useState<Mode>("password");
  const [username, setUsername] = useState("admin");
  const [password, setPassword] = useState("");
  const [token, setTokenValue] = useState("");
  const [reveal, setReveal] = useState(false);
  const [capsLock, setCapsLock] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const passwordRef = useRef<HTMLInputElement>(null);
  const tokenRef = useRef<HTMLInputElement>(null);

  // Username is prefilled, so land the cursor where the user needs to type.
  useEffect(() => {
    (mode === "password" ? passwordRef : tokenRef).current?.focus();
  }, [mode]);

  async function submit(e: FormEvent) {
    e.preventDefault();
    if (!canSubmit || busy) return;
    setBusy(true);
    setError(null);
    try {
      if (mode === "password") await login(username.trim(), password);
      else await loginWithToken(token.trim());
    } catch (err) {
      setError(errorMessage(err));
    } finally {
      setBusy(false);
    }
  }

  const canSubmit = mode === "password" ? !!username.trim() && !!password : !!token.trim();
  const onKey = (e: KeyboardEvent<HTMLInputElement>) => setCapsLock(e.getModifierState?.("CapsLock") ?? false);

  return (
    <div className="ambient relative flex min-h-dvh flex-col items-center justify-center overflow-hidden px-4 py-10">
      {/* Faint dotted field that fades toward the edges. */}
      <div
        aria-hidden
        className="dot-grid pointer-events-none absolute inset-0 opacity-60 [mask-image:radial-gradient(ellipse_55%_45%_at_50%_40%,black,transparent)]"
      />

      <main className="relative w-full max-w-[380px] animate-pop-in">
        <div className="mb-7 flex flex-col items-center text-center">
          <TurnoutLogo size={40} />
          <h1 className="mt-5 text-xl font-semibold tracking-[-0.02em] text-fg">Sign in to Turnout</h1>
          <p className="mt-1.5 text-sm text-muted">Connect to your Hub to pick up where your agents left off.</p>
        </div>

        <form
          onSubmit={submit}
          noValidate
          className="rounded-2xl border border-line bg-surface/85 p-5 shadow-modal backdrop-blur-xl sm:p-6"
        >
          <Segmented<Mode>
            label="Sign-in method"
            className="mb-5 flex w-full"
            value={mode}
            onChange={(m) => {
              setMode(m);
              setError(null);
            }}
            options={[
              { value: "password", label: "Password", icon: <IconLock size={13} /> },
              { value: "token", label: "API token", icon: <IconKey size={13} /> },
            ]}
          />

          <ErrorLine error={error} />

          {mode === "password" ? (
            <>
              <Field label="Username">
                {(id) => (
                  <Input
                    id={id}
                    autoComplete="username"
                    autoCapitalize="none"
                    spellCheck={false}
                    className="h-9"
                    value={username}
                    onChange={(e) => setUsername(e.target.value)}
                  />
                )}
              </Field>
              <Field label="Password" hint={capsLock ? <span className="text-warn">Caps Lock is on</span> : undefined}>
                {(id) => (
                  <div className="relative">
                    <Input
                      id={id}
                      ref={passwordRef}
                      type={reveal ? "text" : "password"}
                      autoComplete="current-password"
                      className="h-9 pr-9"
                      value={password}
                      onKeyUp={onKey}
                      onKeyDown={onKey}
                      onChange={(e) => setPassword(e.target.value)}
                    />
                    <button
                      type="button"
                      aria-label={reveal ? "Hide password" : "Show password"}
                      aria-pressed={reveal}
                      onClick={() => setReveal((r) => !r)}
                      className="absolute inset-y-0 right-0 flex w-9 items-center justify-center rounded-r-md text-faint transition-colors hover:text-fg"
                    >
                      {reveal ? <IconEyeOff size={15} /> : <IconEye size={15} />}
                    </button>
                  </div>
                )}
              </Field>
            </>
          ) : (
            <Field
              label="Bearer token"
              hint={
                <>
                  The Hub&rsquo;s <code className="font-mono text-muted">TURNOUT_API_TOKEN</code> from{" "}
                  <code className="font-mono text-muted">.env</code>
                </>
              }
            >
              {(id) => (
                <Input
                  id={id}
                  ref={tokenRef}
                  type="password"
                  autoComplete="off"
                  spellCheck={false}
                  placeholder="Paste token"
                  className="h-9 font-mono text-xs"
                  value={token}
                  onChange={(e) => setTokenValue(e.target.value)}
                />
              )}
            </Field>
          )}

          <Button type="submit" variant="primary" size="lg" className="mt-2 w-full" busy={busy} disabled={!canSubmit} shortcut="↵">
            Sign in
          </Button>
        </form>

        <p className="mt-6 text-center text-2xs text-faint">
          Self-hosted Hub at <span className="font-mono text-muted">{location.host || "localhost"}</span>
        </p>
      </main>
    </div>
  );
}
