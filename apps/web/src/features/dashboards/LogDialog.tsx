// What a dashboard's backend printed and what went wrong in it, newest last.
import { useEffect, useRef, useState } from "react";
import type { Dashboard, DashboardLogLine } from "../../bindings";
import { api, errorMessage } from "../../api/client";
import { cx, ErrorLine, Modal, Skeleton } from "../../components/ui";
import { useApp } from "../../store/app";
import { runsWords, titleOf } from "./words";

const DAY = 86_400_000;
const when = (at: number) => (Date.now() - at < DAY ? new Date(at).toLocaleTimeString() : new Date(at).toLocaleString());

export function LogDialog({ dashboard: d, onClose }: { dashboard: Dashboard; onClose: () => void }) {
  const [lines, setLines] = useState<DashboardLogLine[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  // Every run may have printed something; the Hub says when one changed data or the dashboard's state.
  const rev = useApp((s) => `${s.dashboardRevs[d.project_id] ?? 0} ${s.dashboardDataRevs[`${d.project_id}/${d.name}`] ?? 0}`);
  useEffect(() => {
    let live = true;
    api.dashboardLog(d.project_id, d.name).then(
      (l) => {
        if (!live) return;
        setLines(l);
        setError(null);
      },
      (e) => live && setError(errorMessage(e)),
    );
    return () => {
      live = false;
    };
  }, [d.project_id, d.name, rev]);
  const end = useRef<HTMLOListElement>(null);
  useEffect(() => {
    const box = end.current?.parentElement;
    if (box) box.scrollTop = box.scrollHeight;
  }, [lines]);

  return (
    <Modal title={`Log of ${titleOf(d)}`} description={runsWords(d)} size="lg" onClose={onClose}>
      <ErrorLine error={error} />
      {lines?.length ? (
        <div className="max-h-[min(60dvh,calc(var(--app-h,100dvh)*0.6))] overflow-auto overscroll-contain rounded-xl bg-surface px-3 py-2">
          <ol ref={end} className="flex flex-col font-code text-xs leading-[1.6]">
            {lines.map((l, i) => (
              <li key={i} className="flex gap-3">
                <time dateTime={new Date(l.at).toISOString()} className="shrink-0 text-faint tabular-nums">
                  {when(l.at)}
                </time>
                <span className={cx("min-w-0 break-words whitespace-pre-wrap", l.error ? "text-err" : "text-fg")}>{l.text}</span>
              </li>
            ))}
          </ol>
        </div>
      ) : lines ? (
        <p className="text-sm text-muted">Nothing yet. What backend.js prints with console.log and what fails in it is listed here.</p>
      ) : error ? null : (
        <Skeleton className="h-24" />
      )}
    </Modal>
  );
}
