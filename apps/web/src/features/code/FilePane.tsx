// What a tab shows: a file in the editor, or two versions of one. Everything in the way of editing is
// said in one line above the text.
import { lazy, Suspense, useEffect, useMemo, useState, type ReactNode, type RefObject } from "react";
import type { CodeEntry, CodeTree } from "../../bindings";
import { api } from "../../api/client";
import { useStore } from "../../store/store";
import { Button, ButtonLink, cx, EmptyState, Spinner } from "../../components/ui";
import { isDirty, type Doc } from "./buffers";
import { findConflicts } from "./conflicts";
import { MarkdownFrame } from "./MarkdownPreview";
import { isMarkdown } from "./markdown";
import { LoadError, plural, sentence, useLoad, useSlow, useTouch } from "./parts";
import { baseName } from "./tree";
import type { EditorCommand } from "./editor/Editor";
import type { Workspace } from "./workspace";

const loadEditor = () => import("./editor/Editor");
const loadDiff = () => import("./editor/DiffEditor");
const Editor = lazy(loadEditor);
const DiffEditor = lazy(loadDiff);
/** So that the first file doesn't wait for it. */
export const preloadEditor = () => void loadEditor().catch(() => {});

type FileDoc = Extract<Doc, { kind: "file" }>;
type DiffDoc = Extract<Doc, { kind: "diff" }>;

export type PaneProps = {
  ws: Workspace;
  projectId: string;
  branch: string;
  /** The branch as it is now. */
  tip?: CodeTree;
  rev: number;
  onRetry: () => void;
  /** Link to the chat that is working on the branch. */
  chatHref?: string;
  mode: "split" | "inline";
  commands: RefObject<((c: EditorCommand) => void) | null>;
  steps: RefObject<((dir: 1 | -1) => void) | null>;
  /** Phones: the file is being edited, not read. */
  typing: boolean;
};

export function Bar({ tone, children, actions }: { tone?: "warn"; children: ReactNode; actions?: ReactNode }) {
  return (
    <div role="status" className={cx("flex min-h-8 shrink-0 flex-wrap items-center gap-x-3 gap-y-1 border-b border-line-soft px-4 py-1 text-xs", tone === "warn" ? "bg-warn/10 text-fg" : "bg-pane text-muted")}>
      <p className="min-w-0 py-0.5">{children}</p>
      {actions ? <span className="ml-auto flex shrink-0 items-center gap-1">{actions}</span> : null}
    </div>
  );
}

function Notice({ title, children, action }: { title: string; children?: ReactNode; action?: ReactNode }) {
  return <EmptyState title={title} description={children} action={action} className="p-4 md:p-6" />;
}

function Waiting({ busy }: { busy: boolean }) {
  return useSlow(busy) ? (
    <p className="flex items-center gap-2 p-4 text-sm text-muted" aria-busy>
      <Spinner /> Loading
    </p>
  ) : null;
}

function formatSize(n: number): string {
  if (n < 1024) return `${n} bytes`;
  if (n < 1024 * 1024) return `${(n / 1024).toFixed(1)} KB`;
  return `${(n / 1024 / 1024).toFixed(1)} MB`;
}

/** Why there is no text to show, or null. */
function withheld(entry: CodeEntry | undefined, file: { binary: boolean; too_large: boolean; size: number; text?: string | null } | null | undefined): ReactNode {
  if (entry?.change === "env") return <Notice title="Contents not shown">This file isn't in Git and may hold secrets. It is synced between your nodes, but never shown here.</Notice>;
  if (entry && entry.size === null && !entry.change) return <Notice title="Submodule">This folder points to another repository.</Notice>;
  if (!file) return null;
  if (file.binary) return <Notice title="Binary file">{formatSize(file.size)}, so there is no text to show.</Notice>;
  if (file.too_large) return <Notice title="Too large to show">This file is {formatSize(file.size)}.</Notice>;
  if (typeof file.text !== "string") return <Notice title="Contents not shown" />;
  return null;
}

/** The text of `path` in the last commit; "" when it isn't in it. */
function useCommitted(p: PaneProps, path: string | null): string | null {
  const sha = p.tip?.commit?.sha;
  const file = useLoad(path && sha ? `${sha}\n${path}` : null, 0, () => api.codeFile(p.projectId, { branch: p.branch, commit: sha }, path!).catch(() => null));
  return file.data === undefined ? null : typeof file.data?.text === "string" ? file.data.text.replace(/\r\n?/g, "\n") : "";
}

/** The bars about who may edit: the same above a file and above its changes. */
function useEditing(p: PaneProps, path: string): { readOnly: boolean; bar: ReactNode } {
  const { ws, tip, chatHref } = p;
  const buffer = useStore(ws.store, (s) => s.buffers[path]);
  const phase = useStore(ws.store, (s) => s.phase);
  const refusal = useStore(ws.store, (s) => s.refusal);
  const dirty = isDirty(buffer);
  const chat = chatHref ? (
    <ButtonLink href={chatHref} size="xs" variant="ghost">
      Open the chat
    </ButtonLink>
  ) : null;
  const why = refusal ?? tip?.locked;
  if (phase === "refused" || (dirty && tip?.locked && phase !== "on")) {
    return {
      readOnly: !dirty,
      bar: (
        <Bar
          tone="warn"
          actions={
            <>
              {chat}
              {dirty ? (
                <Button size="xs" variant="ghost" onClick={() => ws.discard(path)}>
                  Discard my changes
                </Button>
              ) : null}
            </>
          }
        >
          {sentence(why ?? "The branch is in use")} {dirty ? "What you typed is kept here and will be saved when the branch is free." : "You can edit when the branch is free."}
        </Bar>
      ),
    };
  }
  if (tip?.locked && phase !== "on") return { readOnly: true, bar: <Bar actions={chat}>Read only: {tip.locked}</Bar> };
  return { readOnly: false, bar: null };
}

export function FilePane(p: PaneProps & { doc: FileDoc }) {
  return p.doc.ref === "local" ? <LocalFile {...p} /> : <OriginFile key={p.doc.path} {...p} />;
}

function LocalFile(p: PaneProps & { doc: FileDoc }) {
  const { ws, tip, rev, doc } = p;
  const { path } = doc;
  const touch = useTouch();
  const buffer = useStore(ws.store, (s) => s.buffers[path]);
  const reveal = useStore(ws.store, (s) => s.reveal);
  const focus = useStore(ws.store, (s) => s.focus);
  const entry = tip?.entries.find((e) => e.path === path);
  const skip = entry?.change === "env" || entry?.change === "deleted" || (!!entry && entry.size === null && !entry.change);
  const file = useLoad(skip ? null : `local\n${path}`, rev, () => ws.load(path));
  const dirty = isDirty(buffer);
  const compared = dirty || (!!entry?.change && entry.change !== "added" && entry.change !== "env");
  const committed = useCommitted(p, compared && entry?.change !== "added" ? path : null);
  const { readOnly, bar } = useEditing(p, path);
  const [comparing, setComparing] = useState(false);
  useEffect(() => setComparing(false), [path, !buffer?.theirs]);
  const text = buffer?.text ?? "";
  // A link to a file that isn't in this version is not a link.
  const known = useMemo(() => {
    if (!tip || tip.truncated) return undefined;
    const here = new Set(tip.entries.filter((e) => e.change !== "deleted").map((e) => e.path));
    return (to: string) => here.has(to);
  }, [tip]);
  const conflicts = buffer ? findConflicts(text).length : 0;

  if (!buffer || skip) {
    if (file.error && !file.data) return <LoadError title="Couldn't load this file" error={file.error} onRetry={p.onRetry} />;
    const reason = withheld(entry, file.data);
    if (reason) return reason;
    if (entry?.change === "deleted") {
      return (
        <Notice
          title="Deleted"
          action={
            <Button size="sm" onClick={() => ws.open({ kind: "diff", path })}>
              Show what was in it
            </Button>
          }
        >
          This file is gone, but not committed yet.
        </Notice>
      );
    }
    if (tip && !entry && !tip.truncated && file.data === null) return <Notice title="This file isn't here">It was moved or deleted, or only exists in the other version of the branch.</Notice>;
    return <Waiting busy />;
  }

  const gone = buffer.theirs?.text === null;
  return (
    <>
      {buffer.theirs ? (
        <Bar
          tone="warn"
          actions={
            <>
              {gone ? null : (
                <Button size="xs" variant="ghost" aria-pressed={comparing} onClick={() => setComparing((c) => !c)}>
                  {comparing ? "Back to the editor" : "Compare"}
                </Button>
              )}
              <Button size="xs" variant="ghost" onClick={() => void ws.settle(path, "theirs")}>
                {gone ? "Let it go" : "Take theirs"}
              </Button>
              <Button size="xs" onClick={() => void ws.settle(path, "mine")}>
                Keep mine
              </Button>
            </>
          }
        >
          {gone ? `${baseName(path)} was deleted while you were editing it.` : `${baseName(path)} was changed by someone else while you were editing it.`} Your version isn't saved.
        </Bar>
      ) : (
        bar
      )}
      {conflicts ? (
        <Bar
          tone="warn"
          actions={
            <Button size="xs" variant="ghost" onClick={() => p.commands.current?.("nextConflict")}>
              Next conflict
            </Button>
          }
        >
          {plural(conflicts, "conflict")} left in this file. Choose a side for each, or edit the text between the markers.
        </Bar>
      ) : null}
      <Suspense fallback={<Waiting busy />}>
        {buffer.theirs && comparing && !gone ? (
          <>
            <div className="flex h-7 shrink-0 items-center border-b border-line-soft bg-pane text-xs text-faint max-md:hidden">
              <span className="w-1/2 px-4">Theirs</span>
              <span className="w-1/2 px-4">Mine</span>
            </div>
            <DiffEditor path={path} old={buffer.theirs.text ?? ""} text={text} mode={p.mode} readOnly={readOnly} touch={touch} revert onChange={(t) => ws.edit(path, t)} />
          </>
        ) : (
          <MarkdownOr
            path={path}
            where={{ projectId: p.projectId, branch: p.branch, ref: "local" }}
            text={text}
            readOnly={readOnly}
            known={known}
            open={(to) => ws.open({ kind: "file", ref: "local", path: to })}
            editor={
          <Editor
            views={ws.views}
            id={`local:${path}`}
            path={path}
            text={text}
            readOnly={readOnly}
            typing={!touch || p.typing}
            touch={touch}
            committed={compared ? committed : null}
            reveal={reveal?.path === path ? reveal : null}
            focus={focus}
            lsp={ws.lsp}
            onChange={(t) => ws.edit(path, t)}
            onCursor={(cursor) => ws.status.set((s) => ({ ...s, cursor }))}
            onFit={(fit) => ws.status.set((s) => ({ ...s, ...fit }))}
            onShowDiff={() => ws.open({ kind: "diff", path })}
            commands={p.commands}
          />
            }
          />
        )}
      </Suspense>
    </>
  );
}

/** A Markdown file gets Source and Preview around its editor; any other file just the editor. */
function MarkdownOr({ editor, path, ...md }: { editor: ReactNode; path: string } & Omit<Parameters<typeof MarkdownFrame>[0], "source" | "path">) {
  return isMarkdown(path) ? <MarkdownFrame path={path} source={editor} {...md} /> : editor;
}

/** A file on origin: to read. */
function OriginFile(p: PaneProps & { doc: FileDoc }) {
  const { ws, doc, rev } = p;
  const { path, ref } = doc;
  const touch = useTouch();
  const reveal = useStore(ws.store, (s) => s.reveal);
  const focus = useStore(ws.store, (s) => s.focus);
  const file = useLoad(`${ref}\n${path}`, rev, () => api.codeFile(p.projectId, { branch: p.branch, version: "origin" }, path));
  const here = p.tip?.entries.some((e) => e.path === path && e.change !== "deleted");
  if (file.error && !file.data) return <LoadError title="Couldn't load this file" error={file.error} onRetry={p.onRetry} />;
  if (!file.data) return <Waiting busy />;
  return (
    <>
      <Bar
        actions={
          here ? (
            <Button size="xs" variant="ghost" onClick={() => ws.open({ kind: "file", ref: "local", path })}>
              Open the current version
            </Button>
          ) : null
        }
      >
        Read only: the version on origin
      </Bar>
      {withheld(undefined, file.data) ?? (
        <Suspense fallback={<Waiting busy />}>
          <MarkdownOr
            path={path}
            where={{ projectId: p.projectId, branch: p.branch, ref: "origin" }}
            text={(file.data.text ?? "").replace(/\r\n?/g, "\n")}
            readOnly
            open={(to) => ws.open({ kind: "file", ref: "origin", path: to })}
            editor={
          <Editor
            views={ws.views}
            id={`${ref}:${path}`}
            path={path}
            text={(file.data.text ?? "").replace(/\r\n?/g, "\n")}
            readOnly
            typing={!touch}
            touch={touch}
            committed={null}
            reveal={reveal?.path === path ? reveal : null}
            focus={focus}
            onChange={() => {}}
            onCursor={(cursor) => ws.status.set((s) => ({ ...s, cursor }))}
            onFit={(fit) => ws.status.set((s) => ({ ...s, ...fit }))}
            onShowDiff={() => {}}
            commands={p.commands}
          />
            }
          />
        </Suspense>
      )}
    </>
  );
}

/** What isn't committed in a file. */
export function DiffPane(p: PaneProps & { doc: DiffDoc }) {
  const { ws, tip, rev, doc } = p;
  const { path } = doc;
  const touch = useTouch();
  const entry = tip?.entries.find((e) => e.path === path);
  const deleted = entry?.change === "deleted";
  const hidden = entry?.change === "env";
  const buffer = useStore(ws.store, (s) => s.buffers[path]);
  const file = useLoad(tip && !deleted && !hidden ? `local\n${path}` : null, rev, () => ws.load(path));
  const added = entry?.change === "added";
  const before = useCommitted(p, !tip || hidden || added ? null : path);
  const committed = added ? "" : before;
  const { readOnly, bar } = useEditing(p, path);

  if (file.error && !file.data) return <LoadError title="Couldn't load this file" error={file.error} onRetry={p.onRetry} />;
  const reason = withheld(entry, file.data);
  if (reason) return reason;
  if (!tip || committed === null || (!deleted && !buffer && file.data !== null)) return <Waiting busy />;
  const text = deleted ? "" : (buffer?.text ?? "");
  if (!deleted && text === committed) {
    return (
      <Notice
        title="No changes left in this file"
        action={
          <Button size="sm" onClick={() => ws.open({ kind: "file", ref: "local", path })}>
            Open the file
          </Button>
        }
      >
        It is the same as in the last commit.
      </Notice>
    );
  }
  return (
    <>
      {bar}
      <Suspense fallback={<Waiting busy />}>
        <DiffEditor
          path={path}
          old={committed}
          text={text}
          mode={added || deleted ? "inline" : p.mode}
          readOnly={readOnly || deleted || (touch && !p.typing)}
          touch={touch}
          revert={!readOnly && !deleted && !added && !touch}
          onChange={(t) => ws.edit(path, t)}
          onCursor={(cursor) => ws.status.set((s) => ({ ...s, cursor }))}
          onFit={(fit) => ws.status.set((s) => ({ ...s, ...fit }))}
          steps={p.steps}
        />
      </Suspense>
    </>
  );
}
