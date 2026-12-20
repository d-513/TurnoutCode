// What the UI knows of each project's dashboards: the list, asked for again whenever the Hub says one changed and when
// the connection is back. Offline it is the copy of the last answer (`api/client.ts::through`).
import { useEffect } from "react";
import type { Dashboard, ProjectId, UpdateDashboardRequest } from "../../bindings";
import { api, errorMessage } from "../../api/client";
import { useHubLink } from "../../api/hub";
import { navigate } from "../../lib/router";
import { useApp } from "../../store/app";
import { createStore, useStore } from "../../store/store";
import { changeDraft } from "../blocks/drafts";
import { titleOf } from "./words";

type Entry = { list: Dashboard[] | null; error: string | null };
const EMPTY: Entry = { list: null, error: null };

const projects = createStore<Record<ProjectId, Entry>>({});
const patch = (id: ProjectId, e: Partial<Entry>) => projects.set((s) => ({ ...s, [id]: { ...(s[id] ?? EMPTY), ...e } }));
const sorted = (list: Dashboard[]) => [...list].sort((a, b) => titleOf(a).localeCompare(titleOf(b)) || (a.name < b.name ? -1 : 1));

/** One request at a time per project, then one more if something changed meanwhile. */
const loading = new Map<ProjectId, { again: boolean }>();
export async function loadDashboards(id: ProjectId): Promise<void> {
  const busy = loading.get(id);
  if (busy) {
    busy.again = true;
    return;
  }
  const run = { again: false };
  loading.set(id, run);
  try {
    do {
      run.again = false;
      patch(id, { list: sorted(await api.listDashboards(id)), error: null });
    } while (run.again);
  } catch (e) {
    patch(id, { error: errorMessage(e) });
  } finally {
    loading.delete(id);
  }
}

/** A project's dashboards by title, kept up to date while something shows them. */
export function useDashboards(id: ProjectId | undefined): Entry {
  const entry = useStore(projects, (s) => (id ? s[id] : undefined) ?? EMPTY);
  const rev = useApp((s) => (id ? (s.dashboardRevs[id] ?? 0) : 0));
  // Announcements made while the stream was down were missed; without the Hub a first visit has only the copy.
  const connection = useApp((s) => s.connection);
  const hub = useHubLink().state;
  useEffect(() => {
    if (id) void loadDashboards(id);
  }, [id, rev, connection, hub]);
  return entry;
}

export async function updateDashboard(d: Dashboard, req: UpdateDashboardRequest): Promise<void> {
  const next = await api.updateDashboard(d.project_id, d.name, req);
  const list = projects.get()[d.project_id]?.list;
  if (list) patch(d.project_id, { list: sorted(list.map((x) => (x.name === next.name ? next : x))) });
}

/** A new chat with this written in its message bar, for the user to go on with; what they had there stays. */
export function askAgent(projectId: ProjectId, text: string) {
  changeDraft(`new:${projectId}`, (d) => (d.text.includes(text.trim()) ? {} : { text: d.text.trim() ? `${d.text.trimEnd()}\n\n${text}` : text }));
  navigate({ name: "new-chat", projectId });
}

/** Tests start from nothing. */
export function resetDashboards() {
  projects.set({});
  loading.clear();
}
