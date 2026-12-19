// The Application page's data: `GET /projects/{id}/apps`, loaded again whenever the Hub says something on the project's
// branches changed (a run, a chat's ports, who has a branch) and when the connection comes back. Offline it is the copy of
// the last answer (`api/client.ts::through`).
import { useCallback, useEffect, useRef, useState } from "react";
import type { ProjectApps, ProjectId } from "../../bindings";
import { api, errorMessage } from "../../api/client";
import { useApp } from "../../store/app";

/** Several events in a row are one request. */
const SETTLE_MS = 150;

export function useProjectApps(projectId: ProjectId, extra: string[]): { apps: ProjectApps | null; error: string | null; reload: () => void } {
  const rev = useApp((s) => s.appRevs[projectId] ?? 0);
  const ports = useApp((s) => s.portsRev);
  const connection = useApp((s) => s.connection);
  const [apps, setApps] = useState<{ project: ProjectId; value: ProjectApps } | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [again, setAgain] = useState(0);
  const key = extra.join(",");
  const first = useRef(true);

  useEffect(() => {
    let live = true;
    const wait = first.current ? 0 : SETTLE_MS;
    first.current = false;
    const t = setTimeout(() => {
      api.projectApps(projectId, key ? key.split(",") : []).then(
        (value) => {
          if (!live) return;
          setApps({ project: projectId, value });
          setError(null);
        },
        (e) => live && setError(errorMessage(e)),
      );
    }, wait);
    return () => {
      live = false;
      clearTimeout(t);
    };
  }, [projectId, key, rev, ports, connection, again]);

  const reload = useCallback(() => setAgain((n) => n + 1), []);
  return { apps: apps?.project === projectId ? apps.value : null, error, reload };
}
