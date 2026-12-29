// A dashboard's page in its frame: the address it is served at (by the Hub; without it, on the desktop, by the app from
// the files here), and the bridge to it.
//
// What the page has in it (a form half filled in, where it was scrolled) lives only there, so the frame is loaded again
// only when the dashboard's files change, when asked, and, shortly before its address runs out, if nobody has touched it.
// The Hub going away or coming back leaves it alone.
import { useEffect, useLayoutEffect, useRef, useState } from "react";
import type { Dashboard, ProjectId } from "../../bindings";
import { api, errorMessage } from "../../api/client";
import { hubUrl, onThisComputer, useHubLink } from "../../api/hub";
import { Button, EmptyState, ErrorLine } from "../../components/ui";
import { useMedia } from "../../lib/media";
import { navigate } from "../../lib/router";
import { dashboardFrameUrl } from "../../lib/tauri";
import { appStore, useApp } from "../../store/app";
import { createBridge, readTheme } from "./bridge";
import { titleOf } from "./words";

/** Scripts and forms; no login, no popups, no way out of the frame. */
const SANDBOX = "allow-scripts allow-forms";
/** The address is asked for again this long before it runs out, but never in a hurry (clocks differ). */
const RENEW_BEFORE = 60_000;
const RENEW_AT_LEAST = 10 * 60_000;
/** News of its data reaches the page at most this often. */
const CHANGED_MS = 200;

type Loaded = { url: string; expires: number; n: number };

/** A page asks for a chat only right after the user did something: it can't send them away by itself. Having the focus says
 *  less (it keeps that after one click, and may take it itself), so it counts only where the browser doesn't tell. */
const asked = (frame: HTMLIFrameElement | null) => navigator.userActivation?.isActive ?? document.activeElement === frame;

/** The chat, if it is one of this project. */
async function findChat(projectId: ProjectId, id: string): Promise<boolean> {
  const s = appStore.get();
  if (s.graphs[projectId]?.lanes.some((l) => l.blocks.some((b) => b.id === id))) return true;
  const chat = s.details[id]?.block ?? (await api.getBlock(id).then((d) => d.block, () => null));
  return chat?.project_id === projectId;
}

export function DashboardFrame({ dashboard: d, reload, onKept }: { dashboard: Dashboard; /** Goes up to load it again. */ reload: number; /** It was answered from this device's copy, from then. */ onKept: (at: number) => void }) {
  const projectId = d.project_id;
  const offline = useHubLink().state === "offline";
  const frame = useRef<HTMLIFrameElement>(null);
  const touched = useRef(false);

  // --- where it is --------------------------------------------------------------------------
  const [at, setAt] = useState<Loaded | null>(null);
  const [failed, setFailed] = useState<string | null>(null);
  const [renewed, setRenewed] = useState(0);
  const want = `${d.updated_at} ${reload} ${renewed}`;
  const have = useRef<string | null>(null);
  useEffect(() => {
    if (have.current === want) return;
    let live = true;
    const address = offline
      ? dashboardFrameUrl(projectId, d.name).then((url) => url && { url, expires: Infinity })
      : api.dashboardView(projectId, d.name).then((v) => ({ url: hubUrl(v.url), expires: v.expires_at }));
    address.then(
      (a) => {
        if (!live || !a) return;
        have.current = want;
        touched.current = false;
        setFailed(null);
        setAt((was) => ({ ...a, n: (was?.n ?? 0) + 1 }));
      },
      (e) => live && setFailed(errorMessage(e)),
    );
    return () => {
      live = false;
    };
  }, [projectId, d.name, want, offline]);

  useEffect(() => {
    if (!at || at.expires === Infinity) return;
    const t = setTimeout(() => !touched.current && setRenewed((n) => n + 1), Math.max(RENEW_AT_LEAST, at.expires - Date.now() - RENEW_BEFORE));
    return () => clearTimeout(t);
  }, [at]);

  // --- talking to it ------------------------------------------------------------------------
  const now = useRef({ offline, onKept });
  now.current = { offline, onKept };
  const [bridge] = useState(() => {
    const chat = async (id: string) => {
      if (asked(frame.current) && (await findChat(projectId, id)) && frame.current) navigate({ name: "block", blockId: id, tab: "session" });
    };
    return createBridge({
      window: () => frame.current?.contentWindow ?? null,
      call: (fn, args) =>
        api.callDashboard(projectId, d.name, { function: fn, args }).then(
          (r) => {
            if (r.kept_at) now.current.onKept(r.kept_at);
            return r.value;
          },
          (e) => Promise.reject(new Error(errorMessage(e))),
        ),
      openChat: (id) => void chat(id),
      theme: readTheme,
      offline: () => now.current.offline,
    });
  });
  useEffect(() => {
    const onMessage = (e: MessageEvent) => bridge.receive(e);
    // A click into a frame takes the focus out of this window.
    const onBlur = () => {
      if (frame.current && document.activeElement === frame.current) touched.current = true;
    };
    window.addEventListener("message", onMessage);
    window.addEventListener("blur", onBlur);
    return () => {
      window.removeEventListener("message", onMessage);
      window.removeEventListener("blur", onBlur);
      bridge.reset();
    };
  }, [bridge]);
  // Reset synchronously on commit so a fast iframe (or MutationObserver in tests) cannot deliver
  // `ready` before a passive effect clears it back to false.
  useLayoutEffect(() => bridge.reset(), [bridge, at?.n]);

  useEffect(() => bridge.link(), [bridge, offline]);
  const dark = useMedia("(prefers-color-scheme: dark)");
  useEffect(() => bridge.theme(), [bridge, dark]);
  const rev = useApp((s) => s.dashboardDataRevs[`${projectId}/${d.name}`] ?? 0);
  // What was announced while the stream was down was missed.
  const connected = useApp((s) => s.connection === "open");
  const told = useRef(`${rev} ${connected}`);
  const telling = useRef<ReturnType<typeof setTimeout> | null>(null);
  useEffect(() => {
    if (!connected) told.current = "";
    else if (told.current !== `${rev} ${connected}`) {
      told.current = `${rev} ${connected}`;
      telling.current ??= setTimeout(() => {
        telling.current = null;
        bridge.changed();
      }, CHANGED_MS);
    }
  }, [bridge, rev, connected]);
  useEffect(() => () => clearTimeout(telling.current ?? undefined), []);

  if (at)
    return <iframe key={at.n} ref={frame} title={titleOf(d)} src={at.url} sandbox={SANDBOX} referrerPolicy="no-referrer" className="min-h-0 w-full flex-1 bg-bg" />;
  return (
    <div className="px-4 py-6 desk:px-8">
      {offline ? (
        <EmptyState title="This page needs the Hub">
          {onThisComputer() ? "The Hub can't be reached, and the dashboard's files are not on this computer." : "The Hub can't be reached right now. The page opens here as soon as it is back."}
        </EmptyState>
      ) : failed ? (
        <>
          <ErrorLine error={failed} />
          <Button size="sm" onClick={() => setRenewed((n) => n + 1)}>
            Try again
          </Button>
        </>
      ) : null}
    </div>
  );
}
