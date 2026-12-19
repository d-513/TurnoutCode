// Try N× (`#/projects/:id/tries/:trial`): the attempts side by side, what the reviewer recommends, and keeping one.
// Keeping one deletes the other branches (with their work), so it asks once more.
import { useEffect, useState } from "react";
import type { Block, TrialView as View } from "../../bindings";
import { api, errorMessage } from "../../api/client";
import { loadGraph, useApp } from "../../store/app";
import { harnessLabel } from "../../lib/format";
import { href } from "../../lib/router";
import { roundFacts, taskState } from "../../lib/tasks";
import { PageHeader } from "../../components/Layout";
import { AgentLogo } from "../../components/AgentLogo";
import { Button, ErrorLine, Skeleton } from "../../components/ui";
import { Markdown } from "../blocks/Markdown";
import { BranchName } from "../../components/BranchName";

export function TrialView({
  projectId,
  trialId,
}: {
  projectId: string;
  trialId: string;
}) {
  const [view, setView] = useState<View | null>(null);
  const [error, setError] = useState<string | null>(null);
  // The tries as the store has them: their state changes live.
  const lanes = useApp((s) => s.graphs[projectId]?.lanes);
  const live = new Map(
    (lanes ?? []).flatMap((l) => l.blocks).map((b) => [b.id, b]),
  );
  const tries = view?.tries.map((b) => live.get(b.id) ?? b) ?? [];
  const changed = tries
    .map((b) => `${b.status}:${b.task?.state}:${b.task?.round}`)
    .join();

  useEffect(() => {
    loadGraph(projectId).catch(() => {});
  }, [projectId]);
  useEffect(() => {
    let alive = true;
    const load = () =>
      api
        .getTrial(trialId)
        .then((v) => alive && setView(v))
        .catch((e) => alive && setError(errorMessage(e)));
    void load();
    // The reviewer's chat is not on the timeline: ask until it is done.
    const timer =
      view?.trial.state === "comparing" ? setInterval(load, 3000) : undefined;
    return () => {
      alive = false;
      clearInterval(timer);
    };
  }, [trialId, changed, view?.trial.state]);

  if (!view) {
    return (
      <div className="mx-auto w-full max-w-3xl px-4 pt-8">
        <PageHeader title="Tries" />
        {error ? (
          <ErrorLine error={error} />
        ) : (
          <Skeleton className="h-24 w-full" />
        )}
      </div>
    );
  }
  const t = view.trial;
  const pick = tries.find((b) => b.id === t.pick);
  return (
    <div className="mx-auto w-full max-w-3xl px-4 pt-6 pb-12 md:pt-10">
      <PageHeader title={t.title} />
      <h2 className="text-lg font-medium text-fg">{t.title}</h2>
      <p className="mt-1 text-sm text-muted">
        Try {tries.length}× from{" "}
        <BranchName inline name={t.base} size={13} className="text-xs" />: the same task on{" "}
        {tries.length} branches.
      </p>
      <Verdict view={view} pick={pick} />
      {error ? <ErrorLine error={error} className="mt-4" /> : null}
      <ol className="mt-6 border-t border-line">
        {tries.map((b, i) => (
          <Attempt
            key={b.id}
            block={b}
            index={i + 1}
            recommended={b.id === t.pick}
            kept={t.kept ?? null}
            onKeep={async () => {
              setError(null);
              try {
                const r = await api.keepTry(t.id, b.id);
                setView({ ...view, trial: r.trial });
                const refused = r.deleted.refused.map(
                  (x) => `${x.branch}: ${x.reason}`,
                );
                if (refused.length)
                  setError(`Not deleted: ${refused.join("; ")}`);
                void loadGraph(projectId);
              } catch (e) {
                setError(errorMessage(e));
              }
            }}
          />
        ))}
      </ol>
    </div>
  );
}

function Verdict({ view, pick }: { view: View; pick: Block | undefined }) {
  const t = view.trial;
  const line = "mt-5 border-l border-line pl-4 text-sm leading-6";
  switch (t.state) {
    case "running":
      return (
        <p className={`${line} text-muted`}>
          The tries work. When all of them are over, a reviewer compares them.
        </p>
      );
    case "comparing":
      return (
        <p className={`${line} text-muted`}>A reviewer compares them now.</p>
      );
    case "compared":
    case "kept":
      return (
        <div className={line}>
          <p className="font-medium text-fg">
            {pick ? (
              <>
                The reviewer recommends{" "}
                <BranchName inline name={pick.branch} size={13} className="text-xs" />
              </>
            ) : (
              "The reviewer picked none of them"
            )}
          </p>
          {t.reason ? (
            <div className="mt-1 text-muted">
              <Markdown text={t.reason} />
            </div>
          ) : null}
          {t.reviewer_block ? (
            <a
              href={href({
                name: "block",
                blockId: t.reviewer_block,
                tab: "session",
              })}
              className="mt-1 inline-block text-xs text-muted underline underline-offset-2 hover:text-fg"
            >
              Open the comparison
            </a>
          ) : null}
        </div>
      );
  }
}

function Attempt({
  block,
  index,
  recommended,
  kept,
  onKeep,
}: {
  block: Block;
  index: number;
  recommended: boolean;
  kept: string | null;
  onKeep: () => Promise<void>;
}) {
  const [asking, setAsking] = useState(false);
  const [busy, setBusy] = useState(false);
  const task = block.task;
  const last = task?.rounds[task.rounds.length - 1];
  const gone = !!kept && kept !== block.id;
  return (
    <li className="flex flex-col gap-2 border-b border-line py-4 sm:flex-row sm:items-start sm:gap-4">
      <span className="w-6 shrink-0 text-sm text-faint tabular-nums">
        {index}
      </span>
      <div className="min-w-0 flex-1">
        <p className="flex flex-wrap items-center gap-x-2 text-sm text-fg">
          <AgentLogo agent={block.harness} size={14} />
          <span>{harnessLabel(block.harness)}</span>
          <BranchName name={block.branch} size={13} className="text-xs text-muted" />
          {recommended ? (
            <span className="text-xs font-medium text-fg">Recommended</span>
          ) : null}
          {kept === block.id ? (
            <span className="text-xs font-medium text-ok">Kept</span>
          ) : null}
          {gone ? <span className="text-xs text-faint">Deleted</span> : null}
        </p>
        <p className="mt-0.5 text-xs leading-5 text-muted">
          {task ? taskState(task) : block.status}
          {last ? roundFacts(last).map((f) => ` · ${f}`) : null}
          {block.files_changed > 0 ? (
            <>
              {" · "}
              {block.files_changed} file{block.files_changed === 1 ? "" : "s"}{" "}
              <span className="text-ok">+{block.lines_added}</span>{" "}
              <span className="text-err">−{block.lines_deleted}</span>
            </>
          ) : null}
        </p>
        {task?.state === "needs_you" && task.why ? (
          <p className="mt-0.5 text-xs text-warn">{task.why}</p>
        ) : null}
        <p className="mt-1 flex gap-3 text-xs">
          <a
            href={href({ name: "block", blockId: block.id, tab: "session" })}
            className="text-muted underline underline-offset-2 hover:text-fg"
          >
            Open the chat
          </a>
          {gone ? null : (
            <a
              href={href({
                name: "code",
                projectId: block.project_id,
                branch: block.branch,
              })}
              className="text-muted underline underline-offset-2 hover:text-fg"
            >
              Code
            </a>
          )}
        </p>
      </div>
      {kept ? null : asking ? (
        <div className="flex shrink-0 flex-col items-start gap-2 sm:items-end">
          <p className="text-xs text-muted sm:text-right">
            The other branches are deleted, with their work.
          </p>
          <div className="flex gap-2">
            <Button size="sm" variant="ghost" onClick={() => setAsking(false)}>
              Cancel
            </Button>
            <Button
              size="sm"
              variant="primary"
              busy={busy}
              onClick={async () => {
                setBusy(true);
                await onKeep();
                setBusy(false);
                setAsking(false);
              }}
            >
              Keep {block.branch}
            </Button>
          </div>
        </div>
      ) : (
        <Button
          size="sm"
          variant={recommended ? "primary" : "secondary"}
          className="shrink-0"
          onClick={() => setAsking(true)}
        >
          Keep this one
        </Button>
      )}
    </li>
  );
}
