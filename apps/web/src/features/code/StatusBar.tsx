// The line at the bottom: the version on the left, the file on the right, and in between whether
// you hold the branch. It says so in words; nothing here blinks.
import { useState } from "react";
import { createStore } from "../../store/store";
import type { LspSession } from "./lsp/session";
import type { CodeTree, LspServer, Project } from "../../bindings";
import { api, errorMessage } from "../../api/client";
import { relativeTime } from "../../lib/format";
import { notify } from "../../store/app";
import { toneClass, useBranchSync } from "../../components/SyncNote";
import { useStore } from "../../store/store";
import { cx } from "../../components/ui";
import { Picker } from "../../components/Popover";
import { IconArrowDown, IconArrowUp } from "../../components/icons";
import { activeTab, dirtyPaths, isDirty } from "./buffers";
import { keys } from "./keys";
import { effectiveWrap, setLayout, useCodeLayout } from "./layout";
import { hasBundledChecks } from "./lsp/bundled";
import { lspFile } from "./lsp/servers";
import type { SessionState } from "./lsp/session";
import { problemsText } from "./lsp/kinds";
import { describeServer } from "./lsp/status";
import { plural, sentence } from "./parts";
import type { Workspace } from "./workspace";

const ITEM = "flex h-6 shrink-0 items-center gap-1 rounded-md px-2 whitespace-nowrap";
const BUTTON = cx(ITEM, "hover:bg-fg/[0.055] hover:text-fg focus-visible:shadow-[inset_0_0_0_1px_var(--color-fg)] disabled:opacity-60");

export type Place = {
  project: Project;
  branch: string;
  branches: string[];
  version: "local" | "origin";
  tip?: CodeTree;
  onBranch: (b: string) => void;
  onVersion: (v: "local" | "origin") => void;
  onSynced: () => void;
};

/** Local or origin. Which branch is not here: that is `PageBranch`, in the top bar. */
export function VersionPicker({ project, version, tip, onVersion, className }: Place & { className?: string }) {
  const noOrigin = !project.origin_url ? "This project has no origin" : tip && !tip.has_origin ? "This branch hasn't been pushed yet" : undefined;
  return (
    <Picker
      label="Version"
      value={version}
      options={[
        { value: "local", label: "Local", hint: "What the agents have, with work that isn't committed" },
        { value: "origin", label: "Origin", hint: noOrigin ?? `What is on ${project.origin_url}`, disabled: !!noOrigin && version !== "origin" },
      ]}
      onChange={onVersion}
      className={className}
    />
  );
}

/** Ask the node (or origin) for the latest, and how old what is shown is. */
export function useSync({ project, branch, version, tip, onSynced }: Place) {
  const [busy, setBusy] = useState(false);
  const { view, summary } = useBranchSync(project.id, branch);
  const local = version === "local";
  const work = tip?.uncommitted;
  const sync = async () => {
    setBusy(true);
    try {
      await (local ? api.refreshCode(project.id, branch) : api.syncProject(project.id));
    } catch (e) {
      notify("error", `${local ? "Sync" : "Fetch"}: ${errorMessage(e)}`);
    }
    setBusy(false);
    onSynced();
  };
  const text = local && view && (summary.text || busy)
    ? // What the node says, live while it sends.
      summary.running || !busy
      ? summary.text
      : "Syncing…"
    : busy
      ? local
        ? "Syncing…"
        : "Fetching…"
      : !local
      ? "As of the last fetch"
      : work
        ? work.node_name
          ? `Synced from ${work.node_name} ${relativeTime(work.synced_at)}${work.node_online ? "" : ", now offline"}`
          : `On the Hub, changed ${relativeTime(work.synced_at)}`
        : "Everything committed";
  const tone = local && view ? toneClass(summary.tone) : "text-faint";
  return { busy, sync, text, tone, label: local ? "Sync now: bring this branch's work from the node to the Hub" : `Fetch from ${project.origin_url}` };
}

export type EditingState = { text: string; tone?: "warn" | "err"; holding: boolean; dirty: boolean; node?: string };

/** Where the user's edits are, in one sentence. */
export function useEditingState(ws: Workspace): EditingState | null {
  const phase = useStore(ws.store, (s) => s.phase);
  const session = useStore(ws.store, (s) => s.session);
  const saving = useStore(ws.store, (s) => s.saving);
  const saveError = useStore(ws.store, (s) => s.saveError);
  const dirty = useStore(ws.store, (s) => dirtyPaths(s.buffers).length);
  const holding = phase === "on";
  if (saveError && dirty) return { text: `Not saved: ${ws.tooBig ? `${sentence(saveError)} Too large to keep over a reload` : saveError.replace(/\.$/, "")}`, tone: "err", holding, dirty: true };
  if (phase === "refused" && dirty) return { text: `${plural(dirty, "file")} not saved, the branch is in use`, tone: "warn", holding, dirty: true };
  if (phase === "opening") return { text: "Starting to edit…", holding, dirty: dirty > 0 };
  if (holding) {
    const node = session?.node_name ?? undefined;
    return { text: node ? `Editing on ${node}` : "Editing. Chats on this branch wait", holding, dirty: dirty > 0 || saving, node };
  }
  return dirty ? { text: `${plural(dirty, "file")} not saved`, tone: "warn", holding, dirty: true } : null;
}

const NO_SESSION = createStore<SessionState>({ phase: "off", epoch: 0 });
const NO_SESSIONS = createStore<ReadonlyMap<LspServer, LspSession>>(new Map());

/** Which language server serves the shown file, and how far it is. `null`: none is known for it. */
function useLanguageServer(ws: Workspace, path: string | null) {
  const file = path ? lspFile(path) : null;
  const all = useStore(ws.lsp?.sessions ?? NO_SESSIONS, (s) => s);
  const session = file ? all.get(file.server) : undefined;
  const state = useStore(session?.state ?? NO_SESSION, (s) => s);
  if (!file || !path || !session) return null;
  return { ...describeServer(file.server, state, hasBundledChecks(path)), retry: describeServer(file.server, state, false).retry ? () => session.retry() : undefined };
}

export function StatusBar({ ws, onDone, onLine, onProblems, ...place }: Place & { ws: Workspace; onDone: () => void; onLine: () => void; onProblems: () => void }) {
  const { tip } = place;
  const tab = useStore(ws.store, activeTab);
  const { cursor, indent, language } = useStore(ws.status, (s) => s);
  const { wrap } = useCodeLayout();
  const saving = useStore(ws.store, (s) => s.saving);
  const sync = useSync(place);
  const editing = useEditingState(ws);
  const doc = tab?.doc;
  const path = doc && (doc.kind === "file" || doc.kind === "diff") ? doc.path : null;
  const wrapped = path ? effectiveWrap(wrap, path) : false;
  const unsaved = useStore(ws.store, (s) => !!path && isDirty(s.buffers[path]));
  const server = useLanguageServer(ws, doc?.kind === "file" && doc.ref === "local" ? doc.path : null);

  return (
    <footer aria-label="Status" className="flex h-8 shrink-0 items-center gap-0.5 border-t border-line-soft bg-pane px-2 text-xs text-muted max-md:hidden">
      <VersionPicker {...place} className="h-6! rounded-md! text-xs! hover:bg-fg/[0.055]!" />
      {tip?.has_origin && (tip.ahead || tip.behind) ? (
        <span className={cx(ITEM, "text-faint")} title={[tip.ahead && `${plural(tip.ahead, "commit")} not on origin`, tip.behind && `${plural(tip.behind, "commit")} behind origin`].filter(Boolean).join(", ")}>
          {tip.ahead ? (
            <>
              {tip.ahead}
              <IconArrowUp size={10} strokeWidth={2} />
            </>
          ) : null}
          {tip.behind ? (
            <>
              {tip.behind}
              <IconArrowDown size={10} strokeWidth={2} />
            </>
          ) : null}
        </span>
      ) : null}
      {place.version === "local" || place.project.origin_url ? (
        <button type="button" className={cx(BUTTON, "min-w-0 shrink!", sync.tone)} title={sync.label} disabled={sync.busy} onClick={() => void sync.sync()} data-testid="code-status">
          <span className="truncate">{sync.text}</span>
        </button>
      ) : null}

      <span className="min-w-2 flex-1" />

      {editing ? (
        <span role="status" className={cx(ITEM, "min-w-0 shrink! gap-2 pr-0", editing.tone === "err" ? "text-err" : editing.tone === "warn" ? "text-warn" : "text-fg")}>
          <span className="truncate" title={editing.text}>
            {editing.text}
          </span>
          {editing.holding ? (
            <button
              type="button"
              className={cx(BUTTON, "font-medium underline decoration-ghost underline-offset-2")}
              title={editing.node ? "Save and finish editing" : "Save and let chats have the branch"}
              onClick={onDone}
            >
              Done
            </button>
          ) : null}
        </span>
      ) : tip?.editing && !ws.own.has(tip.editing.id) ? (
        <span className={cx(ITEM, "text-fg")}>Being edited in another window</span>
      ) : null}
      {path && editing?.holding ? <span className={cx(ITEM, "w-16 justify-end text-faint")}>{saving ? "Saving…" : unsaved ? "Not saved" : "Saved"}</span> : null}

      {path && cursor ? (
        <>
          {problemsText(cursor.errors, cursor.warnings) ? (
            <button
              type="button"
              className={cx(BUTTON, "tabular-nums", cursor.errors ? "text-err" : "text-warn")}
              title={`Problems in this file (${keys("Mod+Shift+M")}); ${keys("F8")} goes to the next`}
              onClick={onProblems}
              data-testid="problems"
            >
              {problemsText(cursor.errors, cursor.warnings)}
            </button>
          ) : null}
          <button type="button" className={cx(BUTTON, "tabular-nums")} title={`Go to line (${keys("Ctrl+G")})`} onClick={onLine}>
            Ln {cursor.line}, Col {cursor.col}
            {cursor.cursors > 1 ? `, ${cursor.cursors} cursors` : cursor.selected ? `, ${cursor.selected} selected` : ""}
          </button>
          {indent ? <span className={cx(ITEM, "max-lg:hidden")}>{indent.tabs ? `Tabs: ${indent.size}` : `Spaces: ${indent.size}`}</span> : null}
          <button
            type="button"
            className={cx(BUTTON, "max-lg:hidden")}
            title={`Toggle word wrap (${keys("Alt+Z")})`}
            onClick={() => setLayout({ wrap: !wrapped })}
            data-testid="word-wrap"
          >
            {wrapped ? "Wrap" : "No wrap"}
          </button>
          <span className={ITEM}>{language}</span>
          {server ? (
            server.retry ? (
              <button type="button" className={cx(BUTTON, server.tone === "err" && "text-err", "max-lg:hidden")} title={server.title} onClick={server.retry} data-testid="lsp-status">
                {server.text}
              </button>
            ) : (
              <span className={cx(ITEM, "max-lg:hidden")} title={server.title} data-testid="lsp-status">
                {server.text}
              </span>
            )
          ) : null}
        </>
      ) : null}
    </footer>
  );
}
