// The Code page for one branch: the explorer, tabs, editor and status bar, like VS Code.
// What is open lives in the branch's `Workspace`; the address shows the active tab, so every file,
// diff and commit can be linked and Back works.
import "./code.css";
import { useEffect, useLayoutEffect, useMemo, useRef, useState, type PointerEvent, type ReactNode } from "react";
import type { CodeEntry, CodeTree, Project } from "../../bindings";
import { api } from "../../api/client";
import { href, navigate, type CodeLocation } from "../../lib/router";
import { notify, useApp } from "../../store/app";
import { useStore } from "../../store/store";
import { PageHeader } from "../../components/Layout";
import { replaceHash } from "../../lib/history";
import { useBranchSync } from "../../components/SyncNote";
import { unsyncedPaths } from "../../lib/sync";
import { Button, cx, EmptyState, IconButton, Kbd, Modal, Tooltip } from "../../components/ui";
import { IconArrowDown, IconArrowUp, IconBack, IconChevron, IconSearch, IconSidebar } from "../../components/icons";
import { activeTab, docId, docPath, isDirty, type Doc } from "./buffers";
import { ChangesPage, discardChange } from "./Changes";
import { CommitPane } from "./CommitPane";
import type { EditorCommand } from "./editor/Editor";
import { Explorer, type ExplorerHandle } from "./Explorer";
import { DiffPane, FilePane, preloadEditor, type PaneProps } from "./FilePane";
import { IconCollapse, IconFile, IconInline, IconNewFile, IconNewFolder, IconReload, IconSplit } from "./icons";
import { keys, mod } from "./keys";
import { DEFAULT, layoutNow, MAX_SIDE, MIN_SIDE, setLayout, useCodeLayout } from "./layout";
import { LoadError, PanelHeader, plural, sentence, useLoad, usePhone, useSlow } from "./parts";
import { QuickOpen } from "./QuickOpen";
import { StatusBar, VersionPicker, useEditingState, useSync, type Place } from "./StatusBar";
import { TabStrip, tabTitle } from "./TabStrip";
import { applyEdits, baseName, dirName, isUncommitted } from "./tree";
import { activeDoc, workspaceFor, type State, type Workspace } from "./workspace";

/** Goes up when the branches may have changed, so what is on screen follows the agents. */
function useBranchRev(projectId: string): [number, () => void] {
  const [rev, setRev] = useState(0);
  const reload = () => setRev((r) => r + 1);
  const changes = useApp((s) => s.branchRevs[projectId] ?? 0);
  const connection = useApp((s) => s.connection);
  const seen = useRef({ changes, online: false, missed: false });
  useEffect(() => {
    const s = seen.current;
    if (connection === "open") s.online = true;
    else if (s.online) s.missed = true;
    if (s.changes === changes && !(s.missed && connection === "open")) return;
    s.changes = changes;
    s.missed = false;
    reload();
  }, [changes, connection]);
  return [rev, reload];
}

/** The address of what is on screen. */
function locationOf(s: State, branch: string, phone: boolean): CodeLocation {
  const doc = phone && s.screen === "side" ? undefined : activeDoc(s);
  switch (doc?.kind) {
    case "file":
      return { branch, view: "files", path: doc.path, ...(doc.ref === "origin" ? { version: "origin" } : {}) };
    case "diff":
      return { branch, view: "changes", path: doc.path };
    case "changes":
      return { branch, view: "changes" };
    case "commit":
      return { branch, commit: doc.sha };
    default:
      return { branch, version: s.browse };
  }
}

function docOf({ view, version, path, commit }: CodeLocation): Doc | null {
  if (commit) return { kind: "commit", sha: commit };
  if (view === "changes") return path ? { kind: "diff", path } : { kind: "changes" };
  return path ? { kind: "file", ref: version ?? "local", path } : null;
}

export function Workbench({ project, branch, branches, loc }: { project: Project; branch: string; branches: string[]; loc: CodeLocation }) {
  const projectId = project.id;
  const ws = useMemo(() => workspaceFor(projectId, branch), [projectId, branch]);
  const phone = usePhone();
  const layout = useCodeLayout();
  const browse = useStore(ws.store, (s) => s.browse);
  const screen = useStore(ws.store, (s) => s.screen);
  const tab = useStore(ws.store, activeTab);
  const doc = tab?.doc;
  const version = browse === "origin" ? "origin" : "local";

  // --- address ------------------------------------------------------------------------------------
  const here = (l: CodeLocation) => href({ name: "code", projectId, ...l });
  const address = useStore(ws.store, (s) => here(locationOf(s, branch, phone)));
  const asked = here({ ...loc, branch });
  const applied = useRef<string | null>(null);
  useLayoutEffect(() => {
    if (applied.current === null || asked !== here(locationOf(ws.state, branch, phone))) {
      const target = docOf(loc);
      ws.update((s) => ({ ...s, browse: loc.version ?? "local", screen: "side" }));
      if (target) {
        const open = ws.state.tabs.find((t) => t.id === docId(target));
        ws.open(open?.doc ?? target);
      }
    }
    applied.current = asked;
  }, [asked]);
  useEffect(() => {
    const now = here(locationOf(ws.state, branch, phone));
    if (location.hash === now) return;
    // A step of the user's is a step back; filling in what the link left out isn't.
    const bare = !loc.path && loc.view !== "changes";
    if (bare && !phone) {
      replaceHash(now);
    } else location.hash = now;
  }, [address]);

  useEffect(() => {
    ws.enter();
    preloadEditor();
    return () => ws.leave();
  }, [ws]);

  // --- files --------------------------------------------------------------------------------------
  const [rev, reload] = useBranchRev(projectId);
  const local = useLoad(branch, rev, () => api.codeTree(projectId, { branch, version: "local" }));
  // Saves show at once; the Hub's own list replaces them when it arrives.
  const [patched, setPatched] = useState<{ over: CodeTree; entries: CodeEntry[] } | null>(null);
  const tip = useMemo(() => (local.data && patched?.over === local.data ? { ...local.data, entries: patched.entries } : local.data), [local.data, patched]);
  const other = useLoad(browse === "local" ? null : branch, rev, () => api.codeTree(projectId, { branch, version: "origin" }));
  const shown = browse === "local" ? { data: tip, error: local.error } : other;

  const reloadSoon = useRef<ReturnType<typeof setTimeout>>(undefined);
  const latest = useRef(local.data);
  latest.current = local.data;
  useEffect(() => {
    ws.onSaved = (edits) => {
      const over = latest.current;
      if (over) {
        setPatched((p) => {
          const entries = p?.over === over ? p.entries : over.entries;
          const known = new Map(entries.filter((e) => e.change === "modified" || e.change === "added").map((e) => [e.path, e]));
          return edits.every((e) => e.op === "write" && known.has(e.path)) ? p : { over, entries: applyEdits(entries, edits) };
        });
      }
      clearTimeout(reloadSoon.current);
      reloadSoon.current = setTimeout(reload, 1500);
    };
    return () => {
      ws.onSaved = () => {};
      clearTimeout(reloadSoon.current);
    };
  }, [ws]);
  useEffect(() => {
    if (local.data && !local.data.locked) ws.freed();
  }, [local.data]);

  const unfinished = tip?.uncommitted?.unfinished;
  const conflicts = useMemo(() => new Set(browse === "local" ? unfinished?.conflicts : []), [unfinished, browse]);
  // Only what needs the user is marked: an automatic sync that is about to happen is not news.
  const { view: syncView, summary: syncSummary } = useBranchSync(project.id, branch);
  const unsynced = useMemo(() => (syncSummary.tone === "quiet" ? undefined : unsyncedPaths(syncView)), [syncView, syncSummary.tone]);
  const uncommitted = useMemo(() => (tip?.entries ?? []).filter(isUncommitted).length, [tip]);
  const chatHref = useApp((s) => {
    const chats = s.graphs[projectId]?.lanes.find((l) => l.branch === branch)?.blocks.filter((b) => b.status === "running" || b.status === "needs_approval");
    return chats?.length ? href({ name: "block", blockId: chats[0].id, tab: "session" }) : undefined;
  });

  // --- what the parts do ----------------------------------------------------------------------------
  const explorer = useRef<ExplorerHandle>(null);
  const commands = useRef<((c: EditorCommand) => void) | null>(null);
  const steps = useRef<((dir: 1 | -1) => void) | null>(null);
  const [quick, setQuick] = useState<string | null>(null);
  const [closing, setClosing] = useState<string[] | null>(null);
  const [typing, setTyping] = useState(false);
  useEffect(() => setTyping(false), [tab?.id]);

  const showFiles = () => {
    setLayout({ side: true });
    ws.set({ screen: "side" });
    setTimeout(() => explorer.current?.focus(), 0);
  };
  const showChanges = () => ws.open({ kind: "changes" }, { keep: true });
  const openFile = (path: string, how: "preview" | "keep", at?: { line: number }) => {
    const entry = shown.data?.entries.find((e) => e.path === path);
    ws.open(browse === "local" && entry?.change === "deleted" ? { kind: "diff", path } : { kind: "file", ref: browse, path }, { keep: how === "keep", focus: how === "keep", at });
  };
  const close = (ids: string[]) => {
    const asks = ids.filter((id) => ws.losesWork(id));
    ids.filter((id) => !asks.includes(id)).forEach((id) => ws.close(id));
    if (asks.length) setClosing(asks);
  };
  const step = (dir: 1 | -1) => {
    const { tabs, active } = ws.state;
    if (tabs.length > 1) ws.open(tabs[(tabs.findIndex((t) => t.id === active) + dir + tabs.length) % tabs.length].doc, { focus: true });
  };
  const done = () =>
    void ws.done().then((ok) => {
      setTyping(false);
      if (!ok) notify("warn", "Some changes could not be saved yet, so the branch is still yours");
    });
  const place: Place = {
    project,
    branch,
    branches,
    version,
    tip,
    onBranch: (b) => navigate({ name: "code", projectId, branch: b, version, ...(doc?.kind === "file" ? { path: doc.path } : doc?.kind === "changes" ? { view: "changes" as const } : {}) }),
    onVersion: (v) => {
      ws.set({ browse: v });
      if (doc?.kind === "file") ws.open({ kind: "file", ref: v, path: doc.path });
    },
    onSynced: reload,
  };

  const shortcut = useRef<(e: KeyboardEvent) => void>(() => {});
  shortcut.current = (e) => {
    const k = e.key.toLowerCase();
    const is = (code: string) => e.code === code || k === code.replace(/^Key/, "").toLowerCase();
    const busy = !!document.querySelector('[role="dialog"]');
    const act = (f: () => void) => {
      e.preventDefault();
      e.stopPropagation();
      f();
    };
    if (mod(e) && !e.altKey && !e.shiftKey && k === "s") return act(() => void ws.flush().then((ok) => ok || ws.state.phase === "refused" || notify("warn", ws.state.saveError ?? "Not saved yet")));
    if (busy) return;
    if (mod(e) && !e.altKey && !e.shiftKey) {
      if (k === "p") return act(() => setQuick(""));
      if (k === "b") return act(() => setLayout({ side: !layoutNow().side }));
    }
    if (mod(e) && !e.altKey && e.shiftKey && k === "e") return act(showFiles);
    if (e.ctrlKey && !e.metaKey && !e.altKey) {
      if (e.shiftKey && k === "g") return act(showChanges);
      if (!e.shiftKey && k === "g") return act(() => setQuick(":"));
      // Only the desktop app and installed apps get this one.
      if (e.key === "Tab") return act(() => step(e.shiftKey ? -1 : 1));
    }
    if (e.altKey && !e.ctrlKey && !e.metaKey && !e.shiftKey) {
      if (is("KeyW")) return act(() => tab && close([tab.id]));
      if (e.code === "BracketLeft") return act(() => step(-1));
      if (e.code === "BracketRight") return act(() => step(1));
      const n = /^Digit([1-9])$/.exec(e.code)?.[1];
      const to = n && ws.state.tabs[Number(n) - 1];
      if (to) return act(() => ws.open(to.doc, { focus: true }));
    }
  };
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => shortcut.current(e);
    window.addEventListener("keydown", onKey, true);
    return () => window.removeEventListener("keydown", onKey, true);
  }, []);

  // --- side bar -----------------------------------------------------------------------------------
  const slow = useSlow(!shown.data && !shown.error);
  const changes =
    browse === "local" && (uncommitted || unfinished) ? (
      <button
        type="button"
        onClick={showChanges}
        title={`Show what isn't committed, and commit it (${keys("Ctrl+Shift+G")})`}
        className="h-6 min-w-0 truncate rounded-md px-2 text-xs font-medium text-warn hover:bg-fg/[0.05] focus-visible:shadow-[inset_0_0_0_1px_var(--color-fg)] pointer-coarse:h-9"
      >
        {unfinished ? `${unfinished.kind === "cherry_pick" ? "Cherry-pick" : unfinished.kind[0].toUpperCase() + unfinished.kind.slice(1)} unfinished` : plural(uncommitted, "change")}
      </button>
    ) : null;

  const side = (
    <>
      <PanelHeader title={phone ? <SyncedAt {...place} /> : browse === "origin" ? "Explorer, origin" : "Explorer"} aside={changes}>
        {browse === "local" && !tip?.locked ? (
          <>
            <IconButton label="New file" title="New file" tooltip={false} size="xs" onClick={() => explorer.current?.create("file")}>
              <IconNewFile />
            </IconButton>
            <IconButton label="New folder" title="New folder" tooltip={false} size="xs" onClick={() => explorer.current?.create("folder")}>
              <IconNewFolder />
            </IconButton>
          </>
        ) : null}
        <SyncButton {...place} />
        <IconButton label="Collapse folders" title="Collapse folders" tooltip={false} size="xs" onClick={() => ws.set({ expanded: new Set() })}>
          <IconCollapse />
        </IconButton>
        {!phone ? (
          <IconButton label="Hide explorer" title={`Hide explorer (${keys("Mod+B")})`} tooltip={false} size="xs" onClick={() => setLayout({ side: false })}>
            <IconSidebar size={14} />
          </IconButton>
        ) : null}
      </PanelHeader>
      {shown.error && !shown.data ? (
        <LoadError title="Couldn't load the files" error={shown.error} onRetry={reload} />
      ) : !shown.data ? (
        slow ? <p className="px-3 text-sm text-faint">Loading the files…</p> : null
      ) : browse === "origin" && !shown.data.commit ? (
        <EmptyState
          className="px-3"
          title="Not on origin yet"
          description="This branch only exists here so far. You can push it from the timeline."
          action={
            <Button size="sm" onClick={() => place.onVersion("local")}>
              Show the local version
            </Button>
          }
        />
      ) : (
        <Explorer
          ws={ws}
          handle={explorer}
          entries={shown.data.entries}
          conflicts={conflicts}
          selected={(doc?.kind === "file" && doc.ref === browse) || (doc?.kind === "diff" && browse === "local") ? doc.path : undefined}
          editable={browse === "local" && !tip?.locked}
          unsynced={browse === "local" ? unsynced : undefined}
          truncated={shown.data.truncated}
          hrefOf={(path) => here({ branch, view: "files", path, version })}
          onOpen={openFile}
          onDiff={(path) => ws.open({ kind: "diff", path }, { keep: true })}
          onDiscard={(e) => discardChange(ws, projectId, branch, tip!, e)}
        />
      )}
    </>
  );

  // --- editor area ----------------------------------------------------------------------------------
  const area = useRef<HTMLDivElement>(null);
  const [wide, setWide] = useState(true);
  useLayoutEffect(() => {
    const el = area.current;
    if (!el || typeof ResizeObserver === "undefined") return;
    const ro = new ResizeObserver(() => setWide(el.clientWidth >= 760));
    ro.observe(el);
    return () => ro.disconnect();
  }, []);
  const pane: PaneProps = { ws, projectId, branch, tip, rev, onRetry: reload, chatHref, mode: wide ? layout.diff : "inline", commands, steps, typing };
  const all = useLoad(doc?.kind === "changes" ? branch : null, rev, () => api.codeDiff(projectId, { branch }));
  const content = !doc ? (
    <Welcome tip={tip} />
  ) : doc.kind === "file" ? (
    <FilePane {...pane} doc={doc} />
  ) : doc.kind === "diff" ? (
    <DiffPane {...pane} doc={doc} />
  ) : doc.kind === "commit" ? (
    <CommitPane projectId={projectId} sha={doc.sha} />
  ) : (
    <ChangesPage
      ws={ws}
      projectId={projectId}
      branch={branch}
      tree={tip}
      diff={all}
      onRetry={reload}
      onOpen={(path, what) => ws.open(what === "diff" ? { kind: "diff", path } : { kind: "file", ref: "local", path }, { keep: true, focus: what === "file" })}
      onCommitted={reload}
    />
  );
  const tools =
    doc?.kind === "diff" ? (
      <>
        <IconButton label="Previous change" title="Previous change" tooltip={false} size="xs" onClick={() => steps.current?.(-1)}>
          <IconArrowUp size={14} />
        </IconButton>
        <IconButton label="Next change" title="Next change" tooltip={false} size="xs" onClick={() => steps.current?.(1)}>
          <IconArrowDown size={14} />
        </IconButton>
        {wide ? (
          <IconButton
            label={layout.diff === "split" ? "Show as one text" : "Show side by side"}
            title={layout.diff === "split" ? "Show as one text" : "Show side by side"}
            tooltip={false}
            size="xs"
            onClick={() => setLayout({ diff: layout.diff === "split" ? "inline" : "split" })}
          >
            {layout.diff === "split" ? <IconInline /> : <IconSplit />}
          </IconButton>
        ) : null}
        {tip?.entries.some((e) => e.path === doc.path && e.change !== "deleted") ? (
          <IconButton label="Open the file" title="Open the file" tooltip={false} size="xs" onClick={() => ws.open({ kind: "file", ref: "local", path: doc.path }, { focus: true })}>
            <IconFile />
          </IconButton>
        ) : null}
      </>
    ) : doc?.kind === "file" && doc.ref === "local" && tip?.entries.some((e) => e.path === doc.path && e.change === "modified") ? (
      <IconButton label="Show what changed" title="Show what changed" tooltip={false} size="xs" onClick={() => ws.open({ kind: "diff", path: doc.path })}>
        <IconSplit />
      </IconButton>
    ) : null;

  return (
    <div className="code-page flex h-full min-h-0 flex-col">
      <PageHeader
        title="Code"
        actions={
          <>
            {!layout.side ? (
              <Tooltip content="Show explorer" shortcut={keys("Mod+B")} side="bottom" className="max-md:hidden">
                <IconButton label="Show explorer" tooltip={false} size="sm" onClick={() => setLayout({ side: true })}>
                  <IconSidebar size={15} />
                </IconButton>
              </Tooltip>
            ) : null}
            <button
              type="button"
              onClick={() => setQuick("")}
              className="flex h-7 items-center gap-2 rounded-lg bg-fg/[0.045] px-2.5 text-sm text-faint hover:bg-fg/[0.08] hover:text-fg max-md:hidden md:w-56"
            >
              <IconSearch size={13} />
              <span className="flex-1 text-left">Go to file</span>
              <kbd className="font-sans text-xs">{keys("Mod+P")}</kbd>
            </button>
          </>
        }
      />
      <div className="flex min-h-0 flex-1">
        {!phone || screen === "side" ? (
          <aside
            aria-label="Explorer"
            style={phone ? undefined : { width: layout.width, maxWidth: "45%" }}
            className={cx("group/panel relative flex min-h-0 shrink-0 flex-col bg-pane max-md:w-full max-md:bg-bg md:border-r md:border-line-soft", !layout.side && "md:hidden")}
          >
            {phone ? <PhoneTop place={place} onQuick={() => setQuick("")} /> : null}
            {side}
            {phone ? null : <Resizer />}
          </aside>
        ) : null}

        <section ref={area} aria-label="Editor" className={cx("relative flex min-h-0 min-w-0 flex-1 flex-col bg-bg", phone && screen === "side" && "hidden")}>
          {phone && doc ? (
            <PhoneFile ws={ws} doc={doc} typing={typing} readOnly={!!tip?.locked} onTyping={() => setTyping(true)} onDone={done} onBack={() => ws.set({ screen: "side" })} commands={commands} tools={tools} />
          ) : null}
          <TabStrip ws={ws} onClose={close} actions={tools} />
          {doc && docPath(doc) ? <Crumbs path={docPath(doc)!} onFolder={(dir) => (ws.update((s) => ({ ...s, expanded: new Set([...s.expanded, dir]) })), showFiles())} /> : null}
          {content}
        </section>
      </div>
      <StatusBar {...place} ws={ws} onDone={done} onLine={() => setQuick(":")} onProblems={() => commands.current?.("problems")} />

      {quick !== null ? (
        <QuickOpen
          entries={shown.data?.entries ?? []}
          recent={ws.state.recent}
          current={docPath(doc)}
          initial={quick}
          onClose={() => setQuick(null)}
          onOpen={(path, line) => openFile(path, "keep", line ? { line } : undefined)}
          onLine={(line) => doc?.kind === "file" && ws.open(doc, { focus: true, at: { line } })}
        />
      ) : null}
      {closing ? (
        <Modal
          size="sm"
          title={closing.length > 1 ? `Close ${closing.length} files without saving?` : `Close “${baseName(docPath(ws.state.tabs.find((t) => t.id === closing[0])?.doc) ?? "")}” without saving?`}
          onClose={() => setClosing(null)}
          footer={
            <>
              <Button onClick={() => setClosing(null)}>Keep open</Button>
              <Button
                variant="danger"
                autoFocus
                onClick={() => {
                  closing.forEach((id) => ws.close(id, true));
                  setClosing(null);
                }}
              >
                Discard my changes
              </Button>
            </>
          }
        >
          <p className="text-sm text-muted">{ws.state.refusal ? sentence(ws.state.refusal) : "The file was changed by someone else meanwhile."} What you typed isn't saved anywhere else.</p>
        </Modal>
      ) : null}
    </div>
  );
}

function SyncButton(place: Place) {
  const { busy, sync, label } = useSync(place);
  if (place.version === "origin" && !place.project.origin_url) return null;
  return (
    <IconButton label={label} title={label} tooltip={false} size="xs" disabled={busy} onClick={() => void sync()}>
      <IconReload />
    </IconButton>
  );
}

/** Phones have no status bar to say it. */
const SyncedAt = (place: Place) => {
  const s = useSync(place);
  return <span className={cx("font-normal", s.tone)}>{s.text}</span>;
};

/** Drag to resize, double click for the usual width, arrows from the keyboard. */
function Resizer() {
  const { width } = useCodeLayout();
  const [dragging, setDragging] = useState(false);
  const to = (w: number) => setLayout({ width: Math.round(Math.min(MAX_SIDE, Math.max(MIN_SIDE, w))) });
  const onDown = (e: PointerEvent<HTMLDivElement>) => {
    e.preventDefault();
    const el = e.currentTarget;
    const from = e.clientX - width;
    el.setPointerCapture(e.pointerId);
    setDragging(true);
    const move = (m: globalThis.PointerEvent) => (m.clientX - from < MIN_SIDE / 2 ? setLayout({ side: false }) : (setLayout({ side: true }), to(m.clientX - from)));
    const up = () => {
      setDragging(false);
      el.removeEventListener("pointermove", move);
    };
    el.addEventListener("pointermove", move);
    el.addEventListener("pointerup", up, { once: true });
    el.addEventListener("pointercancel", up, { once: true });
  };
  return (
    <div
      role="separator"
      aria-orientation="vertical"
      aria-label="Resize the side bar"
      aria-valuenow={width}
      aria-valuemin={MIN_SIDE}
      aria-valuemax={MAX_SIDE}
      tabIndex={0}
      onPointerDown={onDown}
      onDoubleClick={() => to(DEFAULT.width)}
      onKeyDown={(e) => {
        const d = e.key === "ArrowRight" ? 16 : e.key === "ArrowLeft" ? -16 : 0;
        if (!d) return;
        e.preventDefault();
        to(width + d);
      }}
      className={cx("absolute inset-y-0 -right-1 z-20 w-[7px] cursor-col-resize after:absolute after:inset-y-2 after:left-[2px] after:w-[2px] after:rounded-full hover:after:bg-fg/25 hover:after:delay-200 focus-visible:shadow-none focus-visible:after:bg-fg", dragging && "after:bg-fg/60!")}
    />
  );
}

function Crumbs({ path, onFolder }: { path: string; onFolder: (dir: string) => void }) {
  const parts = path.split("/");
  return (
    <nav aria-label="Path" className="flex h-7 shrink-0 items-center overflow-hidden px-3 text-xs whitespace-nowrap text-faint max-md:hidden">
      {parts.map((p, i) => {
        const last = i === parts.length - 1;
        return (
          <span key={i} className={cx("flex items-center", last ? "shrink-0" : "min-w-0")}>
            {i ? <IconChevron size={11} className="mx-0.5 shrink-0 text-ghost" /> : null}
            {last ? (
              <span className="px-1 font-medium text-muted">{p}</span>
            ) : (
              <button type="button" className="truncate rounded-md px-1 py-0.5 hover:bg-fg/[0.045] hover:text-fg focus-visible:shadow-[0_0_0_1px_var(--color-fg)]" onClick={() => onFolder(parts.slice(0, i + 1).join("/"))}>
                {p}
              </button>
            )}
          </span>
        );
      })}
    </nav>
  );
}

const HINTS: [string, string][] = [
  ["Go to file", "Mod+P"],
  ["Show changes", "Ctrl+Shift+G"],
  ["Show or hide the side bar", "Mod+B"],
];

function Welcome({ tip }: { tip?: CodeTree }) {
  if (!tip) return null;
  if (!tip.entries.length) return <EmptyState className="p-6" title="No files yet" description="Make one with “New file” in the explorer, or let a chat start." />;
  return (
    <div className="flex flex-1 items-center justify-center p-8 select-none">
      <dl className="grid grid-cols-[auto_auto] items-center gap-x-5 gap-y-2.5 text-sm text-faint">
        {HINTS.map(([what, k]) => (
          <div key={what} className="contents">
            <dt className="text-right">{what}</dt>
            <dd>
              <Kbd>{keys(k)}</Kbd>
            </dd>
          </div>
        ))}
      </dl>
    </div>
  );
}

// --- phones ------------------------------------------------------------------------------------------

function PhoneTop({ place, onQuick }: { place: Place; onQuick: () => void }) {
  return (
    <div className="flex h-12 shrink-0 items-center gap-1 border-b border-line-soft px-2">
      <VersionPicker {...place} className="min-w-0 shrink!" />
      <IconButton label="Go to file" tooltip={false} className="ml-auto" onClick={onQuick}>
        <IconSearch size={17} />
      </IconButton>
    </div>
  );
}

function PhoneFile({
  ws,
  doc,
  typing,
  readOnly,
  onTyping,
  onDone,
  onBack,
  commands,
  tools,
}: {
  ws: Workspace;
  doc: Doc;
  typing: boolean;
  readOnly: boolean;
  onTyping: () => void;
  onDone: () => void;
  onBack: () => void;
  commands: React.RefObject<((c: EditorCommand) => void) | null>;
  tools: ReactNode;
}) {
  const path = docPath(doc);
  const editing = useEditingState(ws);
  const session = useStore(ws.store, (s) => s.session);
  const saving = useStore(ws.store, (s) => s.saving);
  const dirty = useStore(ws.store, (s) => !!path && isDirty(s.buffers[path]));
  const { name, hint } = tabTitle({ id: "", doc, preview: false, used: 0 });
  const local = doc.kind === "diff" || (doc.kind === "file" && doc.ref === "local");
  // Keeps the keyboard open while its keys are used.
  const key = (label: string, c: EditorCommand, text: string) => (
    <button type="button" aria-label={label} onPointerDown={(e) => e.preventDefault()} onClick={() => commands.current?.(c)} className="flex h-10 min-w-10 items-center justify-center rounded-lg px-2 text-sm text-muted active:bg-fg/[0.08]">
      {text}
    </button>
  );
  return (
    <div className="shrink-0 border-b border-line-soft">
      <div className="flex h-12 items-center gap-1 pr-2 pl-1">
        <IconButton label="Back to the list" tooltip={false} onClick={onBack}>
          <IconBack size={17} />
        </IconButton>
        <div className="min-w-0 flex-1">
          <p className="truncate text-sm font-medium text-fg">{name}</p>
          <p className={cx("truncate text-xs", editing?.tone === "err" ? "text-err" : editing?.tone === "warn" ? "text-warn" : "text-faint")}>
            {editing ? (editing.tone ? editing.text : saving ? "Saving…" : dirty ? "Not saved yet" : session?.node_name ? `Saved. Editing on ${session.node_name}` : "Saved. Chats on this branch wait") : hint || (path ? dirName(path) : "")}
          </p>
        </div>
        {typing || editing?.holding ? (
          <Button size="sm" variant="primary" onClick={onDone}>
            Done
          </Button>
        ) : local && doc.kind === "file" && !readOnly ? (
          <Button size="sm" onClick={onTyping}>
            Edit
          </Button>
        ) : doc.kind === "diff" ? (
          tools
        ) : null}
      </div>
      {typing ? (
        <div className="flex h-11 items-center gap-0.5 border-t border-line-soft px-1">
          {key("Undo", "undo", "Undo")}
          {key("Redo", "redo", "Redo")}
          {key("Indent", "indent", "Indent")}
          {key("Outdent", "outdent", "Outdent")}
          <span className="flex-1" />
          {key("Find in this file", "find", "Find")}
        </div>
      ) : null}
    </div>
  );
}
