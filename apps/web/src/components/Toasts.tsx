// Transient notices (ServerEvent::Notice + action errors). OWNER: W5 (design system).
// Trigger from anywhere with `notify(level, message)` in store/app.ts.
import { useEffect } from "react";
import { dismissNotice, useApp } from "../store/app";
import type { Notice } from "../store/reducer";
import { cx } from "./ui";
import { IconAlert, IconInfo, IconX } from "./icons";

const LEVEL = {
  info: { icon: IconInfo, color: "text-info" },
  warn: { icon: IconAlert, color: "text-warn" },
  error: { icon: IconAlert, color: "text-err" },
} as const;

function Toast({ n }: { n: Notice }) {
  useEffect(() => {
    const t = setTimeout(() => dismissNotice(n.id), n.level === "error" ? 8000 : 4500);
    return () => clearTimeout(t);
  }, [n.id, n.level]);
  const { icon: Icon, color } = LEVEL[n.level];
  return (
    <div
      role={n.level === "error" ? "alert" : "status"}
      className="flex animate-slide-up items-start gap-2.5 rounded-lg bg-overlay py-2.5 pr-2 pl-3 text-sm shadow-pop"
    >
      <Icon size={15} className={cx("mt-0.5 shrink-0", color)} />
      <p className="min-w-0 flex-1 leading-5 break-words text-fg">{n.message}</p>
      <button
        type="button"
        aria-label="Dismiss"
        onClick={() => dismissNotice(n.id)}
        className="-my-0.5 flex size-6 shrink-0 items-center justify-center rounded-md text-faint transition-colors hover:bg-fg/[0.06] hover:text-fg"
      >
        <IconX size={13} />
      </button>
    </div>
  );
}

export function Toasts() {
  const notices = useApp((s) => s.notices);
  if (!notices.length) return null;
  return (
    <div
      aria-live="polite"
      className="pointer-events-none fixed inset-x-3 top-[calc(var(--app-top,0px)+var(--header-h)+env(safe-area-inset-top)+0.5rem)] z-[80] flex flex-col items-end gap-2 md:right-4 md:left-auto md:w-[22rem]"
    >
      {notices.map((n) => (
        <div key={n.id} className="pointer-events-auto w-full">
          <Toast n={n} />
        </div>
      ))}
    </div>
  );
}
