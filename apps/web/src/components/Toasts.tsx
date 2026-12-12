// Transient notices (ServerEvent::Notice + action errors). OWNER: W5.
import { useEffect } from "react";
import { dismissNotice, useApp } from "../store/app";
import type { Notice } from "../store/reducer";
import { cx } from "./ui";
import { IconX } from "./icons";

const TONE = {
  info: "border-line-strong",
  warn: "border-warn/50",
  error: "border-err/50",
} as const;

function Toast({ n }: { n: Notice }) {
  useEffect(() => {
    const t = setTimeout(() => dismissNotice(n.id), n.level === "error" ? 8000 : 4500);
    return () => clearTimeout(t);
  }, [n.id, n.level]);
  return (
    <div
      role={n.level === "error" ? "alert" : "status"}
      className={cx("flex items-start gap-2 rounded-lg border bg-raised px-3 py-2 text-xs shadow-xl", TONE[n.level])}
    >
      <span className={cx("mt-1 size-1.5 shrink-0 rounded-full", n.level === "error" ? "bg-err" : n.level === "warn" ? "bg-warn" : "bg-info")} />
      <p className="flex-1 break-words">{n.message}</p>
      <button type="button" aria-label="Dismiss" onClick={() => dismissNotice(n.id)} className="text-muted hover:text-fg">
        <IconX size={14} />
      </button>
    </div>
  );
}

export function Toasts() {
  const notices = useApp((s) => s.notices);
  if (!notices.length) return null;
  return (
    <div className="pointer-events-none fixed inset-x-3 bottom-20 z-[60] flex flex-col items-end gap-2 md:bottom-4 md:left-auto md:w-96">
      {notices.map((n) => (
        <div key={n.id} className="pointer-events-auto w-full">
          <Toast n={n} />
        </div>
      ))}
    </div>
  );
}
