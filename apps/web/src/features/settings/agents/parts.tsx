// Building blocks of the agent settings.
import type { ReactNode } from "react";
import { cx, IconButton, Spinner } from "../../../components/ui";
import { IconTrash } from "../../../components/icons";
import { highlight } from "../../code/highlight";
import { SectionHead } from "../parts";

/** A titled group of rows. `empty` replaces the rows, framed by lines like the rest of Settings. */
export function Section({ id, title, hint, actions, empty, children }: { id?: string; title: string; hint?: ReactNode; actions?: ReactNode; empty?: ReactNode; children?: ReactNode }) {
  return (
    <section aria-label={title} className="mb-12" data-setting={id}>
      <SectionHead title={title} description={hint} actions={actions} />
      {empty ? (
        <p className="border-y border-line py-3 text-xs leading-relaxed text-pretty text-muted">{empty}</p>
      ) : children ? (
        <ul className="divide-y divide-line border-y border-line">{children}</ul>
      ) : null}
    </section>
  );
}

export function RemoveButton({ what, busy, disabled, title, onClick }: { what: string; busy?: boolean; disabled?: boolean; title?: string; onClick: () => void }) {
  return (
    <IconButton label={`Remove ${what}`} tooltip={false} size="sm" disabled={busy || disabled} title={title} onClick={onClick}>
      {busy ? <Spinner size={11} /> : <IconTrash size={14} />}
    </IconButton>
  );
}

const TOKEN = { comment: "text-faint", string: "text-ok/85", number: "text-warn/85", keyword: "text-fg" } as const;

/** Read-only file contents. */
export function CodeText({ path, text, className }: { path: string; text: string; className?: string }) {
  return (
    <pre className={cx("max-h-96 overflow-auto bg-field px-4 py-3 font-mono text-xs leading-5 [tab-size:2]", className)} tabIndex={0} aria-label={path}>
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
