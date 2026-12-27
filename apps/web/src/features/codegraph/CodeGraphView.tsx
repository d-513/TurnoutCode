// Project Code Graph view: live indexing status, settings, and query explorer.
import { useEffect, useMemo, useState, type FormEvent } from "react";
import type {
  CodeGraphQueryKind,
  CodeGraphQueryResponse,
  ProjectId,
} from "../../bindings";
import { api, errorMessage } from "../../api/client";
import { NEEDS_HUB, useHubLink } from "../../api/hub";
import { loadCodegraph, loadGraph, notify, setCodegraphStatus, useApp } from "../../store/app";
import { href } from "../../lib/router";
import { relativeTime } from "../../lib/format";
import { pickable } from "../../lib/graph";
import { cx } from "../../lib/cx";
import { PageHeader } from "../../components/Layout";
import { BranchName, branchGlyph } from "../../components/BranchName";
import { Button, EmptyState, ErrorLine, Modal, Skeleton, Spinner } from "../../components/ui";
import { Field, Select, Switch, SwitchRow, TextField } from "../../components/form";
import { formatBytes, formatDuration, formatExcludes, parseExcludes, sortedLanguages, stateLabel, stateTone } from "./format";

const QUERY_MODES: { kind: CodeGraphQueryKind; label: string; placeholder: string }[] = [
  { kind: "explore", label: "Explore", placeholder: "Symbol, file, or flow (e.g. handle_login to verify_token)" },
  { kind: "impact", label: "Impact", placeholder: "Symbol or file path" },
  { kind: "callers", label: "Callers", placeholder: "Symbol name" },
  { kind: "search", label: "Search", placeholder: "Symbol name or prefix" },
];

export function CodeGraphView({
  projectId,
  initialBranch,
  embedded = false,
}: {
  projectId: ProjectId;
  initialBranch?: string;
  embedded?: boolean;
}) {
  const offline = useHubLink().state === "offline";
  const project = useApp((s) => s.projects?.find((p) => p.id === projectId) ?? null);
  const graph = useApp((s) => s.graphs[projectId]);
  const status = useApp((s) => s.codegraphs[projectId] ?? null);

  const [loading, setLoading] = useState(!status);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);
  const [indexing, setIndexing] = useState(false);
  const [confirmClear, setConfirmClear] = useState(false);
  const [clearing, setClearing] = useState(false);
  const [excludesText, setExcludesText] = useState("");
  const [excludesDirty, setExcludesDirty] = useState(false);

  const [mode, setMode] = useState<CodeGraphQueryKind>("explore");
  const [queryText, setQueryText] = useState("");
  const [branch, setBranch] = useState<string>(initialBranch ?? "");
  const [includeUncommitted, setIncludeUncommitted] = useState(true);
  const [querying, setQuerying] = useState(false);
  const [queryError, setQueryError] = useState<string | null>(null);
  const [result, setResult] = useState<CodeGraphQueryResponse | null>(null);

  useEffect(() => {
    setLoadError(null);
    setLoading(!status);
    loadCodegraph(projectId)
      .then((st) => {
        setExcludesText(formatExcludes(st.config.exclude_globs));
        setExcludesDirty(false);
      })
      .catch((e) => setLoadError(errorMessage(e)))
      .finally(() => setLoading(false));
    if (!graph) void loadGraph(projectId).catch(() => {});
  }, [projectId]);

  useEffect(() => {
    if (status && !excludesDirty) {
      setExcludesText(formatExcludes(status.config.exclude_globs));
    }
  }, [status?.config.exclude_globs, excludesDirty]);

  const branchNames = useMemo(() => {
    const lanes = graph?.lanes ?? [];
    const names = [
      ...(project ? [project.default_branch] : []),
      ...(status?.branches.map((b) => b.branch) ?? []),
      ...lanes.map((l) => l.branch),
    ];
    return [...new Set(pickable(names, lanes, [branch || project?.default_branch]))];
  }, [graph, project, status, branch]);

  const effectiveBranch = branch || project?.default_branch || branchNames[0] || "";

  const updateConfig = async (patch: Parameters<typeof api.updateCodegraph>[1]) => {
    setSaving(true);
    try {
      const next = await api.updateCodegraph(projectId, patch);
      setCodegraphStatus(next);
      setExcludesDirty(false);
    } catch (e) {
      notify("error", errorMessage(e));
    } finally {
      setSaving(false);
    }
  };

  const reindex = async (force = false) => {
    setIndexing(true);
    try {
      const next = await api.triggerCodegraphIndex(projectId, { branch: null, force });
      setCodegraphStatus(next);
      notify("info", `Indexed ${next.file_count} files, ${next.symbol_count} symbols`);
    } catch (e) {
      notify("error", errorMessage(e));
    } finally {
      setIndexing(false);
    }
  };

  const clearIndex = async () => {
    setClearing(true);
    try {
      const next = await api.clearCodegraph(projectId);
      setCodegraphStatus(next);
      setResult(null);
      setConfirmClear(false);
      notify("info", "Index cleared");
    } catch (e) {
      notify("error", errorMessage(e));
    } finally {
      setClearing(false);
    }
  };

  const runExplorerQuery = async (e: FormEvent) => {
    e.preventDefault();
    const q = queryText.trim();
    if (!q) return;
    setQuerying(true);
    setQueryError(null);
    try {
      const res = await api.queryCodegraph(projectId, {
        kind: mode,
        query: q,
        target: null,
        branch: effectiveBranch || null,
        symbol_kind: null,
        max_depth: mode === "impact" ? 4 : 3,
        limit: 20,
        budget_chars: 14_000,
        include_uncommitted: includeUncommitted,
      });
      setResult(res);
    } catch (err) {
      setQueryError(errorMessage(err));
    } finally {
      setQuerying(false);
    }
  };

  const isBusyIndexing = status?.state === "indexing" || indexing;
  const enabled = status?.config.enabled ?? false;
  const languages = status ? sortedLanguages(status.languages) : [];
  const activeModeMeta = QUERY_MODES.find((m) => m.kind === mode) ?? QUERY_MODES[0];

  return (
    <>
      <PageHeader
        title="Code Graph"
        actions={
          <>
            <Button
              size="sm"
              variant="ghost"
              disabled={offline || !status || (status.disk_bytes === 0 && status.file_count === 0)}
              title={offline ? NEEDS_HUB : undefined}
              onClick={() => setConfirmClear(true)}
            >
              Clear index
            </Button>
            <Button
              size="sm"
              variant="secondary"
              disabled={offline || !enabled || isBusyIndexing}
              busy={isBusyIndexing}
              title={offline ? NEEDS_HUB : undefined}
              onClick={() => void reindex(false)}
            >
              Re-index
            </Button>
          </>
        }
      />

      <div className={embedded ? "w-full" : "mx-auto w-full max-w-4xl px-4 py-5 md:px-8 md:py-7"}>
        <ErrorLine error={loadError} />

        {loading && !status ? (
          <div className="flex flex-col gap-4" aria-busy="true" aria-label="Loading Code Graph status">
            <Skeleton className="h-12 rounded-lg" />
            <Skeleton className="h-28 rounded-lg" />
          </div>
        ) : status ? (
          <div className="flex flex-col gap-10">
            {enabled ? (
              <>
                <section aria-label="Code Graph status">
                  <div className="flex flex-wrap items-center gap-3 pb-3 border-b border-line">
                    {isBusyIndexing ? <Spinner size={14} /> : null}
                    <h2 className={cx("text-base font-semibold", stateTone(status.state))}>{stateLabel(status)}</h2>
                    {status.last_indexed_at ? (
                      <span className="text-xs text-muted">
                        Updated {relativeTime(status.last_indexed_at)}
                        {status.last_duration_ms !== null ? `, ${formatDuration(status.last_duration_ms)}` : ""}
                      </span>
                    ) : null}
                    {status.scip ? (
                      <span className="ml-auto text-xs text-ok">
                        SCIP · {status.scip.tool_name ?? "active"} ({status.scip.covered_files} files, {status.scip.scip_edges} edges)
                      </span>
                    ) : null}
                  </div>

                  {status.last_error ? <ErrorLine error={status.last_error} className="mt-3 mb-0" /> : null}

                  <dl className="grid grid-cols-2 gap-x-6 gap-y-3 py-4 border-b border-line sm:grid-cols-4">
                    <div>
                      <dt className="text-2xs font-medium text-faint">Files</dt>
                      <dd className="mt-0.5 font-mono text-sm text-fg">{status.file_count}</dd>
                    </div>
                    <div>
                      <dt className="text-2xs font-medium text-faint">Symbols</dt>
                      <dd className="mt-0.5 font-mono text-sm text-fg">{status.symbol_count}</dd>
                    </div>
                    <div>
                      <dt className="text-2xs font-medium text-faint">Edges</dt>
                      <dd className="mt-0.5 font-mono text-sm text-fg">{status.edge_count}</dd>
                    </div>
                    <div>
                      <dt className="text-2xs font-medium text-faint">Disk</dt>
                      <dd className="mt-0.5 font-mono text-sm text-fg">{formatBytes(status.disk_bytes)}</dd>
                    </div>
                  </dl>

                  {languages.length > 0 ? (
                    <div className="flex flex-wrap items-center gap-x-4 gap-y-1 py-3 border-b border-line-soft text-xs text-muted">
                      <span className="font-medium text-faint">Languages</span>
                      {languages.map(([lang, count]) => (
                        <span key={lang} className="font-mono text-fg">
                          {lang} <span className="text-muted">{count}</span>
                        </span>
                      ))}
                    </div>
                  ) : null}
                </section>

                <section aria-label="Query explorer">
                  <div className="flex flex-wrap items-center justify-between gap-3 mb-3">
                    <h2 className="text-base font-semibold text-fg">Query</h2>
                    <div className="inline-flex rounded-lg bg-fg/[0.05] p-0.5" role="group" aria-label="Query mode">
                      {QUERY_MODES.map((m) => (
                        <button
                          key={m.kind}
                          type="button"
                          onClick={() => setMode(m.kind)}
                          className={cx(
                            "rounded-md px-2.5 py-1 text-xs font-medium",
                            mode === m.kind
                              ? "bg-overlay text-fg outline -outline-offset-1 outline-line-strong"
                              : "text-muted hover:text-fg",
                          )}
                        >
                          {m.label}
                        </button>
                      ))}
                    </div>
                  </div>

                  <form onSubmit={runExplorerQuery} className="flex flex-col gap-3">
                    <div className="flex flex-col gap-2 sm:flex-row">
                      <div className="min-w-0 flex-1">
                        <TextField
                          aria-label="Code Graph query"
                          value={queryText}
                          onValue={setQueryText}
                          placeholder={activeModeMeta.placeholder}
                          disabled={offline || querying}
                        />
                      </div>
                      <div className="sm:w-44">
                        <Select
                          label="Branch"
                          value={effectiveBranch || null}
                          onChange={setBranch}
                          icon={branchGlyph()}
                          mono
                          disabled={offline || querying || branchNames.length === 0}
                          options={branchNames.map((b) => ({ value: b, label: b, icon: branchGlyph() }))}
                        />
                      </div>
                      <Button
                        type="submit"
                        variant="primary"
                        size="sm"
                        disabled={offline || querying || !queryText.trim()}
                        busy={querying}
                        title={offline ? NEEDS_HUB : undefined}
                      >
                        Run
                      </Button>
                    </div>

                    <div className="flex flex-wrap items-center gap-5 text-xs text-muted">
                      <label className="inline-flex items-center gap-2 cursor-pointer">
                        <Switch
                          label="Include uncommitted changes"
                          checked={includeUncommitted}
                          onChange={setIncludeUncommitted}
                          disabled={offline}
                        />
                        <span>Include uncommitted</span>
                      </label>
                    </div>
                  </form>

                  <ErrorLine error={queryError} className="mt-3 mb-0" />

                  {result ? <QueryResults projectId={projectId} result={result} /> : null}
                </section>
              </>
            ) : (
              <EmptyState
                title="Code Graph is off"
                description="Index symbols, call graphs, and tests for this project."
                action={
                  <Button
                    size="sm"
                    variant="primary"
                    disabled={offline || saving}
                    busy={saving}
                    title={offline ? NEEDS_HUB : undefined}
                    onClick={() => void updateConfig({ enabled: true })}
                  >
                    Enable
                  </Button>
                }
              />
            )}

            <section aria-label="Code Graph settings">
              <h2 className="text-base font-semibold text-fg mb-2">Settings</h2>
              <div className="divide-y divide-line-soft border-y border-line">
                <SwitchRow
                  title="Enable Code Graph"
                  description="Build a symbol and call graph for this project."
                  checked={status.config.enabled}
                  disabled={offline}
                  busy={saving}
                  onChange={(v) => void updateConfig({ enabled: v })}
                />
                <SwitchRow
                  title="SCIP indexing"
                  description="Run compiler indexers on an online node for higher-accuracy call edges."
                  checked={status.config.scip_enabled}
                  disabled={offline || !enabled}
                  busy={saving}
                  onChange={(v) => void updateConfig({ scip_enabled: v })}
                />
              </div>

              <div className="mt-4">
                <Field label="Exclude paths" hint="Comma-separated globs to skip.">
                  <div className="flex gap-2">
                    <div className="min-w-0 flex-1">
                      <TextField
                        value={excludesText}
                        onValue={(v) => {
                          setExcludesText(v);
                          setExcludesDirty(true);
                        }}
                        placeholder="generated/, fixtures/**, **/bindings.ts"
                        disabled={offline || !enabled}
                      />
                    </div>
                    <Button
                      size="sm"
                      variant="secondary"
                      disabled={offline || !enabled || !excludesDirty || saving}
                      busy={saving}
                      onClick={() => void updateConfig({ exclude_globs: parseExcludes(excludesText) })}
                    >
                      Save
                    </Button>
                  </div>
                </Field>
              </div>
            </section>

            {status.branches.length > 0 ? (
              <section aria-label="Indexed branches">
                <h2 className="text-base font-semibold text-fg mb-2">Branches</h2>
                <ul className="divide-y divide-line-soft border-y border-line">
                  {status.branches.map((b) => (
                    <li key={b.branch} className="flex min-h-10 flex-wrap items-center gap-x-4 gap-y-1 py-2 text-sm">
                      <BranchName name={b.branch} className="min-w-0 font-medium text-fg" />
                      <span className="font-mono text-xs text-faint">{b.commit_sha.slice(0, 8)}</span>
                      {(b.dirty_count ?? 0) > 0 ? (
                        <span className="text-xs text-warn">
                          {b.dirty_count} uncommitted
                        </span>
                      ) : null}
                      <span className="ml-auto font-mono text-xs text-muted">
                        {b.is_base
                          ? `${b.file_count} files, ${b.symbol_count} symbols, ${b.edge_count} edges`
                          : b.file_count > 0
                            ? `+${b.file_count} changed`
                            : "up to date"}
                      </span>
                      <span className="text-xs text-faint">{relativeTime(b.indexed_at)}</span>
                    </li>
                  ))}
                </ul>
              </section>
            ) : null}

            {status.warnings.length > 0 ? (
              <section aria-label="Warnings">
                <h2 className="text-base font-semibold text-fg mb-2">Warnings</h2>
                <ul className="divide-y divide-line-soft border-y border-line">
                  {status.warnings.map((w, i) => (
                    <li key={`${w.branch}:${w.file_path}:${i}`} className="flex flex-wrap items-baseline gap-x-3 gap-y-0.5 py-2 text-xs">
                      <BranchName name={w.branch} inline className="text-muted" />
                      <span className="font-mono text-fg">{w.file_path}</span>
                      <span className="text-muted">{w.message}</span>
                    </li>
                  ))}
                </ul>
              </section>
            ) : null}
          </div>
        ) : null}
      </div>

      {confirmClear ? (
        <Modal title="Clear index?" onClose={() => setConfirmClear(false)}>
          <p className="text-sm text-muted">
            Deletes the stored index ({formatBytes(status?.disk_bytes ?? 0)}). You can re-index anytime.
          </p>
          <div className="mt-5 flex justify-end gap-2">
            <Button size="sm" variant="secondary" onClick={() => setConfirmClear(false)} disabled={clearing}>
              Cancel
            </Button>
            <Button size="sm" variant="danger" busy={clearing} onClick={() => void clearIndex()}>
              Clear index
            </Button>
          </div>
        </Modal>
      ) : null}
    </>
  );
}

function QueryResults({ projectId, result }: { projectId: ProjectId; result: CodeGraphQueryResponse }) {
  const codeLink = (filePath: string) =>
    href({
      name: "code",
      projectId,
      branch: result.branch ?? undefined,
      path: filePath,
    });

  return (
    <div className="mt-4 flex flex-col gap-5 pt-4 border-t border-line">
      <div className="flex flex-wrap items-center gap-x-4 gap-y-1 text-xs text-muted">
        {result.branch ? <BranchName name={result.branch} inline /> : null}
        {result.commit_sha ? <span className="font-mono text-faint">{result.commit_sha.slice(0, 8)}</span> : null}
        {result.dirty_files_overlaid > 0 ? (
          <span className="text-warn">{result.dirty_files_overlaid} uncommitted</span>
        ) : null}
        {result.notes.map((n, i) => (
          <span key={i} className="text-faint">{n}</span>
        ))}
      </div>

      {result.symbols.length === 0 && result.callers.length === 0 && result.paths.length === 0 ? (
        <p className="text-sm text-muted">No matching symbols.</p>
      ) : null}

      {result.symbols.length > 0 ? (
        <div>
          <h3 className="text-xs font-medium text-faint mb-1.5">Symbols ({result.symbols.length})</h3>
          <ul className="divide-y divide-line-soft border-y border-line">
            {result.symbols.map((s) => (
              <li key={s.id} className="py-2 text-sm">
                <div className="flex flex-wrap items-baseline gap-x-2 gap-y-0.5">
                  <span className="font-medium text-fg">{s.qualified_name}</span>
                  <span className="text-xs text-muted">{s.kind}</span>
                  {s.dirty ? <span className="text-xs text-warn">uncommitted</span> : null}
                  {s.is_test ? <span className="text-xs text-muted">test</span> : null}
                  <a
                    href={codeLink(s.file_path)}
                    className="ml-auto font-mono text-xs text-muted underline-offset-2 hover:text-fg hover:underline"
                  >
                    {s.file_path}:{s.start_line}
                  </a>
                </div>
                {s.signature ? (
                  <p className="mt-0.5 truncate font-mono text-xs text-muted">{s.signature}</p>
                ) : null}
              </li>
            ))}
          </ul>
        </div>
      ) : null}

      {result.paths.length > 0 ? (
        <div>
          <h3 className="text-xs font-medium text-faint mb-1.5">Call paths</h3>
          <ul className="divide-y divide-line-soft border-y border-line">
            {result.paths.map((p, i) => (
              <li key={i} className="py-2 font-mono text-xs text-fg overflow-x-auto">
                {p.steps.map((st) => `${st.qualified_name} (${st.file_path}:${st.start_line})`).join(" → ")}
              </li>
            ))}
          </ul>
        </div>
      ) : null}

      {result.callers.length > 0 ? (
        <div>
          <h3 className="text-xs font-medium text-faint mb-1.5">Callers ({result.callers.length})</h3>
          <ul className="divide-y divide-line-soft border-y border-line">
            {result.callers.map((h) => (
              <li key={`${h.symbol.id}:${h.depth}:${h.edge_kind}`} className="flex flex-wrap items-baseline gap-x-2.5 gap-y-0.5 py-2 text-xs">
                <span className="font-mono text-faint">d{h.depth}</span>
                <span className="font-medium text-fg">{h.symbol.qualified_name}</span>
                <span className="text-muted">{h.edge_kind}</span>
                {h.provenance === "scip" ? <span className="text-ok">SCIP</span> : null}
                <a
                  href={codeLink(h.symbol.file_path)}
                  className="ml-auto font-mono text-muted underline-offset-2 hover:text-fg hover:underline"
                >
                  {h.symbol.file_path}:{h.symbol.start_line}
                </a>
              </li>
            ))}
          </ul>
        </div>
      ) : null}

      {result.tests.length > 0 ? (
        <div>
          <h3 className="text-xs font-medium text-faint mb-1.5">Relevant tests ({result.tests.length})</h3>
          <ul className="divide-y divide-line-soft border-y border-line">
            {result.tests.map((t) => (
              <li key={t.id} className="flex flex-wrap items-baseline gap-x-2.5 py-2 text-xs">
                <span className="font-medium text-fg">{t.qualified_name}</span>
                <a
                  href={codeLink(t.file_path)}
                  className="ml-auto font-mono text-muted underline-offset-2 hover:text-fg hover:underline"
                >
                  {t.file_path}:{t.start_line}
                </a>
              </li>
            ))}
          </ul>
        </div>
      ) : null}

      {result.snippets.length > 0 ? (
        <div>
          <h3 className="text-xs font-medium text-faint mb-1.5">Snippets</h3>
          <div className="flex flex-col gap-3">
            {result.snippets.map((sn, i) => (
              <div key={`${sn.file_path}:${sn.start_line}:${i}`} className="rounded-lg border border-line bg-surface overflow-hidden">
                <div className="flex items-center justify-between px-3 py-1.5 border-b border-line-soft text-xs">
                  <a
                    href={codeLink(sn.file_path)}
                    className="font-mono text-fg underline-offset-2 hover:underline"
                  >
                    {sn.file_path}:{sn.start_line}–{sn.end_line}
                  </a>
                  {sn.dirty ? <span className="text-warn">uncommitted</span> : null}
                </div>
                <pre className="p-3 font-mono text-xs text-fg overflow-x-auto leading-relaxed">
                  {sn.content}
                </pre>
              </div>
            ))}
          </div>
        </div>
      ) : null}
    </div>
  );
}
