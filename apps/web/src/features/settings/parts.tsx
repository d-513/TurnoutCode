// What every settings section is made of, so they all look alike: a heading with a sentence under it, then a list
// of rows divided by lines. `id` makes a section or a row something the search can jump to (`data-setting`).
import type { ReactNode } from "react";
import { CopyButton, cx, Skeleton } from "../../components/ui";
import { IconAlert } from "../../components/icons";

/** Title, one sentence and the section's own actions. Use it when the body is not a plain list of rows. */
export function SectionHead({ title, description, actions }: { title: string; description?: ReactNode; actions?: ReactNode }) {
  return (
    <div className="mb-3 flex items-end justify-between gap-3 max-sm:flex-col max-sm:items-start">
      <div className="min-w-0">
        <h2 className="text-lg font-semibold tracking-tight text-fg">{title}</h2>
        {description ? <p className="mt-1 max-w-prose text-xs leading-relaxed text-pretty text-muted">{description}</p> : null}
      </div>
      {actions ? <div className="flex shrink-0 items-center gap-2">{actions}</div> : null}
    </div>
  );
}

/** A section: heading, then rows between lines. Sections are 48px apart. */
export function Group({
  id,
  title,
  description,
  actions,
  children,
}: {
  /** What the search jumps to. */
  id?: string;
  title: string;
  description?: ReactNode;
  actions?: ReactNode;
  children: ReactNode;
}) {
  return (
    <section className="mb-12" aria-label={title} data-setting={id}>
      <SectionHead title={title} description={description} actions={actions} />
      <div className="@container divide-y divide-line border-y border-line">{children}</div>
    </section>
  );
}

/** One row of a section that the search can jump to. */
export function Setting({ id, children }: { id: string; children: ReactNode }) {
  return <div data-setting={id}>{children}</div>;
}

export function InfoRow({ label, value, copy, mono = true }: { label: string; value: ReactNode; copy?: string; mono?: boolean }) {
  return (
    <div className="flex min-h-10 items-center gap-4 py-1.5">
      <span className="w-40 shrink-0 text-xs text-muted">{label}</span>
      <span className={cx("min-w-0 flex-1 text-xs text-fg", mono ? "truncate font-mono" : "text-pretty")} title={typeof value === "string" ? value : undefined}>
        {value}
      </span>
      {copy ? <CopyButton text={copy} /> : null}
    </div>
  );
}

export function Notice({ children, tone = "warn" }: { children: ReactNode; tone?: "warn" | "muted" }) {
  return (
    <div
      role="status"
      className={cx("mb-4 flex items-start gap-2 rounded-lg px-3 py-2.5 text-sm", tone === "warn" ? "bg-warn/10 text-warn" : "bg-fg/[0.05] text-muted")}
    >
      <IconAlert size={14} className="mt-px shrink-0" />
      <span className="min-w-0">{children}</span>
    </div>
  );
}

export function LoadingGroup() {
  return (
    <div className="mb-12 flex flex-col gap-2" aria-busy="true">
      <Skeleton className="h-4 w-40 rounded" />
      <Skeleton className="h-40 rounded-xl" />
    </div>
  );
}
