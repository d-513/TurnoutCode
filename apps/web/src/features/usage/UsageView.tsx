// Usage page (`#/usage`): per-harness subscription quotas, rate-limit windows, and local CLI stats
// fetched from the first online `turnoutd` node that has each harness.
import { useCallback, useEffect, useMemo, useState } from "react";
import type { HarnessUsage, UsageResponse, UsageWindow } from "../../bindings";
import { api, errorMessage, isOffline } from "../../api/client";
import { NEEDS_HUB, onHubBack, useHubLink } from "../../api/hub";
import { AgentLogo } from "../../components/AgentLogo";
import { IconMonitor } from "../../components/icons";
import { PageHeader } from "../../components/Layout";
import { Button, ButtonLink, cx, EmptyState, Skeleton, toneText } from "../../components/ui";
import { harnessLabel, relativeTime } from "../../lib/format";
import {
  barTone,
  formatCompactNumber,
  formatCredits,
  formatExactReset,
  formatPercent,
  formatReset,
  formatUsd,
  formatWindowCounts,
  groupWindows,
  partitionUsage,
  remainingPercent,
  statusMeta,
} from "./format";

export function UsageView() {
  const [data, setData] = useState<UsageResponse | null>(null);
  const [loading, setLoading] = useState(true);
  const [refreshing, setRefreshing] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  const [now, setNow] = useState(() => Date.now());
  const offline = useHubLink().state === "offline";

  const load = useCallback(async (refresh: boolean) => {
    if (refresh) setRefreshing(true);
    else setLoading(true);
    setErr(null);
    try {
      const resp = await api.getUsage(refresh);
      setData(resp);
      setNow(Date.now());
    } catch (e) {
      setErr(isOffline(e) ? NEEDS_HUB : errorMessage(e));
    } finally {
      setLoading(false);
      setRefreshing(false);
    }
  }, []);

  useEffect(() => {
    void load(false);
    return onHubBack(() => void load(false));
  }, [load]);

  // Keep reset countdowns and "updated X ago" fresh once a minute.
  useEffect(() => {
    const id = setInterval(() => setNow(Date.now()), 60_000);
    return () => clearInterval(id);
  }, []);

  const { active, otherInstalled, notInstalled } = useMemo(
    () => partitionUsage(data?.harnesses ?? []),
    [data],
  );

  const subtitle = useMemo(() => {
    if (!data) return undefined;
    const parts: string[] = [];
    if (data.online_nodes > 0) {
      parts.push(`${data.online_nodes} online ${data.online_nodes === 1 ? "node" : "nodes"}`);
    }
    if (offline || data.cached) parts.push("cached");
    parts.push(`updated ${relativeTime(data.fetched_at, now)}`);
    return parts.join(", ");
  }, [data, offline, now]);

  return (
    <div className="mx-auto w-full max-w-4xl px-4 pt-8 pb-16 md:px-8">
      <PageHeader
        title="Usage"
        subtitle={subtitle}
        actions={
          <Button
            variant="secondary"
            size="sm"
            busy={refreshing}
            disabled={offline || loading}
            title={offline ? NEEDS_HUB : "Query nodes for fresh usage"}
            onClick={() => void load(true)}
          >
            Refresh
          </Button>
        }
      />

      <header className="mb-8 flex flex-col gap-1">
        <h2 className="text-xl font-semibold tracking-tight text-fg">Usage</h2>
        <p className="text-sm text-muted">
          Subscription quotas, rate-limit windows, and local activity queried from the first online node with each agent.
        </p>
      </header>

      {err && !data ? (
        <EmptyState
          title={offline ? "Usage is unavailable offline" : "Could not load usage"}
          description={err}
          action={
            !offline ? (
              <Button variant="secondary" size="sm" onClick={() => void load(true)}>
                Try again
              </Button>
            ) : undefined
          }
        />
      ) : loading && !data ? (
        <UsageSkeleton />
      ) : data && data.online_nodes === 0 && active.length === 0 && otherInstalled.length === 0 ? (
        <EmptyState
          title="No online nodes"
          description="Connect a computer running turnoutd to inspect agent quotas and usage."
          action={
            <ButtonLink href="#/nodes" variant="secondary" size="sm">
              Open Nodes
            </ButtonLink>
          }
        />
      ) : data ? (
        <div className="flex flex-col gap-12">
          {err ? (
            <p role="alert" className="text-sm text-err">
              {err}
            </p>
          ) : null}

          {active.length > 0 ? (
            <section aria-label="Agent usage">
              <div className="divide-y divide-line border-y border-line">
                {active.map((h) => (
                  <ActiveHarnessRow key={h.harness} usage={h} now={now} />
                ))}
              </div>
            </section>
          ) : null}

          {otherInstalled.length > 0 ? (
            <section aria-label="Other installed agents" className="flex flex-col gap-3">
              <h3 className="text-base font-semibold tracking-tight text-fg">
                {active.length > 0 ? "Other installed agents" : "Installed agents"}
              </h3>
              <div className="divide-y divide-line border-y border-line">
                {otherInstalled.map((h) => (
                  <OtherHarnessRow key={h.harness} usage={h} />
                ))}
              </div>
            </section>
          ) : null}

          {notInstalled.length > 0 ? (
            <footer className="text-xs text-faint">
              Not installed on any online node: {notInstalled.map((h) => harnessLabel(h.harness)).join(", ")}
            </footer>
          ) : null}
        </div>
      ) : null}
    </div>
  );
}

function ActiveHarnessRow({ usage: h, now }: { usage: HarnessUsage; now: number }) {
  const groups = useMemo(() => groupWindows(h.windows), [h.windows]);
  const creditSummary = h.credits ? formatCredits(h.credits) : null;
  const identityFacts = [h.plan, h.account].filter(Boolean).join(", ");
  const hasDetails = groups.length > 0 || h.local_stats != null || creditSummary != null || h.extra.length > 0;

  return (
    <article aria-label={harnessLabel(h.harness)} className="flex flex-col gap-4 py-5">
      <div className="flex flex-wrap items-baseline justify-between gap-x-4 gap-y-1">
        <div className="flex min-w-0 items-center gap-2.5">
          <AgentLogo agent={h.harness} size={18} mono className="shrink-0 text-fg" />
          <h3 className="text-base font-semibold tracking-tight text-fg">{harnessLabel(h.harness)}</h3>
          {identityFacts ? <span className="truncate text-xs text-muted">{identityFacts}</span> : null}
        </div>
        {h.node_name ? (
          <span className="inline-flex shrink-0 items-center gap-1.5 text-xs text-faint">
            <IconMonitor size={12} className="shrink-0" />
            <span className="font-mono">{h.node_name}</span>
          </span>
        ) : null}
      </div>

      {groups.length > 0 ? (
        <div className="flex flex-col gap-4 pl-7">
          {groups.map((g, gi) => (
            <div key={g.group ?? `ungrouped-${gi}`} className="flex flex-col gap-2.5">
              {g.group ? (
                <div className="flex flex-wrap items-baseline gap-x-2 gap-y-0.5">
                  <span className="text-xs font-medium text-fg">{g.group}</span>
                  {g.detail ? <span className="text-xs text-faint">{g.detail}</span> : null}
                </div>
              ) : null}
              <div className="flex flex-col gap-3">
                {g.items.map((w, wi) => (
                  <WindowRow key={`${w.label}-${wi}`} window={w} now={now} />
                ))}
              </div>
            </div>
          ))}
        </div>
      ) : null}

      {h.local_stats ? (
        <dl className="grid grid-cols-2 gap-x-6 gap-y-2 pl-7 sm:grid-cols-4">
          <StatItem label={`Sessions (${h.local_stats.period})`} value={h.local_stats.sessions.toLocaleString()} />
          <StatItem label="Prompts" value={h.local_stats.prompts.toLocaleString()} />
          <StatItem
            label="Tokens (in / out)"
            value={`${formatCompactNumber(h.local_stats.input_tokens)} / ${formatCompactNumber(h.local_stats.output_tokens)}`}
          />
          <StatItem
            label="Estimated cost"
            value={h.local_stats.cost_usd != null ? formatUsd(h.local_stats.cost_usd) : "—"}
          />
        </dl>
      ) : null}

      {creditSummary || h.extra.length > 0 ? (
        <div className="flex flex-wrap gap-x-6 gap-y-1 pl-7 text-xs text-muted">
          {creditSummary ? (
            <span>
              <span className="text-faint">Extra usage:</span> <span className="tabular-nums text-fg">{creditSummary}</span>
            </span>
          ) : null}
          {h.extra.map((f, i) => (
            <span key={`${f.label}-${i}`}>
              <span className="text-faint">{f.label}:</span> <span className="text-muted">{f.value}</span>
            </span>
          ))}
        </div>
      ) : null}

      {!hasDetails ? <p className="pl-7 text-xs text-faint">No active quota windows reported.</p> : null}
    </article>
  );
}

function WindowRow({ window: w, now }: { window: UsageWindow; now: number }) {
  const remaining = remainingPercent(w.used_percent);
  const tone = barTone(remaining);
  const counts = formatWindowCounts(w);
  const reset = formatReset(w.resets_at, now);
  const exactReset = formatExactReset(w.resets_at);

  return (
    <div className="flex flex-col gap-1.5">
      <div className="flex flex-wrap items-baseline justify-between gap-x-4 gap-y-0.5 text-sm">
        <span className="font-medium text-fg">{w.label}</span>
        <div className="flex flex-wrap items-baseline gap-x-3 gap-y-0.5 text-xs tabular-nums">
          {w.unlimited ? (
            <span className="text-muted">Unlimited</span>
          ) : (
            <>
              {counts ? <span className="text-muted">{counts}</span> : null}
              {remaining != null ? (
                <span className={cx("font-medium", tone === "err" ? "text-err" : tone === "warn" ? "text-warn" : "text-fg")}>
                  {formatPercent(remaining)} remaining
                </span>
              ) : null}
            </>
          )}
          {reset ? (
            <span className="text-faint" title={exactReset}>
              {reset}
            </span>
          ) : null}
        </div>
      </div>

      {!w.unlimited && remaining != null ? (
        <div
          role="progressbar"
          aria-label={w.group ? `${w.group} ${w.label}` : w.label}
          aria-valuemin={0}
          aria-valuemax={100}
          aria-valuenow={Math.round(remaining)}
          aria-valuetext={`${formatPercent(remaining)} remaining`}
          className="h-1.5 w-full overflow-hidden rounded-full bg-fg/[0.08]"
        >
          <div
            className={cx(
              "h-full rounded-full",
              tone === "err" ? "bg-err" : tone === "warn" ? "bg-warn" : "bg-fg",
            )}
            style={{ width: `${remaining}%` }}
          />
        </div>
      ) : null}
    </div>
  );
}

function StatItem({ label, value }: { label: string; value: string }) {
  return (
    <div className="flex flex-col gap-0.5">
      <dt className="text-xs text-faint">{label}</dt>
      <dd className="text-sm font-medium tabular-nums text-fg">{value}</dd>
    </div>
  );
}

function OtherHarnessRow({ usage: h }: { usage: HarnessUsage }) {
  const meta = statusMeta(h.status);
  return (
    <div className="flex flex-col gap-1 py-3.5">
      <div className="flex flex-wrap items-baseline justify-between gap-x-4 gap-y-1">
        <div className="flex min-w-0 items-center gap-2.5">
          <AgentLogo agent={h.harness} size={16} mono className="shrink-0 text-muted" />
          <span className="text-sm font-medium text-fg">{harnessLabel(h.harness)}</span>
          {h.plan ? <span className="text-xs text-faint">{h.plan}</span> : null}
        </div>
        <div className="flex shrink-0 items-center gap-3 text-xs">
          {h.node_name ? (
            <span className="inline-flex items-center gap-1 font-mono text-faint">
              <IconMonitor size={12} className="shrink-0" />
              {h.node_name}
            </span>
          ) : null}
          <span className={cx("font-medium", toneText(meta.tone))}>{meta.label}</span>
        </div>
      </div>
      {h.error ? <p className="pl-6.5 text-xs text-muted">{h.error}</p> : null}
    </div>
  );
}

function UsageSkeleton() {
  return (
    <div aria-busy="true" className="divide-y divide-line border-y border-line">
      {[0, 1, 2].map((i) => (
        <div key={i} className="flex flex-col gap-3 py-5">
          <div className="flex items-center justify-between gap-4">
            <Skeleton className="h-5 w-36" />
            <Skeleton className="h-4 w-24" />
          </div>
          <div className="flex flex-col gap-2 pl-7">
            <Skeleton className="h-3.5 w-full" />
            <Skeleton className="h-2 w-full" />
          </div>
        </div>
      ))}
    </div>
  );
}
