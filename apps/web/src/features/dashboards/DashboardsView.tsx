// A project's Dashboards place (`#/projects/:id/dashboards?name=`): one dashboard, as big as the page. What it may do,
// whether chats hear of it and the rest are in the place row above it (on a phone the row under the top bar), so it has no
// bar of its own; only what the user should know or decide gets a line over it. docs/Dashboards.md is the contract.
import { useContext, useEffect, useRef, useState, type ReactNode } from "react";
import { createPortal } from "react-dom";
import type { Dashboard, DashboardMode, ProjectId, UpdateDashboardRequest } from "../../bindings";
import { api, errorMessage } from "../../api/client";
import { NEEDS_HUB, useHubLink } from "../../api/hub";
import { PageHeader } from "../../components/Layout";
import { PaneSlot } from "../../components/PageBranch";
import { Picker } from "../../components/Popover";
import { EndMark } from "../../components/status";
import { Button, EmptyState, ErrorLine, Menu, Skeleton, type MenuItem } from "../../components/ui";
import { IconLock } from "../../components/icons";
import { relativeTime } from "../../lib/format";
import { href, navigate } from "../../lib/router";
import { notify } from "../../store/app";
import { useMemory } from "../../store/remembered";
import { Confirm } from "../artifacts/dialogs";
import { formatSize } from "../artifacts/files";
import { DashboardFrame } from "./DashboardFrame";
import { askAgent, JustChanged, loadDashboards, updateDashboard, useDashboards } from "./data";
import { LogDialog } from "./LogDialog";
import { TellChats } from "./TellChats";
import { asksFirst, changePrompt, fixPrompt, folderOf, modeLabel, MODES, NEW_PROMPT, shownDashboard, titleOf } from "./words";

export function DashboardsView({ projectId, dashboard: asked }: { projectId: ProjectId; dashboard?: string }) {
  const { list, error } = useDashboards(projectId);
  const last = useMemory(projectId).dashboard;
  const shown = list ? shownDashboard(list, asked, last) : null;

  return (
    <div className="flex h-full min-h-0 flex-col bg-bg">
      <PageHeader title="Dashboards" />
      {shown && list ? (
        <Shown key={shown.name} dashboard={shown} all={list} />
      ) : (
        <div className="px-4 py-6 desk:px-8 desk:pt-10">
          {list === null ? (
            error ? (
              <ErrorLine error={error} />
            ) : (
              <div aria-busy="true" aria-label="Loading">
                <Skeleton className="h-8 w-48" />
              </div>
            )
          ) : list.length ? (
            <Gone name={asked ?? ""} all={list} projectId={projectId} />
          ) : (
            <None projectId={projectId} />
          )}
        </div>
      )}
    </div>
  );
}

/** No dashboard yet: what one is, and a chat to make it. */
function None({ projectId }: { projectId: ProjectId }) {
  return (
    <EmptyState
      title="No dashboards yet"
      action={
        <Button variant="primary" onClick={() => askAgent(projectId, NEW_PROMPT)}>
          Ask an agent to make one
        </Button>
      }
    >
      <p>A dashboard is a small page an agent makes for this project, with its own place for data that chats can post to: test results as they come in, who works on what, what is left to do.</p>
      <p className="mt-2">This starts a new chat with the request written out. Change it to what you want to see before you send it.</p>
    </EmptyState>
  );
}

/** The address names one that isn't there (any more). */
function Gone({ name, all, projectId }: { name: string; all: Dashboard[]; projectId: ProjectId }) {
  return (
    <EmptyState title={`There is no dashboard ${name}`} action={<DashboardPicker all={all} shown={null} projectId={projectId} />}>
      Its folder {folderOf(name)} is not in the artifacts. If it was deleted, its data is kept for 30 days and is there again when the folder comes back.
    </EmptyState>
  );
}

function DashboardPicker({ all, shown, projectId }: { all: Dashboard[]; shown: Dashboard | null; projectId: ProjectId }) {
  return (
    <Picker
      label="Dashboard"
      value={shown?.name ?? ""}
      display={shown ? undefined : "Show another"}
      options={all.map((d) => ({ value: d.name, label: titleOf(d) }))}
      searchable={all.length > 8}
      onChange={(name) => navigate({ name: "dashboards", projectId, dashboard: name })}
      className="max-w-64! min-w-0 shrink! text-sm! font-medium text-fg!"
    />
  );
}

function Shown({ dashboard: d, all }: { dashboard: Dashboard; all: Dashboard[] }) {
  const offline = useHubLink().state === "offline";
  // The mode the user is asked about, and for what: the files as they were when the dialog opened.
  const [asking, setAsking] = useState<{ mode: DashboardMode; seen?: string | null } | null>(null);
  const [dialog, setDialog] = useState<"log" | "delete" | null>(null);
  const [telling, setTelling] = useState(false);
  const [busy, setBusy] = useState(false);
  const [reload, setReload] = useState(0);
  const tellAnchor = useRef<HTMLButtonElement>(null);
  // The oldest of the answers the page got from this device's copy.
  const [kept, setKept] = useState<number | null>(null);
  useEffect(() => {
    if (!offline) setKept(null);
  }, [offline]);

  const change = async (req: UpdateDashboardRequest) => {
    setBusy(true);
    try {
      await updateDashboard(d, req);
    } catch (e) {
      notify("error", errorMessage(e));
    } finally {
      setBusy(false);
    }
  };
  const choose = (mode: DashboardMode) => (asksFirst(d.mode, mode) ? setAsking({ mode, seen: d.mode_seen }) : void change({ mode, mode_seen: d.mode_seen }));
  const dropped = d.dropped_from;
  const action = (label: string, onClick: () => void, needsHub = true) => (
    <Button size="xs" disabled={needsHub && (offline || busy)} title={needsHub && offline ? NEEDS_HUB : undefined} onClick={onClick}>
      {label}
    </Button>
  );

  const menu: MenuItem[] = [
    { label: "Reload the page", onSelect: () => setReload((n) => n + 1), disabled: offline },
    { label: "Log", onSelect: () => setDialog("log") },
    { label: "Files", onSelect: () => navigate({ name: "artifacts", projectId: d.project_id, path: folderOf(d.name) }) },
    "separator",
    { label: "Change it in a chat", onSelect: () => askAgent(d.project_id, changePrompt(d)) },
    { label: "New dashboard", onSelect: () => askAgent(d.project_id, NEW_PROMPT) },
    "separator",
    {
      label: "Delete data",
      danger: true,
      disabled: offline,
      onSelect: () => {
        // Every call can change how much there is; the list only says so when asked.
        void loadDashboards(d.project_id);
        setDialog("delete");
      },
    },
  ];

  return (
    <>
      <InRow>
        {all.length > 1 ? <DashboardPicker all={all} shown={d} projectId={d.project_id} /> : <h2 className="min-w-0 truncate px-2 text-sm font-medium text-fg">{titleOf(d)}</h2>}
        {offline && kept ? <span className="min-w-0 truncate text-xs text-faint">Answers from {relativeTime(kept)}</span> : null}
        <span className="ml-auto" />
        <TellChats dashboard={d} anchor={tellAnchor} open={telling} onOpen={setTelling} />
        <Picker label="What it may do" value={d.mode} icon={<IconLock size={13} className="max-sm:hidden" />} options={MODES} onChange={choose} busy={busy} disabled={offline} />
        <Menu label="More about this dashboard" items={menu} />
      </InRow>

      <Notes>
        {d.problem ? (
          <Note tone="err" action={action("Ask an agent to fix it", () => askAgent(d.project_id, fixPrompt(d, d.problem!)), false)}>
            It can’t run: {d.problem}
          </Note>
        ) : null}
        {d.paused ? (
          <Note tone="warn" action={action("Continue", () => void change({ resume: true }))}>
            Paused: it used up what it may start and say to chats until you let it go on.
          </Note>
        ) : null}
        {dropped ? (
          <Note action={action(`Restore ${modeLabel(dropped)}`, () => choose(dropped))}>
            Its <FileLink dashboard={d} file="backend.js" />, or the branches, events or timers in its <FileLink dashboard={d} file="dashboard.toml" />, changed since you chose {modeLabel(dropped)}. It works as {modeLabel(d.mode)} until you restore it.
          </Note>
        ) : null}
        {d.sandbox_default ? (
          <Note action={action("Let it read the project", () => choose("read_project"))}>It was written in a sandbox, so it sees only its own data until you choose {modeLabel("read_project")}.</Note>
        ) : null}
        {d.tell_changed ? (
          <Note action={action("Look at it", () => setTelling(true), false)}>Chats are no longer told about it: what they would be told, or which chats, changed.</Note>
        ) : null}
        {d.last_error ? (
          <Note tone="err" action={action("Log", () => setDialog("log"), false)}>
            Its backend failed: {d.last_error}
          </Note>
        ) : null}
      </Notes>

      {d.has_page ? (
        <DashboardFrame dashboard={d} reload={reload} onKept={(t) => setKept((was) => Math.min(was ?? t, t))} />
      ) : (
        <EmptyState title="It has no page yet" className="px-4 py-6 desk:px-8">
          The page is {folderOf(d.name, "web/index.html")} in the artifacts. Once an agent has written it, it shows here by itself.
        </EmptyState>
      )}

      {asking ? (
        <Confirm
          title={`Let ${titleOf(d)} ${asking.mode === "everything" ? "do everything" : "start chats"}?`}
          action={asking.mode === "everything" ? "Allow everything" : "Allow starting chats"}
          onConfirm={() =>
            updateDashboard(d, { mode: asking.mode, mode_seen: asking.seen }).catch((e) => {
              // The dialog is about what isn't there any more, so it goes; after any other failure it stays.
              if (!(e instanceof JustChanged)) throw e;
              notify("error", e.message);
            })
          }
          onClose={() => setAsking(null)}
        >
          <div className="flex flex-col gap-2">
            <p>It can then start chats in this project and write to them without asking you. They have Auto access at most and count in your limits for agents.</p>
            {asking.mode === "everything" ? <p>It can also send requests to any public address, so whatever it sees of this project can leave the Hub.</p> : null}
            <p>
              This holds for its <FileLink dashboard={d} file="backend.js" /> and the branches, events and timers in its <FileLink dashboard={d} file="dashboard.toml" /> as they are now. When any of that changes, you are asked again.
            </p>
          </div>
        </Confirm>
      ) : null}
      {dialog === "log" ? <LogDialog dashboard={d} onClose={() => setDialog(null)} /> : null}
      {dialog === "delete" ? (
        <Confirm title={`Delete the data of ${titleOf(d)}?`} action="Delete data" danger onConfirm={() => api.deleteDashboardData(d.project_id, d.name)} onClose={() => setDialog(null)}>
          Everything chats and the page stored in it{d.data_bytes ? ` (${formatSize(d.data_bytes)})` : ""} is gone for good. Its files stay.
        </Confirm>
      ) : null}
    </>
  );
}

function FileLink({ dashboard: d, file }: { dashboard: Dashboard; file: string }) {
  return (
    <a href={href({ name: "artifacts", projectId: d.project_id, path: folderOf(d.name, file) })} className="text-fg underline underline-offset-2">
      {file}
    </a>
  );
}

/** The dashboard's controls, in the place row (on a phone the row under the top bar). */
function InRow({ children }: { children: ReactNode }) {
  const slot = useContext(PaneSlot);
  const row = <div className="flex w-full min-w-0 items-center sm:gap-1">{children}</div>;
  return slot ? createPortal(row, slot) : row;
}

/** Lines over the page: nothing at all when there is nothing to say. */
function Notes({ children }: { children: ReactNode }) {
  return <div className="max-h-[40%] shrink-0 divide-y divide-line overflow-y-auto border-b border-line empty:hidden">{children}</div>;
}

function Note({ tone, action, children }: { tone?: "err" | "warn"; action: ReactNode; children: ReactNode }) {
  return (
    <div role={tone ? "alert" : "status"} className="flex items-center gap-3 px-3 py-1.5 text-sm text-muted md:px-4">
      {tone === "err" ? <EndMark kind="cross" className="text-err" /> : tone === "warn" ? <span className="mx-0.5 size-2 shrink-0 bg-warn" /> : null}
      <p className="mr-auto line-clamp-3 min-w-0 text-pretty break-words">{children}</p>
      {action}
    </div>
  );
}
