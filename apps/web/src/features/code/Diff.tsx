// Unified diff viewer: one collapsible section per file.
import { useMemo, useState } from "react";
import type { CodeDiff, FileDiff } from "../../bindings";
import { Button, cx, Skeleton } from "../../components/ui";
import { IconChevron } from "../../components/icons";
import { parsePatch } from "./parsePatch";
import { ChangeMark, CopyIcon, DiffStat, plural } from "./parts";

/** A file with more changed lines than this starts collapsed. */
const LARGE = 400;
/** So do the files after this many changed lines in total. */
const BUDGET = 2000;

const ROW = {
  add: "bg-ok/[0.08] text-fg",
  del: "bg-err/[0.08] text-fg",
  ctx: "text-muted",
  note: "text-faint italic",
} as const;

export function Patch({ patch }: { patch: string }) {
  const rows = useMemo(() => parsePatch(patch), [patch]);
  const num = "w-9 shrink-0 pr-2 text-right text-[10.5px] text-ghost tabular-nums select-none md:w-11";
  return (
    <div className="pb-1 font-mono text-[12px] leading-[1.65] [tab-size:4]" data-testid="patch">
      {rows.map((r, i) =>
        r.kind === "hunk" ? (
          <div key={i} className={cx("truncate bg-white/[0.025] px-3 py-0.5 text-[11px] text-faint", i > 0 && "my-1")}>
            {r.text}
          </div>
        ) : (
          <div key={i} className={cx("flex", ROW[r.kind])}>
            <span className={cx(num, "max-md:hidden")}>{r.old}</span>
            {/* Phones have room for one number: the new line, or the old one if it was removed. */}
            <span className={num}>
              {r.new}
              {r.kind === "del" ? <span className="md:hidden">{r.old}</span> : null}
            </span>
            <span aria-hidden className={cx("w-5 shrink-0 text-center select-none", r.kind === "add" ? "text-ok" : "text-err")}>
              {r.kind === "add" ? "+" : r.kind === "del" ? "−" : ""}
            </span>
            <span className="min-w-0 flex-1 pr-3 [overflow-wrap:anywhere] whitespace-pre-wrap">{r.text || " "}</span>
          </div>
        ),
      )}
    </div>
  );
}

/** Why a file has no lines to show, or `null`. */
export function noPatchReason(f: FileDiff): string | null {
  if (f.status === "env") return "Synced between your nodes but not in Git. Its contents are never shown here.";
  if (f.binary) return "Binary file";
  if (f.patch) return null;
  if (f.status === "renamed" && !f.added && !f.deleted) return "Renamed without changes";
  return f.patch === "" ? "No line changes" : "This change is too large to show.";
}

export function DiffList({ diff, fileHref }: { diff: CodeDiff; fileHref: (f: FileDiff) => string | null }) {
  const [toggled, setToggled] = useState<Record<string, boolean>>({});
  const startsOpen = useMemo(() => {
    let sum = 0;
    return diff.files.map((f) => {
      const n = f.added + f.deleted;
      sum += n;
      return n <= LARGE && sum <= BUDGET;
    });
  }, [diff]);
  const isOpen = (i: number) => toggled[diff.files[i].path] ?? startsOpen[i];
  const anyOpen = diff.files.some((_, i) => isOpen(i));
  const added = diff.files.reduce((n, f) => n + f.added, 0);
  const deleted = diff.files.reduce((n, f) => n + f.deleted, 0);

  return (
    <div>
      <div className="mb-2 flex h-7 items-center gap-2 text-xs text-muted">
        <span>{plural(diff.files.filter((f) => f.status !== "env").length, "file")} changed</span>
        <DiffStat added={added} deleted={deleted} />
        {diff.files.length > 1 ? (
          <Button
            size="xs"
            variant="ghost"
            className="ml-auto"
            onClick={() => setToggled(Object.fromEntries(diff.files.map((f) => [f.path, !anyOpen])))}
          >
            {anyOpen ? "Collapse all" : "Expand all"}
          </Button>
        ) : null}
      </div>
      <ul className="flex flex-col gap-3">
        {diff.files.map((f, i) => (
          <FileSection key={f.path} file={f} open={isOpen(i)} href={fileHref(f)} onToggle={() => setToggled((t) => ({ ...t, [f.path]: !isOpen(i) }))} />
        ))}
      </ul>
      {diff.truncated ? <p className="mt-3 text-xs text-warn">There are more files than can be shown here.</p> : null}
    </div>
  );
}

function FileSection({ file: f, open, href, onToggle }: { file: FileDiff; open: boolean; href: string | null; onToggle: () => void }) {
  const reason = noPatchReason(f);
  const large = !reason && f.added + f.deleted > LARGE;
  return (
    <li className="rounded-lg border border-line bg-surface">
      <div className={cx("sticky top-0 z-10 flex h-9 items-center gap-1 rounded-t-lg bg-surface pr-2 pl-1", open ? "border-b border-line" : "rounded-b-lg")}>
        <button
          type="button"
          aria-expanded={open}
          aria-label={`${f.path}, ${open ? "collapse" : "expand"}`}
          onClick={onToggle}
          className="flex h-7 min-w-0 flex-1 items-center gap-2 rounded-md px-1.5 text-left"
        >
          <IconChevron size={13} className={cx("shrink-0 text-faint transition-transform duration-100", open && "rotate-90")} />
          <ChangeMark change={f.status} />
          {/* Cut long paths at the start: the file name matters most. */}
          <span dir="rtl" title={f.path} className="min-w-0 truncate font-mono text-xs text-fg">
            <bdi dir="ltr">
              {f.old_path && f.old_path !== f.path ? <span className="text-faint">{f.old_path} → </span> : null}
              {f.path}
            </bdi>
          </span>
          {large && !open ? <span className="shrink-0 text-2xs text-faint">Large change</span> : null}
        </button>
        {f.added + f.deleted ? <DiffStat added={f.added} deleted={f.deleted} className="px-1" /> : null}
        <CopyIcon text={f.path} label="Copy path" className="max-sm:hidden" />
        {href ? (
          <a href={href} className="shrink-0 rounded px-1.5 py-1 text-2xs font-medium text-muted transition-colors hover:text-fg">
            Open
          </a>
        ) : null}
      </div>
      {open ? reason ? <p className="px-4 py-3 text-xs text-muted">{reason}</p> : <Patch patch={f.patch!} /> : null}
    </li>
  );
}

export function DiffSkeleton() {
  return (
    <div className="flex flex-col gap-3" aria-busy="true" aria-label="Loading changes">
      <Skeleton className="h-4 w-40" />
      <Skeleton className="h-40 rounded-lg" />
      <Skeleton className="h-24 rounded-lg" />
    </div>
  );
}
