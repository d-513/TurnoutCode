// OAuth 2.1 authorization consent screen (`#/oauth/authorize?...`) for external MCP clients.
// Rendered after the user is signed into the Hub; displays client identity, redirect URI,
// and requested scopes, and issues a single-use PKCE authorization code only on explicit approval.
import { useEffect, useState } from "react";
import type { OAuthConsentInfo } from "../../bindings";
import { api, errorMessage } from "../../api/client";
import { useApp } from "../../store/app";
import { Button, ErrorLine, Spinner } from "../../components/ui";
import { TurnoutLogo } from "../../components/icons";

export function OAuthAuthorize({
  params,
  onRedirect = (url) => window.location.assign(url),
}: {
  params: Record<string, string>;
  onRedirect?: (url: string) => void;
}) {
  const user = useApp((s) => s.currentUser);
  const [info, setInfo] = useState<OAuthConsentInfo | null>(null);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState<"approve" | "deny" | null>(null);

  const clientId = params.client_id ?? "";
  const redirectUri = params.redirect_uri ?? "";
  const scope = params.scope ?? "";
  const state = params.state ?? "";
  const codeChallenge = params.code_challenge ?? "";
  const codeChallengeMethod = params.code_challenge_method ?? "";
  const resource = params.resource ?? "";

  useEffect(() => {
    let live = true;
    setLoading(true);
    setError(null);
    api
      .oauthAuthorizeInfo({
        response_type: params.response_type || "code",
        client_id: clientId,
        redirect_uri: redirectUri,
        scope: scope || undefined,
        state: state || undefined,
        code_challenge: codeChallenge,
        code_challenge_method: codeChallengeMethod,
        resource: resource || undefined,
      })
      .then(
        (res) => {
          if (!live) return;
          setInfo(res);
          setLoading(false);
        },
        (err) => {
          if (!live) return;
          setError(errorMessage(err));
          setLoading(false);
        },
      );
    return () => {
      live = false;
    };
  }, [params.response_type, clientId, redirectUri, scope, state, codeChallenge, codeChallengeMethod, resource]);

  async function decide(approved: boolean) {
    if (busy || !info) return;
    setBusy(approved ? "approve" : "deny");
    setError(null);
    try {
      const res = await api.oauthAuthorizeDecision({
        approved,
        client_id: info.client_id,
        redirect_uri: info.redirect_uri,
        scope: scope || info.scopes.map((s) => s.name).join(" "),
        state: info.state,
        code_challenge: codeChallenge,
        code_challenge_method: codeChallengeMethod,
        resource: info.resource,
      });
      onRedirect(res.redirect_to);
    } catch (err) {
      setError(errorMessage(err));
      setBusy(null);
    }
  }

  return (
    <div className="flex min-h-dvh flex-col justify-center px-6 py-10 sm:items-center">
      <main className="w-full max-w-[28rem]">
        <div className="mb-6">
          <TurnoutLogo size={36} />
          <h1 className="mt-5 text-2xl font-semibold tracking-[-0.02em] text-fg">
            Authorize MCP client
          </h1>
          <p className="mt-1 text-sm text-muted">
            {user ? (
              <>
                Signed in as <span className="font-mono text-xs text-fg">@{user.username}</span>
              </>
            ) : (
              "Confirm whether this external agent may access your Turnout Hub account."
            )}
          </p>
        </div>

        <ErrorLine error={error} />

        {loading ? (
          <div className="flex items-center gap-2.5 rounded-lg border border-line bg-surface px-4 py-6 text-sm text-muted">
            <Spinner />
            <span>Verifying authorization request…</span>
          </div>
        ) : info ? (
          <div className="rounded-lg border border-line bg-surface">
            <div className="border-b border-line px-4 py-3.5">
              <div className="text-xs font-medium text-muted">Application</div>
              <div className="mt-1 text-base font-semibold text-fg">{info.client_name}</div>
              {info.client_uri ? (
                <div className="mt-0.5 break-all font-mono text-xs text-muted">{info.client_uri}</div>
              ) : null}
              <div className="mt-2 break-all font-mono text-[11px] text-faint">
                Redirect: {info.redirect_uri}
              </div>
            </div>

            <div className="border-b border-line px-4 py-3.5">
              <div className="text-xs font-medium text-muted">Requested permissions</div>
              <ul className="mt-2 space-y-2">
                {info.scopes.map((s) => (
                  <li key={s.name} className="rounded-md border border-line bg-bg px-3 py-2">
                    <div className="font-mono text-xs font-medium text-fg">{s.name}</div>
                    <p className="mt-0.5 text-xs text-muted">{s.description}</p>
                  </li>
                ))}
              </ul>
            </div>

            <div className="px-4 py-3.5">
              <p className="mb-3.5 text-xs text-muted">
                Access is strictly limited to your own projects, chats, nodes, and artifacts. You can revoke this client at any time in Settings &rarr; Account.
              </p>
              <div className="flex items-center justify-end gap-2">
                <Button
                  variant="ghost"
                  disabled={busy !== null}
                  busy={busy === "deny"}
                  onClick={() => void decide(false)}
                >
                  Deny
                </Button>
                <Button
                  variant="primary"
                  disabled={busy !== null}
                  busy={busy === "approve"}
                  onClick={() => void decide(true)}
                >
                  Approve access
                </Button>
              </div>
            </div>
          </div>
        ) : (
          <div className="rounded-lg border border-line bg-surface px-4 py-4 text-sm text-muted">
            This OAuth request is invalid or incomplete. Return to the MCP client and start authorization again.
          </div>
        )}
      </main>
    </div>
  );
}
