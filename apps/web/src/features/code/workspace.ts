// Everything the Code page remembers about one branch, and the editing session behind it.
//
// Looking locks nothing. The first change asks the Hub to hold the branch (`openEdit`), as a chat
// would; text typed before the answer, or after a refusal, stays here and in localStorage until it
// can be saved. Files save themselves a moment after the last key. The branch is let go once all is
// saved and nothing was typed for a while, when the page is left, or with "Done".
import type { CodeFile, EditSession, FileEdit, SaveFilesResponse } from "../../bindings";
import { api, errorMessage, HubError } from "../../api/client";
import { createStore, type Store } from "../../store/store";
import {
  activeTab,
  closeTabs,
  dirtyPaths,
  docPath,
  isDirty,
  isDoc,
  keepTab,
  loaded,
  openDoc,
  renameBuffers,
  renameTabs,
  settle,
  writes,
  wrote,
  type Buffers,
  type Doc,
  type Ref,
  type Tabs,
} from "./buffers";
import type { Cursor } from "./editor/setup";
import type { Indent } from "./editor/indent";
import { ancestors, isUnder, moved } from "./tree";
import { LspSessions } from "./lsp/sessions";

export const SAVE_AFTER = 1000;
export const ALIVE_EVERY = 20_000;
export const IDLE_AFTER = 30_000;
const RETRY_AFTER = 5000;
export const ASK_AGAIN = 15_000;
const PERSIST_AFTER = 400;
/** localStorage holds about 5 MB for the whole app. */
const MAX_DRAFT = 400_000;
const MAX_DRAFTS = 1_500_000;

/** `off`: the branch is free. `refused`: there is unsaved work, but a chat has the branch. */
export type Phase = "off" | "opening" | "on" | "refused";

export type State = Tabs & {
  buffers: Buffers;
  /** Whose files the explorer lists. */
  browse: Ref;
  expanded: ReadonlySet<string>;
  /** Folders made here that have no file yet. Git doesn't know empty ones. */
  folders: string[];
  /** Opened files, newest first. */
  recent: string[];
  /** The commit message being written. */
  message: string;
  phase: Phase;
  session: EditSession | null;
  /** Why the Hub didn't let go of the branch. */
  refusal: string | null;
  saving: boolean;
  saveError: string | null;
  /** Go to this place once the file is shown. */
  reveal: { path: string; line: number; from?: number; to?: number; n: number } | null;
  /** Goes up when the editor should get the keyboard. */
  focus: number;
  /** Phones show one at a time. */
  screen: "side" | "editor";
};

/** The Hub, as far as editing needs it (tests bring their own). */
export type EditApi = {
  open(): Promise<EditSession>;
  save(session: string, edits: FileEdit[]): Promise<SaveFilesResponse>;
  close(session: string): Promise<void>;
  /** `null`: there is no such file. */
  read(path: string): Promise<CodeFile | null>;
};

const hubApi = (projectId: string, branch: string): EditApi => ({
  open: () => api.openEdit(projectId, branch),
  save: (session, edits) => api.saveFiles(projectId, session, edits),
  close: (session) => api.closeEdit(projectId, session),
  read: (path) =>
    api.codeFile(projectId, { branch, version: "local" }, path).catch((e: unknown) => {
      if (e instanceof HubError && e.status === 404) return null;
      throw e;
    }),
});

type Draft = { base: string | null; text: string; eol: "\n" | "\r\n" };
type Saved = { at: number; tabs: Doc[]; kept: string[]; active: string | null; expanded: string[]; folders: string[]; recent: string[]; message: string; drafts: Record<string, Draft> };

const KEY = "turnout.code.v1:";
/** Branches come and go; only the last ones looked at are remembered. */
const MAX_BRANCHES = 20;

function readSaved(key: string): Saved | null {
  try {
    return JSON.parse(localStorage.getItem(key) ?? "null") as Saved | null;
  } catch {
    return null;
  }
}

function forgetOld() {
  const all = Object.keys(localStorage)
    .filter((k) => k.startsWith(KEY))
    .map((k) => ({ k, s: readSaved(k) }))
    .filter(({ s }) => !s || !Object.keys(s.drafts).length)
    .sort((a, b) => (b.s?.at ?? 0) - (a.s?.at ?? 0));
  for (const { k } of all.slice(MAX_BRANCHES)) localStorage.removeItem(k);
}

const gone = (e: unknown) => e instanceof HubError && (e.status === 404 || e.status === 410 || e.status === 409);

export class Workspace {
  readonly store: Store<State>;
  /** Cursor, scroll position and undo history per tab; belongs to the editor. */
  readonly views = new Map<string, unknown>();
  /** Where the cursor is, apart from the rest because it changes with every key. */
  readonly status = createStore<{ cursor: Cursor | null; indent: Indent | null; language: string }>({ cursor: null, indent: null, language: "" });
  /** Drafts too big to survive a reload. */
  tooBig = false;
  /** Editing sessions of this page, also those that ended. */
  readonly own = new Set<string>();
  /** The language servers of this branch, once the page can tell how to show a file (`workspaceFor`). */
  lsp: LspSessions | null = null;
  /** Files changed on the Hub through this page. */
  onSaved: (edits: FileEdit[]) => void = () => {};

  private opening: Promise<EditSession | null> | null = null;
  private flushing: Promise<boolean> | null = null;
  private timers: { save?: Timer; alive?: Timer; idle?: Timer; persist?: Timer } = {};
  private lastActivity = 0;
  /** Content this session replaced: the Hub's list can lag a moment behind a save. */
  private replaced = new Map<string, Set<string | null>>();
  private visitors = 0;

  constructor(
    private key: string,
    private hub: EditApi,
  ) {
    const s = readSaved(key);
    const tabs = (s?.tabs ?? []).filter(isDoc).reduce<Tabs>((t, d) => openDoc(t, d, true), { tabs: [], active: null });
    const kept = new Set(s?.kept);
    const buffers: Buffers = {};
    for (const [path, d] of Object.entries(s?.drafts ?? {})) buffers[path] = { ...d, saved: null };
    this.store = createStore<State>({
      tabs: tabs.tabs.map((t) => ({ ...t, preview: !kept.has(t.id) })),
      active: tabs.tabs.some((t) => t.id === s?.active) ? s!.active : tabs.active,
      buffers,
      browse: "local",
      expanded: new Set(s?.expanded),
      folders: s?.folders ?? [],
      recent: s?.recent ?? [],
      message: s?.message ?? "",
      phase: "off",
      session: null,
      refusal: null,
      saving: false,
      saveError: null,
      reveal: null,
      focus: 0,
      screen: "side",
    });
  }

  get state() {
    return this.store.get();
  }
  update(f: (s: State) => State) {
    this.store.set(f);
    clearTimeout(this.timers.persist);
    this.timers.persist = setTimeout(this.persist, PERSIST_AFTER);
  }
  set(patch: Partial<State>) {
    this.update((s) => ({ ...s, ...patch }));
  }

  // --- tabs ---------------------------------------------------------------------------------

  open(doc: Doc, { keep = false, focus = false, at }: { keep?: boolean; focus?: boolean; at?: { line: number; from?: number; to?: number } } = {}) {
    const path = docPath(doc);
    this.update((s) => ({
      ...s,
      ...openDoc(s, doc, keep),
      screen: "editor",
      recent: path ? [path, ...s.recent.filter((p) => p !== path)].slice(0, 50) : s.recent,
      expanded: path && doc.kind === "file" && ancestors(path).some((a) => !s.expanded.has(a)) ? new Set([...s.expanded, ...ancestors(path)]) : s.expanded,
      reveal: at && path ? { path, ...at, n: (s.reveal?.n ?? 0) + 1 } : s.reveal,
      focus: s.focus + (focus ? 1 : 0),
    }));
    this.dropUnused();
  }

  /** Text that can't be saved would be lost with the tab: the caller asks first. */
  losesWork(id: string): boolean {
    const { tabs, buffers, phase } = this.state;
    const doc = tabs.find((t) => t.id === id)?.doc;
    const path = docPath(doc);
    if (!path || !isLocal(doc!) || !isDirty(buffers[path])) return false;
    if (tabs.some((t) => t.id !== id && docPath(t.doc) === path && isLocal(t.doc))) return false;
    return phase === "refused" || !!buffers[path].theirs;
  }

  close(id: string, discard = false) {
    const path = docPath(this.state.tabs.find((t) => t.id === id)?.doc);
    if (path && discard) this.discard(path);
    this.update((s) => {
      const next = closeTabs(s, (t) => t.id === id);
      return { ...s, ...next, screen: next.active ? s.screen : "side" };
    });
    this.views.delete(id);
    if (dirtyPaths(this.state.buffers).length) void this.flush();
    this.dropUnused();
  }

  /** Text nobody looks at any more is read again when it is opened. */
  private dropUnused() {
    const { tabs, buffers } = this.state;
    const open = new Set(tabs.map((t) => docPath(t.doc)));
    const unused = Object.keys(buffers).filter((p) => !open.has(p) && !isDirty(buffers[p]));
    if (!unused.length) return;
    this.store.set((s) => ({ ...s, buffers: Object.fromEntries(Object.entries(s.buffers).filter(([p]) => !unused.includes(p))) }));
  }

  // --- text ---------------------------------------------------------------------------------

  /** Read the file again, e.g. because an agent may have changed it. */
  async load(path: string): Promise<CodeFile | null> {
    const before = this.state.buffers[path];
    const file = await this.hub.read(path);
    // Typed or saved meanwhile: this answer may be older than that.
    if (this.state.buffers[path] === before) this.take(path, file);
    return file;
  }

  private take(path: string, file: CodeFile | null) {
    if (file && typeof file.text !== "string") return;
    if (this.replaced.get(path)?.has(file?.hash ?? null)) return;
    this.update((s) => {
      const b = loaded(s.buffers[path], file);
      if (b === s.buffers[path]) return s;
      const { [path]: _, ...rest } = s.buffers;
      return { ...s, buffers: b ? { ...rest, [path]: b } : rest };
    });
  }

  edit(path: string, text: string) {
    const b = this.state.buffers[path];
    if (!b || b.text === text) return;
    this.update((s) => {
      const tabs = s.tabs.filter((t) => t.preview && docPath(t.doc) === path).reduce<Tabs>((t, x) => keepTab(t, x.id), s);
      return { ...s, ...tabs, buffers: { ...s.buffers, [path]: { ...b, text } } };
    });
    this.lastActivity = Date.now();
    if (isDirty(this.state.buffers[path])) {
      if (this.state.phase === "off") void this.hold();
      this.saveSoon();
    }
    this.armIdle();
  }

  discard(path: string) {
    const unread = this.state.buffers[path]?.saved === null;
    this.update((s) => {
      const { [path]: b, ...rest } = s.buffers;
      if (!b) return s;
      return { ...s, buffers: b.saved === null ? rest : { ...rest, [path]: { ...b, text: b.saved, theirs: undefined } } };
    });
    if (unread) void this.load(path).catch(() => {});
  }

  async settle(path: string, keep: "mine" | "theirs") {
    const b = this.state.buffers[path];
    if (!b?.theirs) return;
    if (keep === "theirs" && b.theirs.text === null) {
      this.update((s) => {
        const { [path]: _, ...buffers } = s.buffers;
        return { ...s, ...closeTabs(s, (t) => docPath(t.doc) === path), buffers };
      });
      return;
    }
    this.update((s) => ({ ...s, buffers: { ...s.buffers, [path]: settle(b, keep) } }));
    if (keep === "mine") await this.flush();
  }

  // --- holding the branch -----------------------------------------------------------------------

  private hold(): Promise<EditSession | null> {
    const { session } = this.state;
    if (session) return Promise.resolve(session);
    return (this.opening ??= (async () => {
      this.store.set((s) => ({ ...s, phase: s.phase === "refused" ? s.phase : "opening" }));
      try {
        const session = await this.hub.open();
        this.own.add(session.id);
        this.store.set((s) => ({ ...s, phase: "on", session, refusal: null, saveError: null }));
        this.lastActivity = Date.now();
        clearInterval(this.timers.alive);
        this.timers.alive = setInterval(() => void this.stayAlive(), ALIVE_EVERY);
        this.armIdle();
        return session;
      } catch (e) {
        const busy = e instanceof HubError && e.status === 409;
        this.store.set((s) => ({ ...s, phase: busy ? "refused" : "off", session: null, refusal: busy ? errorMessage(e) : null, saveError: busy ? null : errorMessage(e) }));
        // Usually the page hears when the chat is done (`freed`); this is for when it doesn't.
        if (busy && this.visitors) this.saveSoon(ASK_AGAIN);
        return null;
      } finally {
        this.opening = null;
      }
    })());
  }

  private async stayAlive() {
    const { session } = this.state;
    if (!session || this.flushing) return;
    try {
      await this.hub.save(session.id, []);
    } catch (e) {
      if (gone(e)) this.lost(session.id);
    }
  }

  /** The Hub ended the session (it restarted, or this computer slept). */
  private lost(id: string) {
    if (this.state.session?.id !== id) return;
    this.letGo();
    if (writes(this.state.buffers).length) this.saveSoon();
  }

  private letGo() {
    clearInterval(this.timers.alive);
    clearTimeout(this.timers.idle);
    this.replaced.clear();
    this.store.set((s) => ({ ...s, phase: "off", session: null }));
  }

  private armIdle() {
    if (!this.state.session) return;
    clearTimeout(this.timers.idle);
    this.timers.idle = setTimeout(
      () => {
        if (Date.now() - this.lastActivity < IDLE_AFTER - 50 || this.flushing || writes(this.state.buffers).length) this.armIdle();
        else void this.release();
      },
      Math.max(1000, IDLE_AFTER - (Date.now() - this.lastActivity)),
    );
  }

  private async release() {
    const { session } = this.state;
    if (!session) return;
    this.letGo();
    await this.hub.close(session.id).catch(() => {});
  }

  /** Save what is unsaved and let chats have the branch. */
  async done(): Promise<boolean> {
    const ok = await this.flush();
    if (ok) await this.release();
    return ok;
  }

  /** The branch is free again. */
  freed() {
    if (this.state.phase !== "refused") return;
    this.store.set((s) => ({ ...s, phase: "off", refusal: null }));
    if (writes(this.state.buffers).length) void this.flush();
  }

  // --- saving -------------------------------------------------------------------------------------

  private saveSoon(after = SAVE_AFTER) {
    clearTimeout(this.timers.save);
    this.timers.save = setTimeout(() => void this.flush(false), after);
  }

  /** Save all files that can be saved. `all`: also what is typed meanwhile. True if nothing is left. */
  async flush(all = true): Promise<boolean> {
    clearTimeout(this.timers.save);
    if (this.flushing) await this.flushing;
    const run = this.write(all ? 5 : 1);
    this.flushing = run;
    try {
      return await run;
    } finally {
      if (this.flushing === run) this.flushing = null;
      this.store.set((s) => (s.saving ? { ...s, saving: false } : s));
      if (writes(this.state.buffers).length && this.state.phase !== "refused") this.saveSoon(this.state.saveError ? RETRY_AFTER : SAVE_AFTER);
    }
  }

  private async write(rounds: number): Promise<boolean> {
    let retries = 3;
    const failed = (saveError: string) => {
      this.store.set((s) => ({ ...s, saveError }));
      return false;
    };
    while (rounds > 0) {
      const edits = writes(this.state.buffers);
      if (!edits.length) break;
      const session = await this.hold();
      if (!session) return false;
      this.store.set((s) => ({ ...s, saving: true }));
      try {
        const res = await this.hub.save(session.id, edits);
        if (res.stale.length) {
          if (!retries--) return failed(`${res.stale[0]} keeps changing`);
          await Promise.all(res.stale.map(async (p) => this.theirs(p, await this.hub.read(p))));
          continue;
        }
        this.noteReplaced(edits);
        this.update((s) => ({ ...s, buffers: wrote(s.buffers, edits, res.saved), saveError: null }));
        this.onSaved(edits);
        rounds--;
      } catch (e) {
        if (!gone(e) || !retries--) return failed(errorMessage(e));
        this.letGo();
      }
    }
    return !dirtyPaths(this.state.buffers).length;
  }

  private noteReplaced(edits: FileEdit[]) {
    for (const e of edits) {
      if (e.op !== "write") continue;
      const set = this.replaced.get(e.path) ?? new Set();
      this.replaced.set(e.path, set.add(e.base ?? null));
    }
  }

  private theirs(path: string, file: CodeFile | null) {
    this.replaced.delete(path);
    this.update((s) => {
      const b = s.buffers[path];
      if (!b) return s;
      // Not text any more, so there is nothing to compare: as if it were gone.
      const usable = file && typeof file.text === "string" ? file : null;
      return { ...s, buffers: { ...s.buffers, [path]: loaded(b, usable) ?? b } };
    });
  }

  /** Create, delete or rename right away. Throws what to tell the user. */
  async run(edits: FileEdit[]): Promise<void> {
    if (dirtyPaths(this.state.buffers).length) await this.flush();
    for (let i = 0; ; i++) {
      const session = await this.hold();
      if (!session) {
        const why = this.state.refusal ?? this.state.saveError ?? "The branch can't be edited now";
        if (!dirtyPaths(this.state.buffers).length) this.store.set((s) => ({ ...s, phase: "off", refusal: null, saveError: null }));
        throw new Error(why);
      }
      try {
        const res = await this.hub.save(session.id, edits);
        if (res.stale.length) throw new Error(`${res.stale.join(", ")} changed in the meantime. Try again.`);
        break;
      } catch (e) {
        if (!gone(e) || i) throw e instanceof HubError ? new Error(errorMessage(e)) : e;
        this.letGo();
      }
    }
    this.lastActivity = Date.now();
    this.armIdle();
    for (const e of edits) {
      if (e.op === "delete") {
        this.update((s) => ({
          ...s,
          ...closeTabs(s, (t) => t.doc.kind === "file" && t.doc.ref === "local" && isUnder(t.doc.path, e.path)),
          buffers: Object.fromEntries(Object.entries(s.buffers).filter(([p]) => !isUnder(p, e.path))),
          folders: s.folders.filter((f) => !isUnder(f, e.path)),
        }));
      } else if (e.op === "rename") {
        this.update((s) => ({
          ...s,
          ...renameTabs(s, e.from, e.to),
          buffers: renameBuffers(s.buffers, e.from, e.to),
          expanded: new Set([...s.expanded].map((p) => moved(p, e.from, e.to))),
          folders: s.folders.map((p) => moved(p, e.from, e.to)),
          recent: s.recent.map((p) => moved(p, e.from, e.to)),
        }));
      } else {
        this.noteReplaced([e]);
        this.update((s) => ({ ...s, folders: s.folders.filter((f) => !isUnder(e.path, f)) }));
      }
    }
    this.onSaved(edits);
  }

  // --- coming, going, storage --------------------------------------------------------------------

  enter() {
    this.visitors++;
    this.lsp?.resume();
    window.addEventListener("pagehide", this.persist);
    document.addEventListener("visibilitychange", this.hidden);
    if (writes(this.state.buffers).length) this.saveSoon(0);
  }

  leave() {
    this.visitors--;
    window.removeEventListener("pagehide", this.persist);
    document.removeEventListener("visibilitychange", this.hidden);
    this.persist();
    // Back at once (React mounts twice in development): the branch is still held.
    setTimeout(() => {
      if (!this.visitors) {
        this.lsp?.suspend();
        void this.flush().then(() => (this.visitors ? undefined : this.release()));
      }
    }, 0);
  }

  private hidden = () => {
    if (document.visibilityState !== "hidden") return;
    this.persist();
    if (writes(this.state.buffers).length) void this.flush();
  };

  persist = () => {
    clearTimeout(this.timers.persist);
    const s = this.state;
    const drafts: Saved["drafts"] = {};
    let room = MAX_DRAFTS;
    this.tooBig = false;
    for (const p of dirtyPaths(s.buffers)) {
      const { base, text, eol } = s.buffers[p];
      if (text.length > MAX_DRAFT || text.length > room) this.tooBig = true;
      else {
        drafts[p] = { base, text, eol };
        room -= text.length;
      }
    }
    const saved: Saved = {
      at: Date.now(),
      tabs: s.tabs.map((t) => t.doc),
      kept: s.tabs.filter((t) => !t.preview).map((t) => t.id),
      active: s.active,
      expanded: [...s.expanded].slice(0, 500),
      folders: s.folders,
      recent: s.recent,
      message: s.message,
      drafts,
    };
    try {
      localStorage.setItem(this.key, JSON.stringify(saved));
      forgetOld();
    } catch {
      this.tooBig ||= Object.keys(drafts).length > 0;
    }
  };

  /** Forget everything, unsaved text too. */
  dispose() {
    this.store.set((s) => ({ ...s, buffers: {} }));
    for (const t of Object.values(this.timers)) clearTimeout(t);
    clearInterval(this.timers.alive);
  }
}

type Timer = ReturnType<typeof setTimeout>;

/** Shows the text being edited. */
const isLocal = (d: Doc) => d.kind === "diff" || (d.kind === "file" && d.ref === "local");

export const activeDoc = (s: State): Doc | undefined => activeTab(s)?.doc;

/** Kept while the app is open, so that coming back finds the same tabs, undo history included. */
const all = new Map<string, Workspace>();

export function workspaceFor(projectId: string, branch: string): Workspace {
  const key = `${KEY}${projectId}:${branch}`;
  let w = all.get(key);
  if (!w) {
    const ws = (w = new Workspace(key, hubApi(projectId, branch)));
    all.set(key, w);
    ws.lsp = new LspSessions(projectId, branch, (path, at) => ws.open({ kind: "file", ref: "local", path }, { focus: true, at }));
  }
  return w;
}

/** Test helper. */
export function resetWorkspaces() {
  all.forEach((w) => w.dispose());
  all.clear();
}
