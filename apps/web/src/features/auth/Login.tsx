// Login: Hub admin credentials or a dev bearer token (TURNOUT_API_TOKEN). OWNER: W5.
import { useState, type FormEvent } from "react";
import { errorMessage } from "../../api/client";
import { login, loginWithToken } from "../../store/app";
import { Button, cx, ErrorLine, Field, Input } from "../../components/ui";

type Mode = "password" | "token";

export function Login() {
  const [mode, setMode] = useState<Mode>("password");
  const [username, setUsername] = useState("admin");
  const [password, setPassword] = useState("");
  const [token, setTokenValue] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  async function submit(e: FormEvent) {
    e.preventDefault();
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

  return (
    <div className="flex min-h-dvh items-center justify-center bg-bg p-4">
      <div className="w-full max-w-sm">
        <div className="mb-6 flex items-center gap-2.5">
          <svg width="28" height="28" viewBox="0 0 24 24" aria-hidden className="text-accent">
            <path d="M4 20 L12 4 M12 4 L20 20 M8 13 h8" stroke="currentColor" strokeWidth="2" fill="none" strokeLinecap="round" />
          </svg>
          <div>
            <h1 className="text-base font-semibold tracking-tight">Turnout Code</h1>
            <p className="text-xs text-muted">Sign in to your Hub</p>
          </div>
        </div>

        <form onSubmit={submit} className="rounded-xl border border-line bg-surface p-5">
          <div role="tablist" className="mb-4 grid grid-cols-2 rounded-md border border-line bg-bg p-0.5 text-xs">
            {(["password", "token"] as const).map((m) => (
              <button
                key={m}
                type="button"
                role="tab"
                aria-selected={mode === m}
                onClick={() => {
                  setMode(m);
                  setError(null);
                }}
                className={cx("rounded px-2 py-1.5", mode === m ? "bg-raised text-fg" : "text-muted hover:text-fg")}
              >
                {m === "password" ? "Password" : "API token"}
              </button>
            ))}
          </div>

          <ErrorLine error={error} />

          {mode === "password" ? (
            <>
              <Field label="Username">
                {(id) => <Input id={id} autoComplete="username" value={username} onChange={(e) => setUsername(e.target.value)} />}
              </Field>
              <Field label="Password">
                {(id) => (
                  <Input
                    id={id}
                    type="password"
                    autoComplete="current-password"
                    value={password}
                    onChange={(e) => setPassword(e.target.value)}
                  />
                )}
              </Field>
            </>
          ) : (
            <Field label="Bearer token" hint={<>The Hub's <code className="font-mono">TURNOUT_API_TOKEN</code> from <code className="font-mono">.env</code>.</>}>
              {(id) => (
                <Input
                  id={id}
                  type="password"
                  autoComplete="off"
                  className="font-mono"
                  value={token}
                  onChange={(e) => setTokenValue(e.target.value)}
                />
              )}
            </Field>
          )}

          <Button type="submit" variant="primary" className="mt-1 w-full" busy={busy} disabled={!canSubmit}>
            Sign in
          </Button>
        </form>
      </div>
    </div>
  );
}
