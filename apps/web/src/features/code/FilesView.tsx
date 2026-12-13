// Files of a branch (or one commit): tree on the left, file on the right; separate steps on phones.
import { useMemo, useState } from "react";
import type { CodeEntry, CodeTree } from "../../bindings";
import { api, type CodeRef } from "../../api/client";
import { relativeTime } from "../../lib/format";
import { Badge, ButtonLink, cx, EmptyState, IconButton, Segmented, Skeleton } from "../../components/ui";
import { IconBack, IconFile, IconFolder, IconLock } from "../../components/icons";
import { noPatchReason, Patch } from "./Diff";
import { FileTree } from "./FileTree";
import { highlight, type Token } from "./highlight";
import { ChangeMark, CopyIcon, LoadError, plural, useLoad } from "./parts";
import { baseName, CHANGE, dirName, isUncommitted } from "./tree";

export function FilesView({
  projectId,
  codeRef,
  tree,
  rev,
  onRetry,
  path,
  hrefOf,
  onOpen,
  onClose,
  focusFilter,
  onFilterFocused,
}: {
  projectId: string;
  codeRef: CodeRef;
  tree: CodeTree;
  rev: number;
  onRetry: () => void;
  path?: string;
  hrefOf: (path: string) => string;
  onOpen: (path: string) => void;
  onClose: () => void;
  focusFilter: boolean;
  onFilterFocused: () => void;
}) {
  // Kept here so stepping through changed files stays in the chosen mode.
  const [mode, setMode] = useState<"file" | "diff">("file");
  const entry = useMemo(() => (path ? tree.entries.find((e) => e.path === path) : undefined), [tree, path]);

  if (!tree.entries.length) {
    return (
      <div className="p-4 md:p-6">
        <EmptyState icon={<IconFolder size={18} />} title="No files yet" description="They show up here as soon as something is added to this branch." />
      </div>
    );
  }
  return (
    <div className="flex h-full min-h-0">
      <div className={cx("flex min-h-0 flex-col border-line max-md:w-full md:w-72 md:shrink-0 md:border-r", path && "max-md:hidden")}>
        <FileTree
          entries={tree.entries}
          truncated={tree.truncated}
          selected={path}
          hrefOf={hrefOf}
          onOpen={onOpen}
          focusFilter={focusFilter}
          onFilterFocused={onFilterFocused}
        />
      </div>
      <section aria-label="File" className={cx("flex min-h-0 min-w-0 flex-1 flex-col", !path && "max-md:hidden")}>
        {!path ? (
          <Overview tree={tree} past={!!codeRef.commit} hrefOf={hrefOf} />
        ) : entry || tree.truncated ? (
          <FilePane
            key={path}
            projectId={projectId}
            codeRef={codeRef}
            entry={entry ?? { path }}
            rev={rev}
            onRetry={onRetry}
            mode={mode}
            onMode={setMode}
            onClose={onClose}
          />
        ) : (
          <>
            <FileHeader path={path} onClose={onClose} />
            <Notice icon={<IconFile size={18} />} title="This file isn't in this version">
              It was moved or removed, or only exists in the other version of the branch.
            </Notice>
          </>
        )}
      </section>
    </div>
  );
}

/** What the files are, before one is picked. */
function Overview({ tree, past, hrefOf }: { tree: CodeTree; past: boolean; hrefOf: (path: string) => string }) {
  const changed = tree.entries.filter(isUncommitted);
  const c = tree.commit;
  return (
    <div className="min-h-0 flex-1 overflow-y-auto p-6">
      <div className="mx-auto max-w-2xl">
        {c ? (
          <>
            <h2 className="text-2xs font-medium text-faint">{past ? "Commit" : "Latest commit"}</h2>
            <p className="mt-1 text-base font-medium text-fg">{c.subject}</p>
            <p className="mt-0.5 text-xs text-muted">
              {c.author}, {relativeTime(c.committed_at)} <span className="ml-1 font-mono text-2xs text-faint">{c.sha.slice(0, 7)}</span>
            </p>
          </>
        ) : null}
        {changed.length ? (
          <>
            <h2 className="mt-7 mb-1.5 text-2xs font-medium text-faint">Not committed yet</h2>
            <ul className="overflow-hidden rounded-lg border border-line bg-surface">
              {changed.slice(0, 30).map((e) => (
                <li key={e.path} className="border-line-soft not-first:border-t">
                  <a href={hrefOf(e.path)} className="flex h-8 items-center gap-2.5 px-3 font-mono text-xs transition-colors hover:bg-white/[0.04]">
                    <ChangeMark change={e.change!} />
                    <span className={cx("min-w-0 truncate", e.change === "deleted" ? "text-muted line-through" : "text-fg")}>{e.path}</span>
                  </a>
                </li>
              ))}
            </ul>
            {changed.length > 30 ? <p className="mt-2 text-xs text-faint">and {changed.length - 30} more under Changes</p> : null}
          </>
        ) : null}
        <p className="mt-7 text-xs text-faint">{plural(tree.entries.length, "file")}. Pick one on the left to read it.</p>
      </div>
    </div>
  );
}

function Notice({ icon, title, children }: { icon: React.ReactNode; title: string; children?: React.ReactNode }) {
  return (
    <div className="p-6">
      <EmptyState icon={icon} title={title} className="border-none" description={children} />
    </div>
  );
}

function formatSize(n: number): string {
  if (n < 1024) return `${n} B`;
  if (n < 1024 * 1024) return `${(n / 1024).toFixed(1)} KB`;
  return `${(n / 1024 / 1024).toFixed(1)} MB`;
}

function FileHeader({ path, entry, onClose, children }: { path: string; entry?: CodeEntry; onClose: () => void; children?: React.ReactNode }) {
  const dir = dirName(path);
  return (
    <div className="flex h-11 shrink-0 items-center gap-2 border-b border-line pr-2 pl-4 max-md:pl-2">
      <IconButton label="Back to files" tooltip={false} onClick={onClose} className="md:hidden">
        <IconBack size={16} />
      </IconButton>
      <h2 title={path} className="flex min-w-0 items-baseline font-mono text-xs font-normal tracking-normal">
        {dir ? <span className="min-w-0 truncate text-faint max-sm:hidden">{dir}/</span> : null}
        <span className={cx("truncate text-fg sm:max-w-full sm:shrink-0", entry?.change === "deleted" && "line-through")}>{baseName(path)}</span>
      </h2>
      <CopyIcon text={path} label="Copy path" />
      {entry?.change ? <Badge tone={CHANGE[entry.change].tone} className="max-sm:hidden">{CHANGE[entry.change].label}</Badge> : null}
      <div className="ml-auto flex shrink-0 items-center gap-2">{children}</div>
    </div>
  );
}

function FilePane({
  projectId,
  codeRef,
  entry,
  rev,
  onRetry,
  mode,
  onMode,
  onClose,
}: {
  projectId: string;
  codeRef: CodeRef;
  entry: CodeEntry;
  rev: number;
  onRetry: () => void;
  mode: "file" | "diff";
  onMode: (m: "file" | "diff") => void;
  onClose: () => void;
}) {
  const { path, change } = entry;
  const env = change === "env";
  const deleted = change === "deleted";
  const submodule = entry.size === null && !change;
  const showDiff = isUncommitted(entry) && (deleted || mode === "diff");
  const at = `${codeRef.branch}\n${codeRef.version}\n${codeRef.commit}`;
  const file = useLoad(env || deleted || submodule ? null : `${at}\n${path}`, rev, () => api.codeFile(projectId, codeRef, path));
  const diff = useLoad(showDiff ? at : null, rev, () => api.codeDiff(projectId, { branch: codeRef.branch }));
  const text = file.data?.text;

  const body = () => {
    if (env) {
      return (
        <Notice icon={<IconLock size={18} />} title="Contents not shown">
          This file isn't in Git and may hold secrets. It is synced between your nodes, but never shown here.
        </Notice>
      );
    }
    if (submodule) return <Notice icon={<IconFolder size={18} />} title="Submodule">This folder points to another repository.</Notice>;
    if (showDiff) {
      if (diff.error && !diff.data) return <LoadError title="Couldn't load the diff" error={diff.error} onRetry={onRetry} />;
      if (!diff.data) return <CodeSkeleton />;
      const f = diff.data.files.find((x) => x.path === path);
      const reason = f ? noPatchReason(f) : diff.data.truncated ? "There are too many changes to show this one." : "No changes left in this file.";
      return reason ? <Notice icon={<IconFile size={18} />} title={reason} /> : <div className="min-h-0 flex-1 overflow-y-auto"><Patch patch={f!.patch!} /></div>;
    }
    if (file.error && !file.data) return <LoadError title="Couldn't load this file" error={file.error} onRetry={onRetry} />;
    if (!file.data) return <CodeSkeleton />;
    if (file.data.binary) return <Notice icon={<IconFile size={18} />} title="Binary file">{formatSize(file.data.size)}, so there is no text to show.</Notice>;
    if (file.data.too_large) return <Notice icon={<IconFile size={18} />} title="Too large to show">This file is {formatSize(file.data.size)}.</Notice>;
    if (text === null || text === undefined) return <Notice icon={<IconLock size={18} />} title="Contents not shown" />;
    if (!text) return <Notice icon={<IconFile size={18} />} title="Empty file" />;
    return <Code path={path} text={text} />;
  };

  return (
    <>
      <FileHeader path={path} entry={entry} onClose={onClose}>
        {text && !showDiff ? (
          <>
            <span className="text-2xs text-faint tabular-nums max-lg:hidden">
              {plural(countLines(text), "line")}, {formatSize(file.data!.size)}
            </span>
            <CopyIcon text={text} label="Copy contents" />
          </>
        ) : null}
        {isUncommitted(entry) && !deleted ? (
          <Segmented
            label="Show"
            value={mode}
            onChange={onMode}
            options={[
              { value: "file", label: "File" },
              { value: "diff", label: "Diff" },
            ]}
          />
        ) : null}
      </FileHeader>
      {body()}
    </>
  );
}

function countLines(text: string): number {
  let n = text.endsWith("\n") ? 0 : 1;
  for (let i = text.indexOf("\n"); i >= 0; i = text.indexOf("\n", i + 1)) n++;
  return n;
}

const TOKEN: Record<NonNullable<Token["kind"]>, string> = {
  comment: "text-faint",
  string: "text-ok/80",
  number: "text-rail-4/90",
  keyword: "text-merge",
};

/** One text block next to one column of numbers: cheap for long files, and selects like text. */
function Code({ path, text }: { path: string; text: string }) {
  const tokens = useMemo(() => highlight(path, text), [path, text]);
  const numbers = useMemo(() => Array.from({ length: countLines(text) }, (_, i) => i + 1).join("\n"), [text]);
  return (
    <div tabIndex={0} aria-label={`Contents of ${baseName(path)}`} role="region" className="min-h-0 flex-1 overflow-auto outline-none focus-visible:shadow-none">
      <div className="flex min-w-max py-2 font-mono text-[12px] leading-[1.65]">
        <pre aria-hidden className="sticky left-0 min-w-12 bg-bg pr-4 pl-3 text-right text-ghost select-none">
          {numbers}
        </pre>
        <pre data-testid="code" className="pr-6 text-fg/90 [tab-size:4]">
          {tokens.map((t, i) =>
            t.kind ? (
              <span key={i} className={TOKEN[t.kind]}>
                {t.text}
              </span>
            ) : (
              t.text
            ),
          )}
        </pre>
      </div>
    </div>
  );
}

function CodeSkeleton() {
  return (
    <div className="flex flex-col gap-2.5 p-5" aria-busy="true" aria-label="Loading file">
      {[38, 62, 54, 20, 70, 46, 58].map((w, i) => (
        <Skeleton key={i} className="h-3" style={{ width: `${w}%` }} />
      ))}
    </div>
  );
}

/** Shown instead of the files while a commit's files are browsed. */
export function CommitBar({ tree, sha, diffHref, latestHref }: { tree?: CodeTree; sha: string; diffHref: string; latestHref: string }) {
  return (
    <div className="flex h-9 shrink-0 items-center gap-2 border-b border-line bg-accent/[0.06] px-3 text-xs text-muted md:px-4">
      <span className="min-w-0 truncate">
        Files at <span className="font-mono text-2xs text-fg">{sha.slice(0, 7)}</span>
        {tree?.commit ? <span className="max-sm:hidden">, {tree.commit.subject}</span> : null}
      </span>
      <span className="ml-auto flex shrink-0 items-center gap-1">
        <ButtonLink href={diffHref} size="xs" variant="ghost">
          What changed
        </ButtonLink>
        <ButtonLink href={latestHref} size="xs" variant="ghost">
          Back to latest
        </ButtonLink>
      </span>
    </div>
  );
}
