// Settings → Agents (`#/settings/agents/<agent>[/compare]`): a list of agents with one honest line
// each, and next to it what the chosen agent brings into every chat and whether the nodes agree.
import { useCallback, useEffect, useRef, useState } from "react";
import type { AgentAccess, AgentSyncReport, HarnessKind, HarnessProfileMeta } from "../../../bindings";
import { api, errorMessage } from "../../../api/client";
import { AgentLogo } from "../../../components/AgentLogo";
import { Button, cx, Dot, ErrorLine, Segmented, Skeleton, toneText } from "../../../components/ui";
import { IconBack, IconKey } from "../../../components/icons";
import { harnessLabel } from "../../../lib/format";
import { href, navigate, useRoute } from "../../../lib/router";
import { notify } from "../../../store/app";
import { AGENTS, Cmd, INSTALL, LOCAL_AGENTS, MAIN_AGENTS } from "./catalog";
import { agentTruth, listed, matrix, needsLook, plural, setupSummary } from "./compare";
import { CompareTab, useNarrow } from "./CompareTab";
import { RemoveButton } from "./parts";
import { SetupTab } from "./SetupTab";

/** `undefined`: not asked yet, `null`: the check failed. */
type Reports = Partial<Record<HarnessKind, AgentSyncReport | null>>;

export function AgentSettings() {
  const route = useRoute();
  const narrow = useNarrow();
  const [access, setAccess] = useState<AgentAccess[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [reports, setReports] = useState<Reports>({});
  const [checking, setChecking] = useState<Set<HarnessKind>>(new Set());

  const asked = route.name === "settings" ? AGENTS.find((h) => h === route.agent) : undefined;
  const current = asked ?? "claude_code";
  const compare = route.name === "settings" && !!route.compare;

  const load = useCallback(() => {
    api.listAgentAccess().then(
      (a) => {
        setAccess([...a].sort((x, y) => AGENTS.indexOf(x.harness) - AGENTS.indexOf(y.harness)));
        setError(null);
      },
      (e) => setError(errorMessage(e)),
    );
  }, []);
  useEffect(load, [load]);

  const check = useCallback(async (h: HarnessKind) => {
    setChecking((s) => new Set(s).add(h));
    const r = await api.agentSync(h).catch(() => null);
    // A failed re-check keeps what is on screen; only a first failure is an unknown.
    setReports((old) => ({ ...old, [h]: r ?? old[h] ?? null }));
    setChecking((s) => {
      const n = new Set(s);
      n.delete(h);
      return n;
    });
  }, []);
  // Every check asks every node, so the agent on screen goes first and the rest follow in turn.
  const first = useRef(current);
  const loaded = !!access;
  useEffect(() => {
    if (!loaded) return;
    let live = true;
    void (async () => {
      for (const h of [first.current, ...AGENTS.filter((x) => x !== first.current)]) {
        if (!live) return;
        await check(h);
      }
    })();
    return () => {
      live = false;
    };
  }, [loaded, check]);

  if (error) return <BrokenStore error={error} onFixed={load} />;
  if (!access)
    return (
      <div className="grid gap-8 md:grid-cols-[14rem_minmax(0,1fr)]">
        <Skeleton className="h-80 rounded-xl" />
        <Skeleton className="h-96 rounded-xl max-md:hidden" />
      </div>
    );

  const a = access.find((x) => x.harness === current) ?? access[0];
  const changed = (hs: HarnessKind[]) => {
    load();
    // A setup can be shared by several agents.
    const all = new Set(hs.flatMap((h) => [h, ...(access.find((x) => x.harness === h)?.shared_with ?? [])]));
    all.forEach((h) => void check(h));
  };
  const group = (kinds: HarnessKind[]) => access.filter((x) => kinds.includes(x.harness));

  return (
    <div className="grid gap-x-8 md:grid-cols-[14rem_minmax(0,1fr)]">
      <nav aria-label="Agents" className={cx("md:sticky md:top-0 md:self-start", asked && "max-md:hidden")}>
        <AgentList agents={group(MAIN_AGENTS)} reports={reports} current={a?.harness} asked={asked} />
        {group(LOCAL_AGENTS).length ? <h2 className="mt-5 mb-1.5 px-2.5 text-xs font-medium text-faint">Local models</h2> : null}
        <AgentList agents={group(LOCAL_AGENTS)} reports={reports} current={a?.harness} asked={asked} />
      </nav>
      {a && (asked || !narrow) ? (
        <div className="min-w-0">
          <a href={href({ name: "settings", tab: "agents" })} className="-ml-1 mb-4 inline-flex h-9 items-center gap-1.5 px-1 text-xs text-muted hover:text-fg md:hidden">
            <IconBack size={14} />
            All agents
          </a>
          <Detail key={a.harness} access={a} agents={access} report={reports[a.harness]} checking={checking.has(a.harness)} compare={compare} onRefresh={() => void check(a.harness)} onChanged={changed} />
        </div>
      ) : null}
    </div>
  );
}

const attention = (r: AgentSyncReport | null | undefined) => (r ? matrix(r).filter(needsLook).length : 0);

function AgentList({ agents, reports, current, asked }: { agents: AgentAccess[]; reports: Reports; current?: HarnessKind; asked?: HarnessKind }) {
  return (
    <ul className="space-y-0.5">
      {agents.map((a) => {
        const r = reports[a.harness];
        const t = r === undefined ? null : agentTruth(a.harness, r);
        const n = attention(r);
        return (
          <li key={a.harness}>
            <a
              href={href({ name: "settings", tab: "agents", agent: a.harness })}
              aria-current={a.harness === current ? "page" : undefined}
              className={cx(
                "flex min-h-13 items-center gap-3 rounded-lg px-2.5 py-2 transition-colors hover:bg-white/[0.04]",
                // On phones the list stands alone, so nothing is selected until something is opened.
                a.harness === current && (asked ? "bg-white/[0.06]" : "md:bg-white/[0.06]"),
              )}
            >
              <AgentLogo agent={a.harness} size={22} className={cx(t?.state === "missing" && "opacity-45 grayscale")} />
              <span className="min-w-0 flex-1">
                <span className={cx("block truncate text-sm font-medium", t?.state === "missing" ? "text-muted" : "text-fg")}>{harnessLabel(a.harness)}</span>
                <span className={cx("block truncate text-xs", t?.state === "sign_in" ? "text-warn" : "text-faint")}>{t ? t.label : "Checking…"}</span>
              </span>
              {n ? (
                <span className="shrink-0 text-xs text-warn tabular-nums" title={`${plural(n, "thing")} to compare`} aria-label={`${plural(n, "thing")} to compare`}>
                  {n}
                </span>
              ) : null}
            </a>
          </li>
        );
      })}
    </ul>
  );
}

function Detail({
  access: a,
  agents,
  report,
  checking,
  compare,
  onRefresh,
  onChanged,
}: {
  access: AgentAccess;
  agents: AgentAccess[];
  report: AgentSyncReport | null | undefined;
  checking: boolean;
  compare: boolean;
  onRefresh: () => void;
  onChanged: (hs: HarnessKind[]) => void;
}) {
  const name = harnessLabel(a.harness);
  const truth = report === undefined ? null : agentTruth(a.harness, report);
  const n = attention(report);
  const set = setupSummary(a);
  const install = INSTALL[a.harness];
  return (
    <article aria-label={name}>
      <header className="mb-6 flex flex-wrap items-center gap-x-4 gap-y-4">
        <AgentLogo agent={a.harness} size={32} />
        <div className="min-w-0 flex-1">
          <h2 className="text-lg font-semibold text-fg">{name}</h2>
          <p className="flex flex-wrap items-center gap-x-2 text-xs">
            {truth ? (
              <span className={cx("inline-flex items-center gap-1.5", truth.tone === "ok" ? "text-muted" : toneText(truth.tone))}>
                <Dot tone={truth.tone} className="size-1.5" />
                {truth.label}
              </span>
            ) : (
              <span className="text-faint">Checking your nodes…</span>
            )}
            {set ? <span className="text-faint">{set}</span> : null}
          </p>
        </div>
        <Segmented<"setup" | "compare">
          label={name}
          className="max-sm:w-full max-sm:*:flex-1"
          value={compare ? "compare" : "setup"}
          onChange={(v) => navigate({ name: "settings", tab: "agents", agent: a.harness, compare: v === "compare" })}
          options={[
            { value: "setup", label: "Setup" },
            {
              value: "compare",
              label: (
                <>
                  Compare nodes
                  {n ? <span className="ml-1.5 text-warn tabular-nums">{n}</span> : null}
                </>
              ),
            },
          ]}
        />
      </header>

      {a.shared_with.length ? (
        <p className="mb-6 rounded-lg bg-white/[0.03] px-3.5 py-2.5 text-xs text-muted">
          Shares its setup with <span className="text-fg">{listed(a.shared_with.map(harnessLabel))}</span>. Changes here apply there too.
        </p>
      ) : null}
      {truth?.state === "missing" ? (
        <p className="mb-6 rounded-lg bg-white/[0.03] px-3.5 py-2.5 text-xs leading-relaxed text-pretty text-muted">
          None of the nodes that are online has {name}.{" "}
          {install ? (
            <>
              Install it with <Cmd>{install}</Cmd>.
            </>
          ) : (
            "Install it on a computer and it shows up here."
          )}{" "}
          What you set up now is ready for it.
        </p>
      ) : null}

      {compare ? (
        <CompareTab access={a} report={report} checking={checking} onRefresh={onRefresh} onChanged={onChanged} />
      ) : (
        <SetupTab access={a} agents={agents} report={report} onChanged={onChanged} />
      )}
    </article>
  );
}

/** The stored setup can't be read (typically the Hub's secret key changed): offer a way out. */
function BrokenStore({ error, onFixed }: { error: string; onFixed: () => void }) {
  const [profiles, setProfiles] = useState<HarnessProfileMeta[]>([]);
  useEffect(() => {
    api.listHarnessProfiles().then(setProfiles, () => {});
  }, []);
  const remove = (id: string) =>
    void api.deleteHarnessProfile(id).then(
      () => {
        setProfiles((l) => l.filter((x) => x.id !== id));
        onFixed();
      },
      (e) => notify("error", errorMessage(e)),
    );
  return (
    <div className="max-w-2xl">
      <ErrorLine error={error} />
      {profiles.length ? (
        <>
          <p className="mb-3 text-xs text-muted">Put the old key back, or remove the setups that can't be read and add them again.</p>
          <ul className="divide-y divide-line rounded-xl border border-line bg-surface" aria-label="Stored setups">
            {profiles.map((p) => (
              <li key={p.id} className="flex min-h-11 items-center gap-3 pr-2 pl-4">
                <IconKey size={14} className="shrink-0 text-faint" />
                <span className="min-w-0 flex-1 truncate text-sm text-fg">{p.name}</span>
                <RemoveButton what={p.name} onClick={() => remove(p.id)} />
              </li>
            ))}
          </ul>
        </>
      ) : null}
      <Button className="mt-3" onClick={onFixed}>
        Try again
      </Button>
    </div>
  );
}
