// History of a branch, one commit's diff, and the uncommitted diff.
import { useEffect, useRef, useState } from "react";
import type { CodeDiff, CodeTree, CommitInfo, FileDiff } from "../../bindings";
import { api, errorMessage, type CodeRef } from "../../api/client";
import { relativeTime } from "../../lib/format";
import { notify } from "../../store/app";
import { Badge, Button, ButtonLink, EmptyState, Skeleton } from "../../components/ui";
import { IconArrowUp, IconBack, IconCheck, IconCode, IconCommit, IconDiff } from "../../components/icons";
import { DiffList, DiffSkeleton } from "./Diff";
import { CopyIcon, LoadError, plural, useLoad, type Loaded } from "./parts";

const PAGE = 50;

function dayLabel(ms: number): string {
  const d = new Date(ms);
  const days = Math.round((new Date().setHours(0, 0, 0, 0) - new Date(ms).setHours(0, 0, 0, 0)) / 86_400_000);
  if (days === 0) return "Today";
  if (days === 1) return "Yesterday";
  const sameYear = d.getFullYear() === new Date().getFullYear();
  return d.toLocaleDateString(undefined, { weekday: "long", day: "numeric", month: "long", year: sameYear ? undefined : "numeric" });
}

function byDay(commits: CommitInfo[]): { day: string; commits: CommitInfo[] }[] {
  const out: { day: string; commits: CommitInfo[] }[] = [];
  for (const c of commits) {
    const day = dayLabel(c.committed_at);
    if (out[out.length - 1]?.day === day) out[out.length - 1].commits.push(c);
    else out.push({ day, commits: [c] });
  }
  return out;
}

export function CommitList({
  projectId,
  codeRef,
  tree,
  rev,
  onRetry,
  commitHref,
  filesHref,
  changesHref,
}: {
  projectId: string;
  codeRef: CodeRef;
  tree?: CodeTree;
  rev: number;
  onRetry: () => void;
  commitHref: (sha: string) => string;
  filesHref: (sha: string) => string;
  changesHref: string;
}) {
  const key = `${codeRef.branch}\n${codeRef.version}`;
  const first = useLoad(key, rev, () => api.codeCommits(projectId, codeRef, 0, PAGE));
  // Older pages, on top of the first page they were loaded after.
  const [older, setOlder] = useState<{ after: string; commits: CommitInfo[]; done: boolean } | null>(null);
  const [busy, setBusy] = useState(false);
  const current = useRef(key);
  useEffect(() => {
    current.current = key;
  }, [key]);

  if (first.error && !first.data) return <LoadError title="Couldn't load commits" error={first.error} onRetry={onRetry} />;
  if (!first.data) {
    return (
      <div className="mx-auto flex w-full max-w-4xl flex-col gap-2 p-4 md:p-6" aria-busy="true" aria-label="Loading commits">
        <Skeleton className="h-4 w-24" />
        {[0, 1, 2, 3].map((i) => (
          <Skeleton key={i} className="h-12 rounded-lg" />
        ))}
      </div>
    );
  }
  const page = first.data;
  const anchor = `${key}\n${page[0]?.sha}`;
  const more = older?.after === anchor ? older : null;
  const commits = more ? [...page, ...more.commits] : page;
  const done = more ? more.done : page.length < PAGE;
  const uncommitted = codeRef.version === "local" ? (tree?.uncommitted?.files ?? 0) : 0;

  const loadMore = async () => {
    setBusy(true);
    try {
      const next = await api.codeCommits(projectId, codeRef, commits.length, PAGE);
      if (current.current === key) setOlder({ after: anchor, commits: [...(more?.commits ?? []), ...next], done: next.length < PAGE });
    } catch (e) {
      notify("error", `Couldn't load more commits: ${errorMessage(e)}`);
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="mx-auto w-full max-w-4xl p-4 md:p-6">
      {uncommitted ? (
        <a
          href={changesHref}
          className="mb-5 flex items-center gap-3 rounded-lg border border-dashed border-warn/35 bg-warn/[0.04] px-3.5 py-2.5 transition-colors hover:bg-warn/[0.07]"
        >
          <IconDiff size={15} className="shrink-0 text-warn" />
          <span className="min-w-0 flex-1">
            <span className="block text-sm font-medium text-fg">Uncommitted changes</span>
            <span className="block text-xs text-muted">{plural(uncommitted, "file")} the agents haven't committed yet</span>
          </span>
        </a>
      ) : null}
      {!commits.length ? <EmptyState icon={<IconCommit size={18} />} title="No commits yet" description="Commits on this branch will be listed here." /> : null}
      {byDay(commits).map((g) => (
        <section key={g.day} aria-label={g.day} className="mb-5">
          <h2 className="mb-1.5 px-1 text-2xs font-medium text-faint">{g.day}</h2>
          <ul className="rounded-lg border border-line bg-surface">
            {g.commits.map((c) => (
              <li
                key={c.sha}
                className="group flex items-center gap-2 border-line-soft pr-2 transition-colors not-first:border-t first:rounded-t-lg last:rounded-b-lg hover:bg-white/[0.03]"
              >
                <a href={commitHref(c.sha)} className="min-w-0 flex-1 rounded-md py-2 pl-3.5">
                  <span className="block truncate text-sm font-medium text-fg">{c.subject || "No message"}</span>
                  <span className="block truncate text-xs text-faint">
                    {c.author}, <time title={new Date(c.committed_at).toLocaleString()}>{relativeTime(c.committed_at)}</time>
                  </span>
                </a>
                {tree?.has_origin && !c.on_origin ? <NotOnOrigin /> : null}
                <span className="shrink-0 font-mono text-2xs text-faint">{c.sha.slice(0, 7)}</span>
                <CopyIcon text={c.sha} label="Copy commit ID" className="max-sm:hidden" />
                <ButtonLink
                  href={filesHref(c.sha)}
                  size="xs"
                  variant="ghost"
                  aria-label={`Browse files at ${c.sha.slice(0, 7)}`}
                  title="Browse files at this commit"
                  className="max-sm:hidden"
                >
                  <IconCode size={14} />
                </ButtonLink>
              </li>
            ))}
          </ul>
        </section>
      ))}
      {!done ? (
        <div className="flex justify-center pb-4">
          <Button size="sm" busy={busy} onClick={() => void loadMore()}>
            Load more
          </Button>
        </div>
      ) : null}
    </div>
  );
}

function NotOnOrigin() {
  return (
    <Badge tone="info" title="This commit is not on origin yet">
      <IconArrowUp size={10} />
      <span className="max-sm:sr-only">Not on origin</span>
    </Badge>
  );
}

export function CommitView({
  projectId,
  codeRef,
  sha,
  hasOrigin,
  backHref,
  filesHref,
  fileHref,
}: {
  projectId: string;
  codeRef: CodeRef;
  sha: string;
  hasOrigin: boolean;
  backHref: string;
  filesHref: string;
  fileHref: (path: string) => string;
}) {
  const [rev, setRev] = useState(0);
  const diff = useLoad(sha, rev, () => api.codeDiff(projectId, { ...codeRef, commit: sha }));
  const c = diff.data?.commit;
  return (
    <div className="mx-auto w-full max-w-5xl p-4 md:p-6">
      <div className="mb-4 flex items-center justify-between gap-2">
        <ButtonLink href={backHref} size="sm" variant="ghost" className="-ml-2.5" icon={<IconBack size={13} />}>
          All commits
        </ButtonLink>
        <ButtonLink href={filesHref} size="sm" icon={<IconCode size={13} />}>
          Browse files at this commit
        </ButtonLink>
      </div>
      {diff.error ? <LoadError title="Couldn't load this commit" error={diff.error} onRetry={() => setRev((r) => r + 1)} /> : null}
      {!diff.data && !diff.error ? <DiffSkeleton /> : null}
      {diff.data ? (
        <>
          {c ? (
            <header className="mb-6">
              <h2 className="text-lg font-semibold text-fg">{c.subject || "No message"}</h2>
              {c.body.trim() ? <p className="mt-2 text-sm leading-relaxed [overflow-wrap:anywhere] whitespace-pre-wrap text-muted">{c.body.trim()}</p> : null}
              <p className="mt-2 flex flex-wrap items-center gap-x-2 gap-y-1 text-xs text-muted">
                <span>
                  {c.author}, <time title={new Date(c.committed_at).toLocaleString()}>{relativeTime(c.committed_at)}</time>
                </span>
                <span className="inline-flex items-center font-mono text-2xs text-faint">
                  {c.sha.slice(0, 7)}
                  <CopyIcon text={c.sha} label="Copy commit ID" />
                </span>
                {hasOrigin && !c.on_origin ? <NotOnOrigin /> : null}
              </p>
            </header>
          ) : null}
          {diff.data.files.length ? (
            <DiffList diff={diff.data} fileHref={(f) => (f.status === "deleted" ? null : fileHref(f.path))} />
          ) : (
            <EmptyState compact icon={<IconDiff size={18} />} title="This commit changes no files" />
          )}
        </>
      ) : null}
    </div>
  );
}

export function ChangesView({ diff, onRetry, fileHref }: { diff: Loaded<CodeDiff>; onRetry: () => void; fileHref: (f: FileDiff) => string }) {
  if (diff.error && !diff.data) return <LoadError title="Couldn't load the changes" error={diff.error} onRetry={onRetry} />;
  return (
    <div className="mx-auto w-full max-w-5xl p-4 md:p-6">
      {!diff.data ? (
        <DiffSkeleton />
      ) : diff.data.files.length ? (
        <DiffList diff={diff.data} fileHref={fileHref} />
      ) : (
        <EmptyState icon={<IconCheck size={18} />} title="Nothing uncommitted" description="Everything the agents did on this branch is in a commit." />
      )}
    </div>
  );
}
