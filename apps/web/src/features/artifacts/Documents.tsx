// Viewers of files that are text: plans, Markdown, tables, whiteboards, Mermaid and anything else, with
// editing in the Code page's editor. Saves name the version they started from; if somebody changed the
// file meanwhile, nothing is overwritten unless the user says so.
import { createContext, lazy, Suspense, useContext, useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import type { Components } from "react-markdown";
import type { ArtifactKind } from "../../bindings";
import { errorMessage } from "../../api/client";
import { href } from "../../lib/router";
import { notify } from "../../store/app";
import { Button, ButtonLink, cx, Spinner } from "../../components/ui";
import { Checkbox } from "../../components/form";
import { Markdown, type MarkdownExtras } from "../blocks/Markdown";
import { parseCsv, separatorFor } from "./csv";
import { artifactsNow, isStale, loadArtifacts, useArtifactText, useViewUrl, writeArtifact } from "./data";
import { Confirm, SendToChat, buildHref } from "./dialogs";
import { baseName, resolveLink, uniqueName, whiteboardFor } from "./files";
import { useEnv } from "./Frame";
import { parsePlan, toggleTask, withoutFrontMatter } from "./plan";
import { useMedia } from "../../lib/media";
import { keys } from "../code/keys";
import "./artifacts.css";

const TextEditor = lazy(() => import("./TextEditor"));
const Whiteboard = lazy(() => import("./whiteboard/Whiteboard"));

export function TextKindView({ kind }: { kind: ArtifactKind }) {
  const { projectId, artifact } = useEnv();
  const { text, error, retry } = useArtifactText(projectId, artifact);
  const { Frame } = useEnv();
  if (text === undefined)
    return (
      <Frame>
        {error ? (
          <div className="p-4 md:p-6">
            <p className="text-sm text-err">Couldn't load this file: {error}</p>
            <Button size="sm" className="mt-3" onClick={retry}>
              Try again
            </Button>
          </div>
        ) : (
          <Loading />
        )}
      </Frame>
    );
  switch (kind) {
    case "plan":
      return <DocumentView text={text} plan />;
    case "markdown":
      return <DocumentView text={text} />;
    case "table":
      return <TableView text={text} />;
    case "whiteboard":
      return <WhiteboardView text={text} />;
    case "mermaid":
      return <MermaidView text={text} />;
    default:
      return <TextView text={text} />;
  }
}

export function Loading() {
  return (
    <div className="flex items-center gap-2 p-4 text-sm text-faint md:p-6" aria-busy="true">
      <Spinner /> Loading
    </div>
  );
}

// --- drafts ----------------------------------------------------------------------------------

/** What the user typed and the version it started from. */
function useDraft() {
  const { projectId, artifact } = useEnv();
  const [draft, setDraft] = useState<{ text: string; base: string } | null>(null);
  const [saving, setSaving] = useState(false);
  const [conflict, setConflict] = useState(false);
  const change = (text: string) => setDraft((d) => ({ text, base: d?.base ?? artifact.hash }));
  const discard = () => {
    setDraft(null);
    setConflict(false);
  };
  /** True once it is saved. */
  const save = async (overwrite = false): Promise<boolean> => {
    if (!draft) return true;
    setSaving(true);
    try {
      await writeArtifact(projectId, artifact.path, draft.text, overwrite ? null : draft.base);
      discard();
      return true;
    } catch (e) {
      if (isStale(e)) {
        setConflict(true);
        void loadArtifacts(projectId);
      } else notify("error", errorMessage(e));
      return false;
    } finally {
      setSaving(false);
    }
  };
  return { draft, dirty: !!draft, saving, conflict, change, discard, save };
}

/** Amber: the user has to decide. */
function ConflictNote({ onReload, onOverwrite }: { onReload: () => void; onOverwrite: () => void }) {
  return (
    <div role="alert" className="flex flex-wrap items-center gap-x-4 gap-y-2 bg-warn/10 px-4 py-2 text-sm md:px-6">
      <p className="min-w-48 flex-1 text-fg">
        <span className="font-medium text-warn">Changed meanwhile.</span> Somebody saved this file while you edited it. Reload to see theirs (your changes are dropped), or overwrite it with yours.
      </p>
      <span className="flex gap-2">
        <Button size="sm" onClick={onReload}>
          Reload
        </Button>
        <Button size="sm" variant="danger" onClick={onOverwrite}>
          Overwrite
        </Button>
      </span>
    </div>
  );
}

function EditorBox({ text, onChange, onSave, autoFocus }: { text: string; onChange: (t: string) => void; onSave: () => void; autoFocus?: boolean }) {
  const { artifact } = useEnv();
  const touch = useMedia("(pointer: coarse)");
  return (
    <Suspense fallback={<Loading />}>
      <TextEditor path={artifact.path} text={text} touch={touch} onChange={onChange} onSave={onSave} autoFocus={autoFocus} />
    </Suspense>
  );
}

/** Files made a moment ago open in the editor. */
const toEdit = new Set<string>();
export const editOnOpen = (path: string) => void toEdit.add(path);

/** Edit, Save and Cancel for viewers that show the file and edit it on request. */
function useEditing(label = "Edit") {
  const d = useDraft();
  const { artifact } = useEnv();
  const [editing, setEditing] = useState(() => toEdit.has(artifact.path));
  useEffect(() => void toEdit.delete(artifact.path), [artifact.path]);
  const [leaving, setLeaving] = useState(false);
  const stop = () => {
    d.discard();
    setEditing(false);
    setLeaving(false);
  };
  const save = async (overwrite = false) => {
    if (await d.save(overwrite)) setEditing(false);
  };
  const actions = editing ? (
    <>
      <Button size="sm" variant="ghost" onClick={() => (d.dirty ? setLeaving(true) : stop())}>
        Cancel
      </Button>
      <Button size="sm" variant="primary" busy={d.saving} disabled={!d.dirty} onClick={() => void save()} shortcut={keys("Mod+S")}>
        Save
      </Button>
    </>
  ) : (
    <Button size="sm" onClick={() => setEditing(true)}>
      {label}
    </Button>
  );
  const note = d.conflict ? <ConflictNote onReload={stop} onOverwrite={() => void save(true)} /> : null;
  const dialog = leaving ? (
    <Confirm title="Drop your changes?" action="Drop changes" danger onConfirm={stop} onClose={() => setLeaving(false)}>
      What you changed in this file since you started editing is not saved and will be lost.
    </Confirm>
  ) : null;
  return { ...d, editing, actions, note, dialog, save };
}

// --- Markdown and plans --------------------------------------------------------------------

type NodeWithProps = { properties?: Record<string, unknown> };
type Hast = { type: string; tagName?: string; properties?: Record<string, unknown>; children?: Hast[] };

/** Numbers the task boxes in document order, which is the order of `parsePlan`. */
const numberTasks = () => (tree: Hast) => {
  let n = 0;
  const walk = (x: Hast) => {
    if (x.type === "element" && x.tagName === "input" && x.properties?.type === "checkbox") x.properties.dataTask = n++;
    x.children?.forEach(walk);
  };
  walk(tree);
};
const TASK_PLUGINS: MarkdownExtras["rehypePlugins"] = [numberTasks];

type Doc = { projectId: string; path: string; view: ((path: string, version?: string) => string) | null; toggle?: (index: number, done: boolean) => void };
const DocContext = createContext<Doc | null>(null);

function DocLink({ href: to, children }: { href?: string; children?: ReactNode }) {
  const { projectId, path } = useContext(DocContext)!;
  const target = to ? resolveLink(path, to) : null;
  if (target) return <a href={href({ name: "artifacts", projectId, path: target })}>{children}</a>;
  if (to && /^(https?:|mailto:)/i.test(to))
    return (
      <a href={to} target="_blank" rel="noreferrer">
        {children}
      </a>
    );
  return <span title={to}>{children}</span>;
}

function DocImage({ src, alt }: { src?: string; alt?: string }) {
  const { projectId, path, view } = useContext(DocContext)!;
  const target = src ? resolveLink(path, src) : null;
  if (target && view) {
    const hash = artifactsNow(projectId)?.files.find((a) => a.path === target)?.hash;
    return <img src={view(target, hash)} alt={alt ?? ""} loading="lazy" className="max-w-full rounded-md" />;
  }
  if (src && /^https?:/i.test(src))
    return (
      <a href={src} target="_blank" rel="noreferrer">
        {alt || "Image"}
      </a>
    );
  return <span title={src}>{alt || "Image"}</span>;
}

function DocTask({ index, checked }: { index: number; checked: boolean }) {
  const { toggle } = useContext(DocContext)!;
  return <Checkbox checked={checked} disabled={!toggle} aria-label={`Step ${index + 1}`} onValue={(v) => toggle?.(index, v)} />;
}

/** The same for every document, so React never replaces what is on screen; what differs comes from `DocContext`. */
const DOC_COMPONENTS: Components = {
  a: ({ href: to, children }) => <DocLink href={to}>{children}</DocLink>,
  img: ({ src, alt }) => <DocImage src={typeof src === "string" ? src : undefined} alt={alt} />,
  input: ({ node, checked }) => {
    const i = (node as NodeWithProps | undefined)?.properties?.dataTask;
    return typeof i === "number" ? <DocTask index={i} checked={!!checked} /> : null;
  },
};

/**
 * Markdown from the folder: links to other files open them, images in the folder are shown, and a plan's
 * steps can be ticked. Links elsewhere open in a new tab; images from elsewhere stay links.
 */
export function ArtifactMarkdown({ text, onToggle }: { text: string; onToggle?: (index: number, done: boolean) => void }) {
  const { projectId, artifact, open } = useEnv();
  const view = useViewUrl(projectId);
  // A diagram in the text becomes a file of its own next to it, which opens as a whiteboard.
  const toWhiteboard = async (code: string) => {
    const taken = new Set(artifactsNow(projectId)?.files.map((a) => a.path));
    const to = uniqueName(artifact.path.replace(/\.[^./]+$/, "") + " diagram.mmd", taken);
    try {
      await writeArtifact(projectId, to, code, null);
      open(to);
    } catch (err) {
      notify("error", errorMessage(err));
    }
  };
  const doc = useMemo<Doc>(() => ({ projectId, path: artifact.path, view, toggle: onToggle }), [projectId, artifact.path, view, onToggle]);
  return (
    <DocContext value={doc}>
      <div className="artifact-doc text-[0.9375rem] leading-6 text-fg">
        <Markdown text={text} components={DOC_COMPONENTS} rehypePlugins={TASK_PLUGINS} onOpenWhiteboard={toWhiteboard} />
      </div>
    </DocContext>
  );
}

function DocumentView({ text, plan = false }: { text: string; plan?: boolean }) {
  const { projectId, artifact, compact, Frame } = useEnv();
  const e = useEditing();
  const wide = useMedia("(width >= 64rem)") && !compact;
  const [pending, setPending] = useState<string | null>(null);
  const shown = e.draft?.text ?? pending ?? text;
  const body = useMemo(() => withoutFrontMatter(shown), [shown]);
  const progress = useMemo(() => (plan ? parsePlan(shown) : null), [plan, shown]);
  const tick = useTicks(text, setPending);
  const [sending, setSending] = useState(false);
  const doc = useRef<HTMLDivElement>(null);

  const actions = (
    <>
      {plan && !e.editing ? (
        <>
          <ButtonLink size="sm" variant="primary" href={buildHref(projectId, artifact)}>
            Build this
          </ButtonLink>
          <Button size="sm" onClick={() => setSending(true)}>
            Send to a chat…
          </Button>
        </>
      ) : null}
      {e.actions}
    </>
  );

  const reading = (
    <div ref={doc} className={cx("mx-auto w-full", e.editing && wide ? "max-w-none" : "max-w-6xl", compact ? "px-4 py-4" : "px-4 py-5 md:px-8 md:py-7")}>
      <ArtifactMarkdown text={body} onToggle={plan && !e.editing ? tick : undefined} />
    </div>
  );

  return (
    <Frame actions={actions} note={e.note ?? (progress?.total ? <Progress plan={progress} compact={compact} onSection={(n) => scrollToHeading(doc.current, n)} /> : null)}>
      {e.editing ? (
        <div className="flex min-h-0 flex-1">
          <div className={cx("flex min-h-0 min-w-0 flex-1 flex-col", wide && "border-r border-line")}>
            <EditorBox text={e.draft?.text ?? text} onChange={e.change} onSave={() => void e.save()} autoFocus />
          </div>
          {wide ? <div className="min-h-0 min-w-0 flex-1 overflow-y-auto">{reading}</div> : null}
        </div>
      ) : (
        <div className="flex min-h-0 flex-1">
          <div className="min-h-0 min-w-0 flex-1 overflow-y-auto">{reading}</div>
          {plan && progress && progress.sections.length > 1 && !compact ? <Sections plan={progress} onSection={(n) => scrollToHeading(doc.current, n)} /> : null}
        </div>
      )}
      {e.dialog}
      {sending ? <SendToChat projectId={projectId} path={artifact.path} onClose={() => setSending(false)} /> : null}
    </Frame>
  );
}

/** Ticking steps one after another: each save starts from the one before, so quick clicks don't collide. */
function useTicks(text: string, setPending: (t: string | null) => void) {
  const { projectId, artifact } = useEnv();
  const latest = useRef({ hash: artifact.hash, text });
  const busy = useRef(0);
  const chain = useRef<Promise<void>>(Promise.resolve());
  useEffect(() => {
    if (!busy.current) latest.current = { hash: artifact.hash, text };
  }, [artifact.hash, text]);
  return (index: number, done: boolean) => {
    busy.current++;
    chain.current = chain.current.then(async () => {
      const { hash, text: before } = latest.current;
      const next = toggleTask(before, index, done);
      setPending(next);
      try {
        const a = await writeArtifact(projectId, artifact.path, next, hash);
        latest.current = { hash: a.hash, text: next };
      } catch (err) {
        busy.current = 1;
        if (isStale(err)) {
          notify("warn", "The plan was changed meanwhile. Here is the new version: tick the step again if it still needs it.");
          void loadArtifacts(projectId);
        } else notify("error", errorMessage(err));
      } finally {
        if (--busy.current === 0) setPending(null);
      }
    });
  };
}

function scrollToHeading(root: HTMLElement | null, n: number) {
  root?.querySelectorAll("h1, h2, h3, h4, h5, h6")[n]?.scrollIntoView({ behavior: "smooth", block: "start" });
}

/** A 2px line filled with ink as far as the steps are done. */
function Bar({ done, total, className }: { done: number; total: number; className?: string }) {
  return (
    <span aria-hidden className={cx("relative block h-0.5 bg-line-strong", className)}>
      <span className="absolute inset-y-0 left-0 bg-fg" style={{ width: `${total ? (done / total) * 100 : 0}%` }} />
    </span>
  );
}

function Progress({ plan, compact, onSection }: { plan: ReturnType<typeof parsePlan>; compact: boolean; onSection: (n: number) => void }) {
  const all = plan.done === plan.total;
  return (
    <div className={cx("border-b border-line", compact ? "px-4 py-2.5" : "px-4 py-3 md:px-8")}>
      <div className="flex items-center gap-4">
        <p className="shrink-0 text-sm text-fg tabular-nums" role="status">
          {all ? (
            <>All {plan.total} steps done</>
          ) : (
            <>
              <span className="font-semibold">{plan.done}</span> of {plan.total} steps done
            </>
          )}
        </p>
        <Bar done={plan.done} total={plan.total} className="max-w-72 flex-1" />
      </div>
      {!compact && plan.sections.length > 1 ? (
        <ul className="mt-2 flex flex-wrap gap-x-4 gap-y-1 text-xs xl:hidden" aria-label="Sections">
          {plan.sections.map((s) => (
            <li key={s.heading}>
              <button type="button" className="text-muted hover:text-fg" onClick={() => onSection(s.heading)}>
                {s.title} <span className="text-faint tabular-nums">{s.done}/{s.total}</span>
              </button>
            </li>
          ))}
        </ul>
      ) : null}
    </div>
  );
}

function Sections({ plan, onSection }: { plan: ReturnType<typeof parsePlan>; onSection: (n: number) => void }) {
  return (
    <nav aria-label="Sections" className="hidden w-64 shrink-0 overflow-y-auto border-l border-line px-4 py-6 xl:block">
      <ul className="flex flex-col gap-3">
        {plan.sections.map((s) => (
          <li key={s.heading}>
            <button type="button" onClick={() => onSection(s.heading)} className="group block w-full text-left">
              <span className="flex items-baseline gap-2 text-sm">
                <span className={cx("min-w-0 flex-1 truncate", s.done === s.total ? "text-muted" : "text-fg", "group-hover:underline group-hover:underline-offset-4")}>{s.title}</span>
                <span className="shrink-0 text-xs text-faint tabular-nums">
                  {s.done}/{s.total}
                </span>
              </span>
              <Bar done={s.done} total={s.total} className="mt-1.5" />
            </button>
          </li>
        ))}
      </ul>
    </nav>
  );
}

// --- plain text ------------------------------------------------------------------------------

function TextView({ text }: { text: string }) {
  const { Frame } = useEnv();
  const d = useDraft();
  return (
    <Frame
      note={d.conflict ? <ConflictNote onReload={d.discard} onOverwrite={() => void d.save(true)} /> : null}
      actions={
        d.dirty ? (
          <>
            <Button size="sm" variant="ghost" onClick={d.discard}>
              Revert
            </Button>
            <Button size="sm" variant="primary" busy={d.saving} onClick={() => void d.save()} shortcut={keys("Mod+S")}>
              Save
            </Button>
          </>
        ) : null
      }
    >
      <div className="flex min-h-0 flex-1 flex-col">
        <EditorBox text={d.draft?.text ?? text} onChange={d.change} onSave={() => void d.save()} />
      </div>
    </Frame>
  );
}

// --- tables ----------------------------------------------------------------------------------

const MAX_ROWS = 2000;
const NUMBER = /^[-+]?[$€£]?\d[\d,_ ]*(\.\d+)?%?$/;

function TableView({ text }: { text: string }) {
  const { artifact, compact, Frame } = useEnv();
  const e = useEditing();
  const table = useMemo(() => parseCsv(text, separatorFor(artifact.path, text), MAX_ROWS + 1), [text, artifact.path]);
  const [head, ...rows] = table.rows;
  const width = Math.max(0, ...table.rows.map((r) => r.length));
  // Columns of numbers line up on the right.
  const numeric = useMemo(() => {
    const sample = table.rows.slice(1, 201);
    return Array.from({ length: width }, (_, i) => sample.some((r) => r[i]?.trim()) && sample.every((r) => !r[i]?.trim() || NUMBER.test(r[i].trim())));
  }, [table, width]);
  return (
    <Frame actions={e.actions} note={e.note}>
      {e.editing ? (
        <div className="flex min-h-0 flex-1 flex-col">
          <EditorBox text={e.draft?.text ?? text} onChange={e.change} onSave={() => void e.save()} autoFocus />
        </div>
      ) : !head ? (
        <p className="p-4 text-sm text-muted md:p-6">This table is empty.</p>
      ) : (
        <div className="min-h-0 flex-1 overflow-auto">
          <table className="artifact-table text-sm tabular-nums">
            <thead>
              <tr>
                <th aria-label="Row" />
                {Array.from({ length: width }, (_, i) => (
                  <th key={i} scope="col" className={numeric[i] ? "num" : undefined}>
                    {head[i] ?? ""}
                  </th>
                ))}
              </tr>
            </thead>
            <tbody>
              {rows.map((r, n) => (
                <tr key={n}>
                  <th scope="row">{n + 1}</th>
                  {Array.from({ length: width }, (_, i) => (
                    <td key={i} className={numeric[i] ? "num" : undefined} title={r[i] && r[i].length > 40 ? r[i] : undefined}>
                      {r[i] ?? ""}
                    </td>
                  ))}
                </tr>
              ))}
            </tbody>
          </table>
          {table.more ? (
            <p className={cx("border-t border-line text-xs text-muted", compact ? "px-4 py-2" : "px-4 py-3 md:px-6")}>
              The first {MAX_ROWS.toLocaleString()} rows are shown. Download the file for the rest.
            </p>
          ) : null}
        </div>
      )}
      {e.dialog}
    </Frame>
  );
}

// --- whiteboards and Mermaid -----------------------------------------------------------------

function WhiteboardView({ text }: { text: string }) {
  const { projectId, artifact, compact, Frame, open } = useEnv();
  const [dirty, setDirty] = useState(false);
  const save = async (json: string) => {
    try {
      await writeArtifact(projectId, artifact.path, json, artifact.hash);
    } catch (e) {
      if (!isStale(e)) return notify("error", errorMessage(e));
      // Theirs stays; ours goes next to it.
      const taken = new Set(artifactsNow(projectId)?.files.map((a) => a.path));
      const copy = uniqueName(artifact.path, taken);
      await writeArtifact(projectId, copy, json, null);
      notify("warn", `This whiteboard was changed meanwhile. Yours is saved as ${baseName(copy)}.`);
      open(copy);
    }
  };
  return (
    <Frame actions={dirty ? <span className="text-xs text-warn">Not saved yet</span> : null}>
      <Board>
        <Whiteboard source={text} format="excalidraw" readOnly={compact} onSave={save} onDirty={setDirty} />
      </Board>
    </Frame>
  );
}

function MermaidView({ text }: { text: string }) {
  const { projectId, artifact, compact, Frame, open } = useEnv();
  const e = useEditing("Edit source");
  const save = async (json: string) => {
    const taken = new Set(artifactsNow(projectId)?.files.map((a) => a.path));
    const to = uniqueName(whiteboardFor(artifact.path), taken);
    try {
      await writeArtifact(projectId, to, json, null);
      notify("info", `Saved as ${baseName(to)}, next to the diagram.`);
      open(to);
    } catch (err) {
      notify("error", errorMessage(err));
    }
  };
  return (
    <Frame actions={compact && !e.editing ? null : e.actions} note={e.note}>
      {e.editing ? (
        <div className="flex min-h-0 flex-1 flex-col">
          <EditorBox text={e.draft?.text ?? text} onChange={e.change} onSave={() => void e.save()} autoFocus />
        </div>
      ) : (
        <Board>
          <Whiteboard source={text} format="mermaid" readOnly={compact} onSave={save} />
        </Board>
      )}
      {e.dialog}
    </Frame>
  );
}

function Board({ children }: { children: ReactNode }) {
  return (
    <div className="flex min-h-0 flex-1 flex-col">
      <Suspense fallback={<Loading />}>{children}</Suspense>
    </div>
  );
}
