// Building blocks of the agent settings.
import type { ReactNode } from "react";
import { cx, IconButton, Spinner } from "../../../components/ui";
import { IconTrash } from "../../../components/icons";
import { highlight } from "../../code/highlight";

/** A titled group of rows. `empty` replaces the rows. */
export function Section({ title, hint, actions, empty, children }: { title: string; hint?: ReactNode; actions?: ReactNode; empty?: ReactNode; children?: ReactNode }) {
  return (
    <section aria-label={title} className="mb-8">
      <div className="mb-2.5 flex flex-wrap items-center justify-between gap-x-4 gap-y-2">
        <div className="min-w-0">
          <h3 className="text-sm font-medium text-fg">{title}</h3>
          {hint ? <p className="mt-0.5 text-xs text-pretty text-faint">{hint}</p> : null}
        </div>
        {actions ? <div className="flex shrink-0 items-center gap-1.5">{actions}</div> : null}
      </div>
      {empty ? (
        <div className="rounded-xl border border-dashed border-line-strong px-4 py-5 text-xs leading-relaxed text-pretty text-muted">{empty}</div>
      ) : children ? (
        <ul className="divide-y divide-line overflow-hidden rounded-xl border border-line bg-surface">{children}</ul>
      ) : null}
    </section>
  );
}

export function RemoveButton({ what, busy, onClick }: { what: string; busy?: boolean; onClick: () => void }) {
  return (
    <IconButton label={`Remove ${what}`} tooltip={false} size="sm" className="pointer-coarse:size-9" disabled={busy} onClick={onClick}>
      {busy ? <Spinner size={11} /> : <IconTrash size={14} />}
    </IconButton>
  );
}

const TOKEN = { comment: "text-faint", string: "text-ok/85", number: "text-warn/85", keyword: "text-info" } as const;

/** Read-only file contents. */
export function CodeText({ path, text, className }: { path: string; text: string; className?: string }) {
  return (
    <pre className={cx("max-h-96 overflow-auto bg-black/25 px-4 py-3 font-mono text-xs leading-5 [tab-size:2]", className)} tabIndex={0} aria-label={path}>
      <code className="text-muted">
        {highlight(path, text).map((t, i) => (
          <span key={i} className={t.kind && TOKEN[t.kind]}>
            {t.text}
          </span>
        ))}
      </code>
    </pre>
  );
}
